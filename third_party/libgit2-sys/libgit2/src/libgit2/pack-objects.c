/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "pack-objects.h"
#include "interrupt.h"
#include "hashmap_str.h"

#include <zlib.h>

#include "buf.h"
#include "zstream.h"
#include "delta.h"
#include "iterator.h"
#include "pack.h"
#include "thread.h"
#include "tree.h"
#include "util.h"
#include "revwalk.h"
#include "refs.h"
#include "fs_path.h"
#include "commit_list.h"
#include "streams/socket.h"

#include "git2/pack.h"
#include "git2/commit.h"
#include "git2/tag.h"
#include "git2/indexer.h"
#include "git2/config.h"

struct unpacked {
	git_pobject *object;
	void *data;
	struct git_delta_index *index;
	size_t depth;
};

struct tree_walk_context {
	git_packbuilder *pb;
	git_str buf;
};

struct pack_write_context {
	git_indexer *indexer;
	git_indexer_progress *stats;
};

struct walk_object {
	git_oid id;
	unsigned int uninteresting:1,
		seen:1,
		is_tree:1, /* it was read as one */
		is_added:1, /* as a blob */
		was_read:1; /* a tree of the other side whose entries are marked */
};

#ifdef GIT_THREADS
# define GIT_PACKBUILDER__MUTEX_OP(pb, mtx, op) git_mutex_##op(&(pb)->mtx)
#else
# define GIT_PACKBUILDER__MUTEX_OP(pb, mtx, op) git__noop()
#endif

#define git_packbuilder__cache_lock(pb) GIT_PACKBUILDER__MUTEX_OP(pb, cache_mutex, lock)
#define git_packbuilder__cache_unlock(pb) GIT_PACKBUILDER__MUTEX_OP(pb, cache_mutex, unlock)
#define git_packbuilder__progress_lock(pb) GIT_PACKBUILDER__MUTEX_OP(pb, progress_mutex, lock)
#define git_packbuilder__progress_unlock(pb) GIT_PACKBUILDER__MUTEX_OP(pb, progress_mutex, unlock)

/* The minimal interval between progress updates (in seconds). */
#define MIN_PROGRESS_UPDATE_INTERVAL 0.5

/* Size of the buffer to feed to zlib */
#define COMPRESS_BUFLEN (1024 * 1024)

#define DEPTH_MOST 4095 /* as in Git */

/*
 * Simple Git Desktop: what a thread holds to compare objects, when
 * pack.windowMemory doesn't say (0 there: no limit).
 */
#define WINDOW_MEMORY (128 * 1024 * 1024)

/* Simple Git Desktop: what pack.deltaCacheLimit can be at most; Git takes this, too, for one that is larger or below 0 */
#define DELTA_CACHE_LIMIT_MOST 1048575

/* Simple Git Desktop: how much of a copied entry goes out between two looks for a cancel */
#define COPY_BUFLEN (64 * 1024)

GIT_HASHMAP_OID_FUNCTIONS(git_packbuilder_pobjectmap, GIT_HASHMAP_INLINE, git_pobject *);
GIT_HASHMAP_OID_FUNCTIONS(git_packbuilder_walk_objectmap, GIT_HASHMAP_INLINE, struct walk_object *);

static unsigned name_hash(const char *name)
{
	unsigned c, hash = 0;

	if (!name)
		return 0;

	/*
	 * This effectively just creates a sortable number from the
	 * last sixteen non-whitespace characters. Last characters
	 * count "most", so things that end in ".c" sort together.
	 */
	while ((c = *name++) != 0) {
		if (git__isspace(c))
			continue;
		hash = (hash >> 2) + (c << 24);
	}
	return hash;
}

/* Simple Git Desktop: a setting that can be negative; `out` stays when it isn't set */
static int config_int(int *out, git_config *config, const char *key)
{
	int32_t value;
	int error = git_config_get_int32(&value, config, key);

	if (error == GIT_ENOTFOUND) {
		git_error_clear();
		return 0;
	}

	if (error < 0) {
		git_error_set(GIT_ERROR_CONFIG, "configuration value '%s' is no number of 32 bits", key);
		return error;
	}

	*out = value;
	return 0;
}

/*
 * Simple Git Desktop: the settings for packs that upstream does not read. What
 * Git refuses is refused, and a depth or window below 0 is 0.
 */
static int more_config(git_packbuilder *pb, git_config *config)
{
	int core = Z_DEFAULT_COMPRESSION, depth = GIT_PACK_DEPTH, window = GIT_PACK_WINDOW, threads = -1, level, error;
	int cache_limit = GIT_PACK_DELTA_CACHE_LIMIT;
	int32_t set;
	bool has_threads;

	if ((error = config_int(&core, config, "core.compression")) < 0)
		return error;

	level = core;

	if ((error = config_int(&level, config, "pack.compression")) < 0 ||
	    (error = config_int(&depth, config, "pack.depth")) < 0 ||
	    (error = config_int(&cache_limit, config, "pack.deltaCacheLimit")) < 0 ||
	    (error = config_int(&window, config, "pack.window")) < 0)
		return error;

	has_threads = (git_config_get_int32(&set, config, "pack.threads") != GIT_ENOTFOUND);
	git_error_clear();

	if (has_threads && (error = config_int(&threads, config, "pack.threads")) < 0)
		return error;

	if (core < -1 || core > Z_BEST_COMPRESSION || level < -1 || level > Z_BEST_COMPRESSION) {
		bool is_core = (core < -1 || core > Z_BEST_COMPRESSION);

		git_error_set(GIT_ERROR_CONFIG, "configuration value '%s' is no compression level: %d",
			is_core ? "core.compression" : "pack.compression", is_core ? core : level);
		return -1;
	}

	if (has_threads && threads < 0) {
		git_error_set(GIT_ERROR_CONFIG, "configuration value 'pack.threads' is no number of threads: %d", threads);
		return -1;
	}

	if (cache_limit < 0 || cache_limit > DELTA_CACHE_LIMIT_MOST)
		cache_limit = DELTA_CACHE_LIMIT_MOST;

	pb->cache_max_small_delta_size = (size_t)cache_limit;
	pb->compression = level;
	pb->depth = (size_t)min(max(depth, 0), DEPTH_MOST);
	pb->window_size = (size_t)max(window, 0);
	pb->config_threads = threads;
	return 0;
}

static int packbuilder_config(git_packbuilder *pb)
{
	git_config *config;
	int ret = 0;
	int64_t val;

	if ((ret = git_repository_config_snapshot(&config, pb->repo)) < 0)
		return ret;

#define config_get(KEY,DST,DFLT) do { \
	ret = git_config_get_int64(&val, config, KEY); \
	if (!ret) { \
		if (val < 0 || !git__is_sizet(val)) { \
			git_error_set(GIT_ERROR_CONFIG, \
				"configuration value '%s' is %s", KEY, val < 0 ? "below 0" : "too large"); \
			ret = -1; \
			goto out; \
		} \
		(DST) = (size_t)val; \
	} else if (ret == GIT_ENOTFOUND) { \
	    (DST) = (DFLT); \
	    ret = 0; \
	} else if (ret < 0) { \
		git_error_set(GIT_ERROR_CONFIG, \
			"configuration value '%s' is no number", KEY); \
		goto out; \
	} } while (0)

	config_get("pack.deltaCacheSize", pb->max_delta_cache_size,
		   GIT_PACK_DELTA_CACHE_SIZE);
	config_get("core.bigFileThreshold", pb->big_file_threshold,
		   GIT_PACK_BIG_FILE_THRESHOLD);
	config_get("pack.windowMemory", pb->window_memory_limit, WINDOW_MEMORY);

#undef config_get

	ret = more_config(pb, config);

out:
	git_config_free(config);

	return ret;
}

static int by_address(const void *a, const void *b)
{
	return (uintptr_t)a < (uintptr_t)b ? -1 : ((uintptr_t)a > (uintptr_t)b);
}

static int init_deflate(git_zstream *zstream, git_packbuilder *pb)
{
	int error;

	if ((error = git_zstream_init(zstream, GIT_ZSTREAM_DEFLATE)) < 0 ||
	    pb->compression == Z_DEFAULT_COMPRESSION)
		return error;

	if (deflateParams(&zstream->z, pb->compression, Z_DEFAULT_STRATEGY) != Z_OK) {
		git_error_set(GIT_ERROR_ZLIB, "cannot compress at level %d", pb->compression);
		return -1;
	}

	return 0;
}

/*
 * Simple Git Desktop: work on a large object stops halfway (README.md, patch
 * 89). The thread that began asks for a cancel, the others look at `stopped`
 * and wake it, for it may be waiting for them.
 */
static int ask_for_cancel(void *payload)
{
	GIT_UNUSED(payload);
	return git_server_wait__check(0, 0);
}

#ifdef GIT_THREADS
static int ask_the_one_who_began(void *payload);
#else
# define ask_the_one_who_began ask_for_cancel
#endif

/* Simple Git Desktop: all of `data` at once, in memory that is the caller's */
static int deflate_all(unsigned char **out, size_t *out_len, git_zstream *zstream, const void *data, size_t size)
{
	size_t room = (size_t)deflateBound(&zstream->z, (uLong)size), len = 0;
	unsigned char *buf = git__malloc(room), *fitting;
	int error;

	GIT_ERROR_CHECK_ALLOC(buf);
	git_zstream_reset(zstream);

	if ((error = git_zstream_set_input(zstream, data, size)) < 0)
		goto on_error;

	while (!git_zstream_done(zstream)) {
		size_t more = room - len;

		if (!more) {
			git_error_set(GIT_ERROR_ZLIB, "an object did not fit when it was compressed");
			error = -1;
			goto on_error;
		}

		if ((error = git_zstream_get_output(buf + len, &more, zstream)) < 0)
			goto on_error;

		len += more;
	}

	/* (many of them can wait to be written) */
	if ((fitting = git__realloc(buf, max(len, 1))) != NULL)
		buf = fitting;

	*out = buf;
	*out_len = len;
	return 0;

on_error:
	git__free(buf);
	return error;
}

/*
 * Simple Git Desktop: before anything else that can fail, for git_packbuilder_free
 * frees them always. On Windows freeing a condition that was never made fails,
 * and its error took the place of the one that is to be told.
 */
static int init_locks(git_packbuilder *pb)
{
#ifdef GIT_THREADS
	if (git_mutex_init(&pb->cache_mutex) != 0)
		goto on_error;

	if (git_mutex_init(&pb->progress_mutex) != 0) {
		git_mutex_free(&pb->cache_mutex);
		goto on_error;
	}

	if (git_cond_init(&pb->progress_cond) != 0) {
		git_mutex_free(&pb->progress_mutex);
		git_mutex_free(&pb->cache_mutex);
		goto on_error;
	}

	return 0;

on_error:
	git_error_set(GIT_ERROR_OS, "failed to initialize packbuilder mutex");
	return -1;
#else
	GIT_UNUSED(pb);
	return 0;
#endif
}

int git_packbuilder_new(git_packbuilder **out, git_repository *repo)
{
	git_hash_algorithm_t hash_algorithm;
	git_packbuilder *pb;

	*out = NULL;

	pb = git__calloc(1, sizeof(*pb));
	GIT_ERROR_CHECK_ALLOC(pb);

	pb->oid_type = repo->oid_type;

	/* (README.md, patch 153) */
	hash_algorithm = git_oid__checksum_algorithm(pb->oid_type);
	GIT_ASSERT(hash_algorithm);

	if (init_locks(pb) < 0) {
		git__free(pb);
		return -1;
	}

	if (git_pool_init(&pb->object_pool, sizeof(struct walk_object)) < 0)
		goto on_error;

	pb->repo = repo;
	pb->nr_threads = 1; /* do not spawn any thread by default */

	if (git_vector_init(&pb->packs, 0, by_address) < 0 ||
		git_vector_init(&pb->chain, 0, NULL) < 0 ||
		git_hash_ctx_init(&pb->ctx, hash_algorithm) < 0 ||
		git_repository_odb(&pb->odb, repo) < 0 ||
		packbuilder_config(pb) < 0 ||
		init_deflate(&pb->zstream, pb) < 0)
		goto on_error;

	*out = pb;
	return 0;

on_error:
	git_packbuilder_free(pb);
	return -1;
}

unsigned int git_packbuilder_set_threads(git_packbuilder *pb, unsigned int n)
{
	GIT_ASSERT_ARG(pb);

#ifdef GIT_THREADS
	pb->nr_threads = n;
#else
	GIT_UNUSED(n);
	GIT_ASSERT(pb->nr_threads == 1);
#endif

	return pb->nr_threads;
}

static int rehash(git_packbuilder *pb)
{
	git_pobject *po;
	size_t i;

	git_packbuilder_pobjectmap_clear(&pb->object_ix);

	for (i = 0, po = pb->object_list; i < pb->nr_objects; i++, po++) {
		if (git_packbuilder_pobjectmap_put(&pb->object_ix, &po->id, po) < 0)
			return -1;
	}

	return 0;
}

/* Simple Git Desktop: `known` (may be NULL) has the type and the size of an object that was read */
static int insert_with_hash(
	git_packbuilder *pb, const git_oid *oid, unsigned int hash, const git_rawobj *known)
{
	git_pobject *po;
	size_t newsize;
	int ret;

	GIT_ASSERT_ARG(pb);
	GIT_ASSERT_ARG(oid);

	/* If the object already exists in the hash table, then we don't
	 * have any work to do */
	if (git_packbuilder_pobjectmap_contains(&pb->object_ix, oid))
		return 0;

	if (pb->nr_objects >= pb->nr_alloc) {
		GIT_ERROR_CHECK_ALLOC_ADD(&newsize, pb->nr_alloc, 1024);
		GIT_ERROR_CHECK_ALLOC_MULTIPLY(&newsize, newsize / 2, 3);

		if (!git__is_uint32(newsize)) {
			git_error_set(GIT_ERROR_NOMEMORY, "packfile too large to fit in memory.");
			return -1;
		}

		pb->nr_alloc = newsize;

		pb->object_list = git__reallocarray(pb->object_list,
			pb->nr_alloc, sizeof(*po));
		GIT_ERROR_CHECK_ALLOC(pb->object_list);

		if (rehash(pb) < 0)
			return -1;
	}

	po = pb->object_list + pb->nr_objects;
	memset(po, 0x0, sizeof(*po));

	if (known) {
		po->size = known->len;
		po->type = known->type;
	} else if ((ret = git_odb_read_header(&po->size, &po->type, pb->odb, oid)) < 0) {
		return ret;
	}

	pb->nr_objects++;
	git_oid_cpy(&po->id, oid);
	po->hash = hash;

	if (git_packbuilder_pobjectmap_put(&pb->object_ix, &po->id, po) < 0) {
		git_error_set_oom();
		return -1;
	}

	pb->done = false;

	if (pb->progress_cb) {
		uint64_t current_time = git_time_monotonic();
		uint64_t elapsed = current_time - pb->last_progress_report_time;

		if (elapsed >= MIN_PROGRESS_UPDATE_INTERVAL) {
			pb->last_progress_report_time = current_time;

			ret = pb->progress_cb(
				GIT_PACKBUILDER_ADDING_OBJECTS,
				pb->nr_objects, 0, pb->payload);

			if (ret)
				return git_error_set_after_callback(ret);
		}
	}

	return 0;
}

/*
 * Simple Git Desktop: an object for the new pack. When the copy that is found
 * first is damaged, any good one does. GIT_ENOTFOUND: there is none at all.
 */
static int read_for_pack(git_odb_object **out, git_odb *odb, const git_oid *id)
{
	int error = git_odb_read(out, odb, id);

	if (!error || error == GIT_ENOTFOUND || error == GIT_EUSER)
		return error;

	return git_odb__read_any_copy(out, odb, id);
}

static int get_delta(void **out, git_odb *odb, git_pobject *po)
{
	git_odb_object *src = NULL, *trg = NULL;
	size_t delta_size;
	void *delta_buf;
	int error;

	*out = NULL;

	if ((error = read_for_pack(&src, odb, &po->delta->id)) < 0 ||
	    (error = read_for_pack(&trg, odb, &po->id)) < 0) {
		git_odb_object_free(src);
		return error;
	}

	error = git_delta(&delta_buf, &delta_size,
		git_odb_object_data(src), git_odb_object_size(src),
		git_odb_object_data(trg), git_odb_object_size(trg),
		0);

	if (error < 0 && error != GIT_EBUFS) {
		git_odb_object_free(src);
		git_odb_object_free(trg);
		return error;
	}

	if (error == GIT_EBUFS || delta_size != po->delta_size) {
		git_error_set(GIT_ERROR_INVALID, "delta size changed");
		goto on_error;
	}

	*out = delta_buf;

	git_odb_object_free(src);
	git_odb_object_free(trg);
	return 0;

on_error:
	git_odb_object_free(src);
	git_odb_object_free(trg);
	return -1;
}

/*
 * Simple Git Desktop: a pack has the object as it is needed here, so its entry
 * goes out without being unpacked (README.md, patch 31). Before the first byte
 * does, all its bytes have the CRC-32 of the index. When they don't, nothing
 * is written, and `copied` says so.
 */
static int entry_crc(uint32_t *out, git_pobject *po, unsigned char *copy)
{
	git_mwindow *w_curs = NULL;
	off64_t offset = po->pack_offset;
	uLong crc = crc32(0L, Z_NULL, 0);
	int error = 0;

	while (offset < po->pack_end) {
		const unsigned char *bytes;
		size_t len;

		if ((error = git_server_wait__check(0, 0)) < 0)
			break;

		if ((bytes = git_packfile_bytes(&len, po->pack, &w_curs, offset, po->pack_end)) == NULL) {
			error = -1;
			break;
		}

		len = min(len, COMPRESS_BUFLEN);

		if (copy) {
			memcpy(copy, bytes, len);
			crc = crc32(crc, copy, (uInt)len);
			copy += len;
		} else {
			crc = crc32(crc, bytes, (uInt)len);
		}

		offset += len;
	}

	git_mwindow_close(&w_curs);
	*out = (uint32_t)crc;
	return error;
}

static int copy_object(
	bool *copied,
	git_packbuilder *pb,
	git_pobject *po,
	int (*write_cb)(void *buf, size_t size, void *cb_data),
	void *cb_data)
{
	unsigned char hdr[10], *buf = NULL;
	git_mwindow *w_curs = NULL;
	off64_t offset = po->pack_offset;
	size_t hdr_len, len, oid_size = git_oid_size(pb->oid_type);
	bool one_copy = (po->pack_end - po->pack_offset <= COPY_BUFLEN);
	uint32_t crc;
	uLong sent;
	int error;

	*copied = false;

	/* (a small one is checked and sent from one copy of its bytes) */
	if (one_copy) {
		buf = git__malloc(COPY_BUFLEN);
		GIT_ERROR_CHECK_ALLOC(buf);
	}

	if ((error = entry_crc(&crc, po, buf)) < 0 || crc != po->pack_crc) {
		if (error == -1)
			error = 0;
		goto done;
	}

	*copied = true;
	sent = crc32(0L, Z_NULL, 0);

	/* A delta gets the name of its base: where that is in the new pack is another place. */
	if (po->delta) {
		if ((error = git_packfile__object_header(&hdr_len, hdr, po->delta_size, GIT_PACKFILE_REF_DELTA)) < 0 ||
		    (error = write_cb(hdr, hdr_len, cb_data)) < 0 ||
		    (error = git_hash_update(&pb->ctx, hdr, hdr_len)) < 0 ||
		    (error = write_cb(po->delta->id.id, oid_size, cb_data)) < 0 ||
		    (error = git_hash_update(&pb->ctx, po->delta->id.id, oid_size)) < 0)
			goto done;
	}

	while (offset < po->pack_end) {
		const unsigned char *bytes;
		off64_t skip = 0;

		if (one_copy) {
			bytes = buf;
			len = (size_t)(po->pack_end - offset);
		} else {
			if ((error = git_server_wait__check(0, 0)) < 0)
				goto done;

			if ((bytes = git_packfile_bytes(&len, po->pack, &w_curs, offset, po->pack_end)) == NULL) {
				error = -1;
				goto done;
			}

			len = min(len, COPY_BUFLEN);
			sent = crc32(sent, bytes, (uInt)len);
		}

		/* (what is before the compressed bytes of a delta was written above) */
		if (po->delta && offset < po->pack_data)
			skip = min(po->pack_data - offset, (off64_t)len);

		if (len > (size_t)skip &&
		    ((error = write_cb((void *)(bytes + skip), len - (size_t)skip, cb_data)) < 0 ||
		     (error = git_hash_update(&pb->ctx, bytes + skip, len - (size_t)skip)) < 0))
			goto done;

		offset += len;
	}

	/* A large one was read twice. The new pack has no end yet, so nobody has taken it. */
	if (!one_copy && (uint32_t)sent != po->pack_crc) {
		git_error_set(GIT_ERROR_ODB, "the pack '%s' changed while it was read", po->pack->pack_name);
		error = -1;
	}

done:
	git_mwindow_close(&w_curs);
	git__free(buf);
	return error;
}

/* Simple Git Desktop: the data of an entry, compressed; by whoever has time for it */
struct made_entry {
	unsigned char *data;
	size_t len;
	size_t size; /* before it was compressed */
	git_object_t type;
	int error;
	git_error *why;
	unsigned int wanted:1, /* one of the threads makes it */
	             done:1;
};

/* An object, whole or as the delta it is to be; `data` is freed with `obj`, or by the caller when that is NULL. */
static int read_entry(
	void **data,
	size_t *len,
	git_object_t *type,
	git_odb_object **obj,
	git_packbuilder *pb,
	git_pobject *po,
	bool damaged)
{
	int error;

	*obj = NULL;

	if (po->delta) {
		if (po->delta_data) {
			*data = po->delta_data;
			po->delta_data = NULL;
		} else if ((error = get_delta(data, pb->odb, po)) < 0) {
			return error;
		}

		*len = po->delta_size;
		*type = GIT_PACKFILE_REF_DELTA;
		return 0;
	}

	if ((error = damaged ?
			git_odb__read_any_copy(obj, pb->odb, &po->id) :
			read_for_pack(obj, pb->odb, &po->id)) < 0)
		return error;

	*data = (void *)git_odb_object_data(*obj);
	*len = git_odb_object_size(*obj);
	*type = git_odb_object_type(*obj);
	return 0;
}

static int write_and_hash(
	git_packbuilder *pb,
	const void *data,
	size_t len,
	int (*write_cb)(void *buf, size_t size, void *cb_data),
	void *cb_data)
{
	const unsigned char *bytes = data;
	int error;

	/* Simple Git Desktop: a large one in pieces, with a look for a cancel between them */
	while (len > COMPRESS_BUFLEN) {
		if ((error = write_cb((void *)bytes, COMPRESS_BUFLEN, cb_data)) < 0 ||
		    (error = git_hash_update(&pb->ctx, bytes, COMPRESS_BUFLEN)) < 0 ||
		    (error = git_server_wait__check(0, 0)) < 0)
			return error;

		bytes += COMPRESS_BUFLEN;
		len -= COMPRESS_BUFLEN;
	}

	if ((error = write_cb((void *)bytes, len, cb_data)) < 0)
		return error;

	return git_hash_update(&pb->ctx, bytes, len);
}

static int write_object(
	git_packbuilder *pb,
	git_pobject *po,
	struct made_entry *made,
	int (*write_cb)(void *buf, size_t size, void *cb_data),
	void *cb_data)
{
	git_odb_object *obj = NULL;
	git_object_t type;
	unsigned char hdr[10], *zbuf = NULL;
	void *data = NULL;
	size_t hdr_len, zbuf_len = COMPRESS_BUFLEN, data_len;
	bool copied, damaged = false;
	git_interrupt interrupt;
	int error;

	/* Simple Git Desktop: a push or fetch that was cancelled doesn't go on with the next object */
	if ((error = git_server_wait__check(0, 0)) < 0)
		return error;

	if (po->copy) {
		if ((error = copy_object(&copied, pb, po, write_cb, cb_data)) < 0)
			return error;

		if (copied) {
			pb->nr_written++;
			return 0;
		}

		/* Simple Git Desktop: this copy is damaged, so the object goes whole, from any good one */
		po->copy = 0;
		po->delta = NULL;
		damaged = true;
	}

	if (made) {
		data_len = made->size;
		type = made->type;
	} else {
		git_interrupt__begin(&interrupt, ask_for_cancel, NULL);
		error = read_entry(&data, &data_len, &type, &obj, pb, po, damaged);
		git_interrupt__end(&interrupt);

		if (error < 0)
			return error;
	}

	/* Write header */
	if ((error = git_packfile__object_header(&hdr_len, hdr, data_len, type)) < 0 ||
	    (error = write_and_hash(pb, hdr, hdr_len, write_cb, cb_data)) < 0)
		goto done;

	if (type == GIT_PACKFILE_REF_DELTA &&
	    (error = write_and_hash(pb, po->delta->id.id, git_oid_size(pb->oid_type), write_cb, cb_data)) < 0)
		goto done;

	/* Write data */
	if (made) {
		error = write_and_hash(pb, made->data, made->len, write_cb, cb_data);
	} else if (po->z_delta_size) {
		error = write_and_hash(pb, data, po->z_delta_size, write_cb, cb_data);
	} else {
		if ((zbuf = git__malloc(zbuf_len)) == NULL) {
			error = -1;
			goto done;
		}

		git_zstream_reset(&pb->zstream);

		if ((error = git_zstream_set_input(&pb->zstream, data, data_len)) < 0)
			goto done;

		while (!git_zstream_done(&pb->zstream)) {
			git_interrupt__begin(&interrupt, ask_for_cancel, NULL);
			error = git_zstream_get_output(zbuf, &zbuf_len, &pb->zstream);
			git_interrupt__end(&interrupt);

			if (error < 0 ||
			    (error = write_and_hash(pb, zbuf, zbuf_len, write_cb, cb_data)) < 0)
				goto done;

			zbuf_len = COMPRESS_BUFLEN; /* reuse buffer */
		}
	}

	if (!error)
		pb->nr_written++;

done:
	/* (a delta is ours, an object belongs to `obj`) */
	if (obj)
		git_odb_object_free(obj);
	else
		git__free(data);

	git__free(zbuf);
	return error;
}

/*
 * Simple Git Desktop: puts an object behind the others, and its base before
 * it. Not by calling itself, as upstream did: a chain that is copied can be of
 * any length.
 */
static int add_with_bases(git_pobject **order, size_t *len, git_packbuilder *pb, git_pobject *po)
{
	int error;

	git_vector_clear(&pb->chain);

	for (; po && !po->written; po = po->delta) {
		if (po->recursing) {
			/* A circle: the last one goes without its base. */
			git_pobject *last = git_vector_last(&pb->chain);

			last->delta = NULL;
			last->copy = 0;
			git__free(last->delta_data);
			last->delta_data = NULL;
			last->z_delta_size = 0;
			break;
		}

		po->recursing = 1;

		if ((error = git_vector_insert(&pb->chain, po)) < 0)
			return error;
	}

	while ((po = git_vector_last(&pb->chain)) != NULL) {
		git_vector_pop(&pb->chain);
		po->written = 1;
		po->recursing = 0;
		order[(*len)++] = po;
	}

	return 0;
}

GIT_INLINE(void) add_to_write_order(git_pobject **wo, size_t *endp,
	git_pobject *po)
{
	if (po->filled)
		return;
	wo[(*endp)++] = po;
	po->filled = 1;
}

static void add_descendants_to_write_order(git_pobject **wo, size_t *endp,
	git_pobject *po)
{
	int add_to_order = 1;
	while (po) {
		if (add_to_order) {
			git_pobject *s;
			/* add this node... */
			add_to_write_order(wo, endp, po);
			/* all its siblings... */
			for (s = po->delta_sibling; s; s = s->delta_sibling) {
				add_to_write_order(wo, endp, s);
			}
		}
		/* drop down a level to add left subtree nodes if possible */
		if (po->delta_child) {
			add_to_order = 1;
			po = po->delta_child;
		} else {
			add_to_order = 0;
			/* our sibling might have some children, it is next */
			if (po->delta_sibling) {
				po = po->delta_sibling;
				continue;
			}
			/* go back to our parent node */
			po = po->delta;
			while (po && !po->delta_sibling) {
				/* we're on the right side of a subtree, keep
				 * going up until we can go right again */
				po = po->delta;
			}
			if (!po) {
				/* done- we hit our original root node */
				return;
			}
			/* pass it off to sibling at this level */
			po = po->delta_sibling;
		}
	};
}

static void add_family_to_write_order(git_pobject **wo, size_t *endp,
	git_pobject *po)
{
	git_pobject *root;

	for (root = po; root->delta; root = root->delta)
		; /* nothing */
	add_descendants_to_write_order(wo, endp, root);
}

/*
 * Simple Git Desktop: README.md, patch 97. Whether the list has what a look at
 * the name would give: not for one that leads to another name, one that can't be
 * a name, and one that the list marks.
 */
static bool listed_is_enough(const git_reference *ref)
{
	const char *name = git_reference_name(ref);
	int valid = 0;

#ifdef GIT_I18N_ICONV
	/* (a look can take the other spelling of an accent) */
	if (git_fs_path_has_non_ascii(name, strlen(name)))
		return false;
#endif

	if (git_reference_type(ref) != GIT_REFERENCE_DIRECT || ref->by_name)
		return false;
	if (git_reference_name_is_valid(&valid, name) < 0)
		git_error_clear();
	return valid != 0;
}

/*
 * Simple Git Desktop: the tags only say in which order the objects go out, so one
 * that leads nowhere is left out. Their ids are read once, with the list; the name
 * is looked up, and decides, only where the list doesn't say it all.
 */
static int mark_tagged(git_packbuilder *pb)
{
	git_reference_iterator *iter;
	git_reference *ref;
	git_pobject *po;
	git_oid id;
	int error;

	/* (README.md, patch 123) */
	if ((error = git_reference__iterator_readable(&iter, pb->repo, GIT_REFS_TAGS_DIR "*")) < 0)
		return error;

	while (!(error = git_reference_next(&ref, iter))) {
		const git_oid *target = git_reference_target(ref);

		/* (a symbolic one has no id of its own) */
		if (!target || git_packbuilder_pobjectmap_get(&po, &pb->object_ix, target) == 0) {
			if (target && listed_is_enough(ref))
				po->tagged = 1;
			else if (git_reference_name_to_id(&id, pb->repo, git_reference_name(ref)) < 0)
				git_error_clear();
			else if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, &id) == 0)
				po->tagged = 1;
		}

		git_reference_free(ref);
	}

	git_reference_iterator_free(iter);
	return error == GIT_ITEROVER ? 0 : error;
}

static int compute_write_order(git_pobject ***out, git_packbuilder *pb)
{
	size_t i, wo_end, last_untagged;
	git_pobject **wo;

	*out = NULL;

	if (!pb->nr_objects)
		return 0;

	if ((wo = git__mallocarray(pb->nr_objects, sizeof(*wo))) == NULL)
		return -1;

	for (i = 0; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		po->tagged = 0;
		po->filled = 0;
		po->delta_child = NULL;
		po->delta_sibling = NULL;
	}

	/*
	 * Fully connect delta_child/delta_sibling network.
	 * Make sure delta_sibling is sorted in the original
	 * recency order.
	 */
	for (i = pb->nr_objects; i > 0;) {
		git_pobject *po = &pb->object_list[--i];
		if (!po->delta)
			continue;
		/* Mark me as the first child */
		po->delta_sibling = po->delta->delta_child;
		po->delta->delta_child = po;
	}

	/*
	 * Mark objects that are at the tip of tags.
	 */
	if (mark_tagged(pb) < 0) {
		git__free(wo);
		return -1;
	}

	/*
	 * Give the objects in the original recency order until
	 * we see a tagged tip.
	 */
	for (i = wo_end = 0; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		if (po->tagged)
			break;
		add_to_write_order(wo, &wo_end, po);
	}
	last_untagged = i;

	/*
	 * Then fill all the tagged tips.
	 */
	for (; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		if (po->tagged)
			add_to_write_order(wo, &wo_end, po);
	}

	/*
	 * And then all remaining commits and tags.
	 */
	for (i = last_untagged; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		if (po->type != GIT_OBJECT_COMMIT &&
		    po->type != GIT_OBJECT_TAG)
			continue;
		add_to_write_order(wo, &wo_end, po);
	}

	/*
	 * And then all the trees.
	 */
	for (i = last_untagged; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		if (po->type != GIT_OBJECT_TREE)
			continue;
		add_to_write_order(wo, &wo_end, po);
	}

	/*
	 * Finally all the rest in really tight order
	 */
	for (i = last_untagged; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		if (!po->filled)
			add_family_to_write_order(wo, &wo_end, po);
	}

	if (wo_end != pb->nr_objects) {
		git__free(wo);
		git_error_set(GIT_ERROR_INVALID, "invalid write order");
		return -1;
	}

	*out = wo;
	return 0;
}

/*
 * Simple Git Desktop: more than one thread. They compare objects for deltas,
 * and compress what isn't copied while the pack is written; the thread that
 * began writes, tells the progress and looks for a cancel, because only it is
 * known to the application. `progress_mutex` guards what they share, and
 * `progress_cond` wakes the one that waits for them.
 */
#define LOOK_INTERVAL 50 /* ms: how often it looks for a cancel */

#define BYTES_FOR_A_THREAD (1024 * 1024) /* it has started and ended before it saves time for less */

static size_t threads_for(git_packbuilder *pb, size_t jobs, uint64_t bytes)
{
	size_t threads = pb->config_threads >= 0 ? (size_t)pb->config_threads : pb->nr_threads;
	size_t processors = (size_t)max(git__online_cpus(), 1);

#ifndef GIT_THREADS
	threads = 1;
#endif
	if (!threads || threads > processors)
		threads = processors;

	threads = min(threads, jobs);
	return (uint64_t)threads * BYTES_FOR_A_THREAD <= bytes ? threads : (size_t)(bytes / BYTES_FOR_A_THREAD);
}

/* How many threads can be started from now on: a test counts them, and makes it fewer than there should be. */
int git_packbuilder__threads_to_be_had = INT_MAX;

#ifdef GIT_THREADS

static int start_thread(git_thread *thread, void *(*work)(void *), void *payload)
{
	if (git_packbuilder__threads_to_be_had <= 0)
		return -1;

	if (git_packbuilder__threads_to_be_had != INT_MAX)
		git_packbuilder__threads_to_be_had--;

	return git_thread_create(thread, work, payload);
}

/* With the lock: whoever waits looks for a cancel, but not for each object. */
static void wake_to_look(git_packbuilder *pb)
{
	uint64_t now = git_time_monotonic();

	if (now - pb->last_look >= LOOK_INTERVAL) {
		pb->last_look = now;
		git_cond_signal(&pb->progress_cond);
	}
}

static int ask_the_one_who_began(void *payload)
{
	git_packbuilder *pb = payload;

	if (git_atomic32_get(&pb->stopped)) {
		git_error_set(GIT_ERROR_NET, "the work on the pack was stopped");
		return GIT_EUSER;
	}

	if (git_packbuilder__progress_lock(pb) == 0) {
		wake_to_look(pb);
		git_packbuilder__progress_unlock(pb);
	}

	return 0;
}

/* Entries that are made while others are written */
#define MAKE_AT_ONCE (32 * 1024 * 1024) /* what they may have before it is compressed */
#define MAKE_LARGEST MAKE_AT_ONCE /* a larger one is compressed in pieces by the one who writes */

static void made_entry_dispose(struct made_entry *made)
{
	git__free(made->data);
	git_error_free(made->why);
	memset(made, 0, sizeof(*made));
}

static int make_entry(struct made_entry *made, git_packbuilder *pb, git_pobject *po, git_zstream *zstream)
{
	git_odb_object *obj;
	void *data;
	int error;

	if ((error = read_entry(&data, &made->size, &made->type, &obj, pb, po, false)) < 0)
		return error;

	error = deflate_all(&made->data, &made->len, zstream, data, made->size);

	if (obj)
		git_odb_object_free(obj);
	else
		git__free(data);

	return error;
}

struct makers {
	git_packbuilder *pb;
	git_pobject **order;
	struct made_entry *made;
	size_t len, next, at_once, nr_threads;
	git_thread *threads;
	git_cond room;
};

static size_t entry_cost(const git_pobject *po)
{
	return (po->delta ? po->delta_size : po->size) + 512;
}

static void *make_entries(void *arg)
{
	struct makers *makers = arg;
	git_packbuilder *pb = makers->pb;
	git_zstream zstream = GIT_ZSTREAM_INIT;
	git_interrupt interrupt;
	int no_zstream = init_deflate(&zstream, pb);

	if (git_packbuilder__progress_lock(pb) != 0)
		return NULL;

	while (!git_atomic32_get(&pb->stopped)) {
		struct made_entry made = { NULL };
		size_t i, cost;

		while (makers->next < makers->len && !makers->made[makers->next].wanted)
			makers->next++;

		if ((i = makers->next) == makers->len)
			break;

		cost = entry_cost(makers->order[i]);

		if (makers->at_once && makers->at_once + cost > MAKE_AT_ONCE) {
			git_cond_wait(&makers->room, &pb->progress_mutex);
			continue;
		}

		makers->next++;
		makers->at_once += cost;
		/* (the next one may find room, too, or the end: `room` wakes one at a time) */
		git_cond_signal(&makers->room);
		git_packbuilder__progress_unlock(pb);

		git_interrupt__begin(&interrupt, ask_the_one_who_began, pb);
		made.error = no_zstream ? -1 : make_entry(&made, pb, makers->order[i], &zstream);
		git_interrupt__end(&interrupt);

		if (made.error < 0)
			git_error_save(&made.why);

		made.wanted = made.done = 1;

		if (git_packbuilder__progress_lock(pb) != 0)
			return NULL;

		makers->made[i] = made;
		git_cond_signal(&pb->progress_cond);
	}

	git_cond_signal(&makers->room);
	git_packbuilder__progress_unlock(pb);
	git_zstream_free(&zstream);
	return NULL;
}

static int start_makers(struct makers *makers, git_packbuilder *pb, git_pobject **order, size_t len)
{
	size_t i, jobs = 0, threads;
	uint64_t bytes = 0;

	memset(makers, 0, sizeof(*makers));
	makers->pb = pb;
	makers->order = order;
	makers->len = len;

	if (threads_for(pb, len, UINT64_MAX) < 2)
		return 0;

	makers->made = git__calloc(len, sizeof(*makers->made));
	GIT_ERROR_CHECK_ALLOC(makers->made);

	for (i = 0; i < len; i++) {
		if (order[i]->copy || order[i]->z_delta_size || entry_cost(order[i]) > MAKE_LARGEST)
			continue;

		makers->made[i].wanted = 1;
		bytes += entry_cost(order[i]);
		jobs++;
	}

	if ((threads = threads_for(pb, jobs, bytes)) > 1) {
		makers->threads = git__calloc(threads, sizeof(*makers->threads));
		GIT_ERROR_CHECK_ALLOC(makers->threads);

		if (git_cond_init(&makers->room) != 0) {
			git__free(makers->threads);
			makers->threads = NULL;
			threads = 0;
		}

		git_atomic32_set(&pb->stopped, 0);

		for (i = 0; i < threads; i++) {
			if (start_thread(&makers->threads[i], make_entries, makers) != 0)
				break;

			makers->nr_threads++;
		}
	}

	/* (without one the thread that writes does all) */
	if (!makers->nr_threads) {
		git__free(makers->made);
		makers->made = NULL;
	}

	return 0;
}

static void stop_makers(struct makers *makers)
{
	size_t i;

	if (makers->nr_threads) {
		git_packbuilder__progress_lock(makers->pb);
		git_atomic32_set(&makers->pb->stopped, 1);
		git_cond_signal(&makers->room);
		git_packbuilder__progress_unlock(makers->pb);

		for (i = 0; i < makers->nr_threads; i++)
			git_thread_join(&makers->threads[i], NULL);

		for (i = 0; i < makers->len; i++)
			made_entry_dispose(&makers->made[i]);
	}

	if (makers->threads)
		git_cond_free(&makers->room);

	git__free(makers->threads);
	git__free(makers->made);
}

/* Waits for an entry; `out` is NULL when nobody makes it. */
static int wait_for_entry(struct made_entry **out, struct makers *makers, size_t i)
{
	struct made_entry *made = makers->made ? &makers->made[i] : NULL;
	git_packbuilder *pb = makers->pb;
	int error = 0;

	*out = NULL;

	if (!made)
		return 0;

	GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);

	if (!made->wanted) {
		git_packbuilder__progress_unlock(pb);
		return 0;
	}

	while (!made->done) {
		git_cond_wait(&pb->progress_cond, &pb->progress_mutex);
		git_packbuilder__progress_unlock(pb);

		if ((error = git_server_wait__check(0, 0)) < 0)
			return error;

		GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
	}

	git_packbuilder__progress_unlock(pb);

	if (made->error < 0) {
		git_error_restore(made->why);
		made->why = NULL;
		return made->error;
	}

	*out = made;
	return 0;
}

static int entry_is_written(struct makers *makers, size_t i, size_t cost)
{
	made_entry_dispose(&makers->made[i]);

	GIT_ASSERT(git_packbuilder__progress_lock(makers->pb) == 0);
	makers->at_once -= cost;
	git_cond_signal(&makers->room);
	git_packbuilder__progress_unlock(makers->pb);
	return 0;
}

#else

struct makers {
	int unused;
};

static int start_makers(struct makers *makers, git_packbuilder *pb, git_pobject **order, size_t len)
{
	GIT_UNUSED(makers); GIT_UNUSED(pb); GIT_UNUSED(order); GIT_UNUSED(len);
	return 0;
}

static void stop_makers(struct makers *makers)
{
	GIT_UNUSED(makers);
}

static int wait_for_entry(struct made_entry **out, struct makers *makers, size_t i)
{
	GIT_UNUSED(makers); GIT_UNUSED(i);
	*out = NULL;
	return 0;
}

static int entry_is_written(struct makers *makers, size_t i, size_t cost)
{
	GIT_UNUSED(makers); GIT_UNUSED(i); GIT_UNUSED(cost);
	return 0;
}

#endif

static int write_pack(git_packbuilder *pb,
	int (*write_cb)(void *buf, size_t size, void *cb_data),
	void *cb_data)
{
	git_pobject **write_order, **order = NULL;
	struct makers makers;
	struct git_pack_header ph;
	git_oid entry_oid;
	size_t i, len = 0;
	int error;

	if ((error = compute_write_order(&write_order, pb)) < 0)
		return error;

	if (!git__is_uint32(pb->nr_objects)) {
		git_error_set(GIT_ERROR_INVALID, "too many objects");
		error = -1;
		goto done;
	}

	/* Simple Git Desktop: with the bases where they go, before the first is written */
	if (pb->nr_objects) {
		order = git__calloc(pb->nr_objects, sizeof(*order));

		for (i = 0; order && !error && i < pb->nr_objects; i++)
			error = add_with_bases(order, &len, pb, write_order[i]);

		if (!order || error < 0) {
			error = -1;
			goto done;
		}
	}

	/* Write pack header */
	ph.hdr_signature = htonl(PACK_SIGNATURE);
	ph.hdr_version = htonl(PACK_VERSION);
	ph.hdr_entries = htonl(pb->nr_objects);

	if ((error = write_and_hash(pb, &ph, sizeof(ph), write_cb, cb_data)) < 0)
		goto done;

	pb->nr_written = 0;

	if ((error = start_makers(&makers, pb, order, len)) < 0)
		goto stop;

	for (i = 0; i < len; i++) {
		size_t cost = (order[i]->delta ? order[i]->delta_size : order[i]->size) + 512;
		struct made_entry *made;

		if ((error = wait_for_entry(&made, &makers, i)) < 0 ||
		    (error = write_object(pb, order[i], made, write_cb, cb_data)) < 0 ||
		    (made && (error = entry_is_written(&makers, i, cost)) < 0))
			goto stop;
	}

	memset(&entry_oid, 0, sizeof(git_oid));

	if ((error = git_hash_final(entry_oid.id, &pb->ctx)) < 0)
		goto stop;

	error = write_cb(entry_oid.id, git_oid_size(pb->oid_type), cb_data);

stop:
	stop_makers(&makers);

done:
	/* if callback cancelled writing, we must still free delta_data */
	for (i = 0; i < pb->nr_objects; i++) {
		git__free(pb->object_list[i].delta_data);
		pb->object_list[i].delta_data = NULL;
	}

	git__free(order);
	git__free(write_order);
	return error;
}

static int write_pack_buf(void *buf, size_t size, void *data)
{
	git_str *b = (git_str *)data;
	return git_str_put(b, buf, size);
}

static int type_size_sort(const void *_a, const void *_b)
{
	const git_pobject *a = (git_pobject *)_a;
	const git_pobject *b = (git_pobject *)_b;

	if (a->type > b->type)
		return -1;
	if (a->type < b->type)
		return 1;
	if (a->hash > b->hash)
		return -1;
	if (a->hash < b->hash)
		return 1;
	/*
	 * TODO
	 *
	if (a->preferred_base > b->preferred_base)
		return -1;
	if (a->preferred_base < b->preferred_base)
		return 1;
	*/
	if (a->size > b->size)
		return -1;
	if (a->size < b->size)
		return 1;
	return a < b ? -1 : (a > b); /* newest first */
}

static int delta_cacheable(
	git_packbuilder *pb,
	size_t src_size,
	size_t trg_size,
	size_t delta_size)
{
	size_t new_size;

	if (git__add_sizet_overflow(&new_size, pb->delta_cache_size, delta_size))
		return 0;

	if (pb->max_delta_cache_size && new_size > pb->max_delta_cache_size)
		return 0;

	if (delta_size < pb->cache_max_small_delta_size)
		return 1;

	/* cache delta, if objects are large enough compared to delta size */
	if ((src_size >> 20) + (trg_size >> 21) > (delta_size >> 10))
		return 1;

	return 0;
}

static int try_delta(git_packbuilder *pb, struct unpacked *trg,
		     struct unpacked *src, size_t max_depth,
			 size_t *mem_usage, int *ret)
{
	git_pobject *trg_object = trg->object;
	git_pobject *src_object = src->object;
	git_odb_object *obj;
	size_t trg_size, src_size, delta_size, sizediff, max_size, sz;
	size_t ref_depth;
	void *delta_buf;
	int delta_error;

	/* Don't bother doing diffs between different types */
	if (trg_object->type != src_object->type) {
		*ret = -1;
		return 0;
	}

	*ret = 0;

	/*
	 * Simple Git Desktop: one pack has both, and the target goes out whole
	 * as it lies there, also when the source has to be made anew. Whoever
	 * made the pack has looked for deltas between its objects.
	 */
	if (trg_object->pack && trg_object->pack == src_object->pack &&
	    !trg_object->remade)
		return 0;

	/* Let's not bust the allowed depth. */
	if (src->depth >= max_depth)
		return 0;

	/* Now some size filtering heuristics. */
	trg_size = trg_object->size;
	if (!trg_object->delta) {
		max_size = trg_size/2 - 20;
		ref_depth = 1;
	} else {
		max_size = trg_object->delta_size;
		ref_depth = trg->depth;
	}

	max_size = (uint64_t)max_size * (max_depth - src->depth) /
					(max_depth - ref_depth + 1);
	if (max_size == 0)
		return 0;

	src_size = src_object->size;
	sizediff = src_size < trg_size ? trg_size - src_size : 0;
	if (sizediff >= max_size)
		return 0;
	if (trg_size < src_size / 32)
		return 0;

	/* Load data if not already done */
	if (!trg->data) {
		int error = read_for_pack(&obj, pb->odb, &trg_object->id);

		if (error < 0)
			return error;

		sz = git_odb_object_size(obj);
		trg->data = git__malloc(sz);
		GIT_ERROR_CHECK_ALLOC(trg->data);
		memcpy(trg->data, git_odb_object_data(obj), sz);

		git_odb_object_free(obj);

		if (sz != trg_size) {
			git_error_set(GIT_ERROR_INVALID,
				   "inconsistent target object length");
			return -1;
		}

		*mem_usage += sz;
	}
	if (!src->data) {
		size_t obj_sz;
		int error = read_for_pack(&obj, pb->odb, &src_object->id);

		if (error < 0)
			return error;

		if (!git__is_ulong(obj_sz = git_odb_object_size(obj)))
			return -1;

		sz = obj_sz;
		src->data = git__malloc(sz);
		GIT_ERROR_CHECK_ALLOC(src->data);
		memcpy(src->data, git_odb_object_data(obj), sz);

		git_odb_object_free(obj);

		if (sz != src_size) {
			git_error_set(GIT_ERROR_INVALID,
				   "inconsistent source object length");
			return -1;
		}

		*mem_usage += sz;
	}
	if (!src->index) {
		int error = git_delta_index_init(&src->index, src->data, src_size);

		/* Simple Git Desktop: stopped, which doesn't mean that there is no delta */
		if (error == GIT_EUSER)
			return error;
		if (error < 0)
			return 0; /* suboptimal pack - out of memory */

		*mem_usage += git_delta_index_size(src->index);
	}

	delta_error = git_delta_create_from_index(&delta_buf, &delta_size, src->index, trg->data, trg_size,
		max_size);
	if (delta_error < 0)
		return delta_error == GIT_EUSER ? delta_error : 0;

	if (trg_object->delta) {
		/* Prefer only shallower same-sized deltas. */
		if (delta_size == trg_object->delta_size &&
		    src->depth + 1 >= trg->depth) {
			git__free(delta_buf);
			return 0;
		}
	}

	GIT_ASSERT(git_packbuilder__cache_lock(pb) == 0);

	if (trg_object->delta_data) {
		git__free(trg_object->delta_data);
		GIT_ASSERT(pb->delta_cache_size >= trg_object->delta_size);
		pb->delta_cache_size -= trg_object->delta_size;
		trg_object->delta_data = NULL;
	}
	if (delta_cacheable(pb, src_size, trg_size, delta_size)) {
		bool overflow = git__add_sizet_overflow(
			&pb->delta_cache_size, pb->delta_cache_size, delta_size);

		GIT_ASSERT(git_packbuilder__cache_unlock(pb) == 0);

		if (overflow) {
			git__free(delta_buf);
			return -1;
		}

		trg_object->delta_data = git__realloc(delta_buf, delta_size);
		GIT_ERROR_CHECK_ALLOC(trg_object->delta_data);
	} else {
		/* create delta when writing the pack */
		GIT_ASSERT(git_packbuilder__cache_unlock(pb) == 0);
		git__free(delta_buf);
	}

	trg_object->delta = src_object;
	trg_object->delta_size = delta_size;
	trg_object->copy = 0;
	trg->depth = src->depth + 1;

	*ret = 1;
	return 0;
}

static size_t check_delta_limit(git_pobject *me, size_t n)
{
	git_pobject *child = me->delta_child;
	size_t m = n;

	while (child) {
		size_t c = check_delta_limit(child, n + 1);
		if (m < c)
			m = c;
		child = child->delta_sibling;
	}
	return m;
}

static size_t free_unpacked(struct unpacked *n)
{
	size_t freed_mem = 0;

	if (n->index) {
		freed_mem += git_delta_index_size(n->index);
		git_delta_index_free(n->index);
	}
	n->index = NULL;

	if (n->data) {
		freed_mem += n->object->size;
		git__free(n->data);
		n->data = NULL;
	}
	n->object = NULL;
	n->depth = 0;
	return freed_mem;
}

static int report_delta_progress(
	git_packbuilder *pb, uint32_t count, bool force)
{
	int ret;

	if (pb->failure)
		return pb->failure;

	if (pb->progress_cb) {
		uint64_t current_time = git_time_monotonic();
		uint64_t elapsed = current_time - pb->last_progress_report_time;

		if (force || elapsed >= MIN_PROGRESS_UPDATE_INTERVAL) {
			pb->last_progress_report_time = current_time;

			ret = pb->progress_cb(
				GIT_PACKBUILDER_DELTAFICATION,
				count, pb->nr_objects, pb->payload);

			if (ret) {
				pb->failure = ret;
				return git_error_set_after_callback(ret);
			}
		}
	}

	return 0;
}

/*
 * Simple Git Desktop: `back` objects lie before `list` that can be bases for
 * those in it; another thread may be looking for theirs (README.md, patch 154).
 */
static int find_deltas(git_packbuilder *pb, git_pobject **list,
	size_t *list_size, size_t back, size_t window, size_t depth, bool is_alone)
{
	git_pobject *po;
	git_zstream zstream = GIT_ZSTREAM_INIT;
	struct unpacked *array;
	size_t idx = 0, count = 0;
	size_t mem_usage = 0;
	git_interrupt interrupt;
	size_t i;
	int error = -1;

	array = git__calloc(window, sizeof(struct unpacked));
	GIT_ERROR_CHECK_ALLOC(array);

	if ((error = init_deflate(&zstream, pb)) < 0)
		goto on_error;

	/* (what is read of them, nobody changes; `mend_depths` counts how deep they lie) */
	for (idx = count = back, i = 0; i < back; i++)
		array[i].object = *(list - back + i);

	for (;;) {
		struct unpacked *n = array + idx;
		size_t max_depth, j, best_base = SIZE_MAX;

		GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
		if (!*list_size) {
			GIT_ASSERT(git_packbuilder__progress_unlock(pb) == 0);
			break;
		}

		pb->nr_deltified += 1;
		if (is_alone) {
			if ((error = report_delta_progress(pb, pb->nr_deltified, false)) < 0) {
				GIT_ASSERT(git_packbuilder__progress_unlock(pb) == 0);
				goto on_error;
			}
		}
#ifdef GIT_THREADS
		else {
			wake_to_look(pb);
		}
#endif

		po = *list++;
		(*list_size)--;
		GIT_ASSERT(git_packbuilder__progress_unlock(pb) == 0);

		mem_usage -= free_unpacked(n);
		n->object = po;

		while (pb->window_memory_limit &&
		       mem_usage > pb->window_memory_limit &&
		       count > 1) {
			size_t tail = (idx + window - count) % window;
			mem_usage -= free_unpacked(array + tail);
			count--;
		}

		/*
		 * If the current object is at pack edge, take the depth the
		 * objects that depend on the current object into account
		 * otherwise they would become too deep.
		 */
		max_depth = depth;
		if (po->delta_child) {
			size_t delta_limit = check_delta_limit(po, 0);

			if (delta_limit > max_depth)
				goto next;

			max_depth -= delta_limit;
		}

		j = window;
		while (--j > 0) {
			int ret;
			size_t other_idx = idx + j;
			struct unpacked *m;

			if (other_idx >= window)
				other_idx -= window;

			m = array + other_idx;
			if (!m->object)
				break;

			/* Simple Git Desktop: and the search for deltas */
			if ((error = is_alone ? git_server_wait__check(0, 0) :
					(git_atomic32_get(&pb->stopped) ? GIT_EUSER : 0)) < 0)
				goto on_error;

			git_interrupt__begin(&interrupt, is_alone ? ask_for_cancel : ask_the_one_who_began, pb);
			error = try_delta(pb, n, m, max_depth, &mem_usage, &ret);
			git_interrupt__end(&interrupt);

			if (error < 0)
				goto on_error;
			if (ret < 0)
				break;
			else if (ret > 0)
				best_base = other_idx;
		}

		/*
		 * If we decided to cache the delta data, then it is best
		 * to compress it right away.  First because we have to do
		 * it anyway, and doing it here while we're threaded will
		 * save a lot of time in the non threaded write phase,
		 * as well as allow for caching more deltas within
		 * the same cache size limit.
		 * ...
		 * But only if not writing to stdout, since in that case
		 * the network is most likely throttling writes anyway,
		 * and therefore it is best to go to the write phase ASAP
		 * instead, as we can afford spending more time compressing
		 * between writes at that moment.
		 */
		if (po->delta_data) {
			unsigned char *z_delta = NULL;

			git_interrupt__begin(&interrupt, is_alone ? ask_for_cancel : ask_the_one_who_began, pb);
			error = deflate_all(&z_delta, &po->z_delta_size, &zstream, po->delta_data, po->delta_size);
			git_interrupt__end(&interrupt);

			if (error < 0)
				goto on_error;

			git__free(po->delta_data);
			po->delta_data = z_delta;

			GIT_ASSERT(git_packbuilder__cache_lock(pb) == 0);
			pb->delta_cache_size -= po->delta_size;
			pb->delta_cache_size += po->z_delta_size;
			GIT_ASSERT(git_packbuilder__cache_unlock(pb) == 0);
		}

		/*
		 * If we made n a delta, and if n is already at max
		 * depth, leaving it in the window is pointless.  we
		 * should evict it first.
		 */
		if (po->delta && max_depth <= n->depth)
			continue;

		/*
		 * Move the best delta base up in the window, after the
		 * currently deltified object, to keep it longer.  It will
		 * be the first base object to be attempted next.
		 */
		if (po->delta) {
			struct unpacked swap = array[best_base];
			size_t dist = (window + idx - best_base) % window;
			size_t dst = best_base;
			while (dist--) {
				size_t src = (dst + 1) % window;
				array[dst] = array[src];
				dst = src;
			}
			array[dst] = swap;
		}

		next:
		idx++;
		if (count + 1 < window)
			count++;
		if (idx >= window)
			idx = 0;
	}
	error = 0;

on_error:
	for (i = 0; i < window; ++i) {
		git__free(array[i].index);
		git__free(array[i].data);
	}
	git__free(array);
	git_zstream_free(&zstream);

	return error;
}

/*
 * Simple Git Desktop: the list is cut into pieces that are searched on their
 * own, the same ones for any number of threads, so that the pack is, too.
 */
#define PIECE_LEAST 256
#define PIECES_MOST 64
#define SHARES 16 /* a piece that has clearly more than one of them of the work is cut again */
#define WORK_LEAST (1024 * 1024)

struct searchers {
	git_packbuilder *pb;
	git_pobject **list;
	size_t ends[PIECES_MOST + SHARES];
	size_t nr_pieces, next, window, depth, at_work;
	int error;
	git_error *why;
};

/*
 * How many bytes are to be compared for an object: none for one that goes out
 * whole from the pack that all those before it in the window are in, too (see
 * try_delta). `same` counts those; it begins with 0 for the first of the list.
 */
static size_t work_of(struct searchers *all, size_t i, size_t *same)
{
	git_pobject *po = all->list[i];

	*same = (i && po->pack && po->pack == all->list[i - 1]->pack) ? *same + 1 : 0;

	return po->pack && !po->remade && *same >= min(i, all->window - 1) ? 0 : po->size;
}

/* Of the last search that had enough for it: all that was to be compared, and the most that one piece had. For tests. */
git_atomic_ssize git_packbuilder__compared, git_packbuilder__compared_in_one;

/*
 * README.md, patch 149: what has to be compared can lie close together in the
 * list, and one thread would then have most of the work. A piece with much of
 * it is cut again, only where a name begins, and there where the first object
 * has least to compare. Each piece reads the window before it, too, so none is
 * made that has not twice as many to compare (patch 154).
 */
static void cut_by_work(struct searchers *all, size_t len)
{
	size_t by_number[PIECES_MOST], pieces = all->nr_pieces, same = 0, nth, i;
	uint64_t work = 0, most = 0, share;

	for (i = 0; i < len; i++)
		work += work_of(all, i, &same);

	/* (nothing can become a delta that isn't one) */
	if (!work)
		all->nr_pieces = 0;

	if (work < WORK_LEAST)
		return;

	git_atomic_ssize_set(&git_packbuilder__compared, (ssize_t)work);
	share = work / SHARES;
	memcpy(by_number, all->ends, pieces * sizeof(*by_number));
	all->nr_pieces = 0;

	for (nth = 0, i = 0, same = 0; nth < pieces; nth++) {
		size_t cut = 0, least = 0, compared = 0, compared_before = 0;
		uint64_t before = 0;

		for (work = 0; i < by_number[nth]; i++) {
			git_pobject *po = all->list[i];
			size_t own = work_of(all, i, &same);

			if (work >= share && compared >= 2 * all->window && (!cut || own < least) &&
			    (!po->hash || po->hash != all->list[i - 1]->hash)) {
				cut = i;
				least = own;
				before = work;
				compared_before = compared;
			}

			work += own;
			compared += own > 0;

			if (cut && work >= share + share / 2) {
				all->ends[all->nr_pieces++] = cut;
				most = max(most, before);
				work -= before;
				compared -= compared_before;
				cut = 0;
			}
		}

		all->ends[all->nr_pieces++] = by_number[nth];
		most = max(most, work);
	}

	git_atomic_ssize_set(&git_packbuilder__compared_in_one, (ssize_t)most);
}

static void cut_into_pieces(struct searchers *all, size_t len)
{
	size_t pieces = min(max(len / PIECE_LEAST, 1), PIECES_MOST), at = 0, i;

	for (i = 1; i < pieces; i++) {
		size_t end = (size_t)((uint64_t)len * i / pieces), latest = min(end + len / pieces / 2, len);

		/* (versions of one file stay together, if they aren't too many) */
		while (end < latest && all->list[end]->hash && all->list[end]->hash == all->list[end - 1]->hash)
			end++;

		if (end > at && end < len)
			all->ends[all->nr_pieces++] = at = end;
	}

	all->ends[all->nr_pieces++] = len;

	cut_by_work(all, len);
}

static int search_piece(struct searchers *all, size_t nth, bool is_alone)
{
	size_t from = nth ? all->ends[nth - 1] : 0, len = all->ends[nth] - from;

	return find_deltas(all->pb, all->list + from, &len, min(from, all->window - 1), all->window, all->depth, is_alone);
}

#ifdef GIT_THREADS

static void *search_pieces(void *arg)
{
	struct searchers *all = arg;
	git_packbuilder *pb = all->pb;

	if (git_packbuilder__progress_lock(pb) != 0)
		return NULL;

	while (all->next < all->nr_pieces && !git_atomic32_get(&pb->stopped)) {
		size_t nth = all->next++;
		int error;

		git_packbuilder__progress_unlock(pb);
		error = search_piece(all, nth, false);

		if (git_packbuilder__progress_lock(pb) != 0)
			return NULL;

		/* (the first error is the one that is told) */
		if (error < 0 && !git_atomic32_get(&pb->stopped)) {
			all->error = error;
			git_error_save(&all->why);
			git_atomic32_set(&pb->stopped, 1);
		}
	}

	all->at_work--;
	git_cond_signal(&pb->progress_cond);
	git_packbuilder__progress_unlock(pb);
	return NULL;
}

static int search_with_threads(struct searchers *all, size_t nr_threads)
{
	git_packbuilder *pb = all->pb;
	git_thread *threads;
	size_t i, started = 0;
	int error = 0;

	threads = git__calloc(nr_threads, sizeof(*threads));
	GIT_ERROR_CHECK_ALLOC(threads);

	git_atomic32_set(&pb->stopped, 0);
	GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);

	for (i = 0; i < nr_threads; i++) {
		if (start_thread(&threads[i], search_pieces, all) != 0)
			break;

		started++;
		all->at_work++;
	}

	while (all->at_work) {
		uint32_t count = pb->nr_deltified;

		git_cond_wait(&pb->progress_cond, &pb->progress_mutex);

		if (error < 0)
			continue;

		git_packbuilder__progress_unlock(pb);

		if ((error = git_server_wait__check(0, 0)) < 0 ||
		    (error = report_delta_progress(pb, count, false)) < 0)
			git_atomic32_set(&pb->stopped, 1);

		git_packbuilder__progress_lock(pb);
	}

	git_packbuilder__progress_unlock(pb);

	for (i = 0; i < started; i++)
		git_thread_join(&threads[i], NULL);

	git__free(threads);

	if (!error && all->error < 0) {
		git_error_restore(all->why);
		return all->error;
	}

	git_error_free(all->why);

	/* (no thread to be had: what is left is done here) */
	while (!error && all->next < all->nr_pieces)
		error = search_piece(all, all->next++, true);

	return error;
}

#endif

/* `po` becomes a delta of `base`, or goes out whole when that is no gain. It is made when the pack is written. */
static int change_base(git_packbuilder *pb, git_pobject *po, git_pobject *base)
{
	git_odb_object *src = NULL, *trg = NULL;
	git_interrupt interrupt;
	void *delta = NULL;
	size_t size = 0;
	int error;

	if (po->delta_data) {
		git__free(po->delta_data);
		po->delta_data = NULL;
		pb->delta_cache_size -= po->z_delta_size;
	}

	po->delta = NULL;
	po->delta_size = po->z_delta_size = 0;

	/* (as in find_deltas: a cancel ends the work on a large object) */
	git_interrupt__begin(&interrupt, ask_for_cancel, pb);

	if ((error = read_for_pack(&src, pb->odb, &base->id)) == 0 &&
	    (error = read_for_pack(&trg, pb->odb, &po->id)) == 0)
		error = git_delta(&delta, &size, git_odb_object_data(src), git_odb_object_size(src),
			git_odb_object_data(trg), git_odb_object_size(trg), po->size / 2 - 20);

	git_interrupt__end(&interrupt);

	if (!error && delta) {
		po->delta = base;
		po->delta_size = size;
	} else if (error == GIT_EBUFS) {
		git_error_clear();
		error = 0;
	}

	git__free(delta);
	git_odb_object_free(src);
	git_odb_object_free(trg);
	return error;
}

/*
 * README.md, patch 154: each piece took the bases before it for whole, but they
 * can be deltas themselves. What lies too deep gets a base half as deep, one of
 * those that its own is made from. A base is always earlier in the list.
 */
static int mend_depths(struct searchers *all, size_t len)
{
	git_packbuilder *pb = all->pb;
	size_t *depths, i;
	int error = 0;

	if (all->nr_pieces < 2)
		return 0;

	depths = git__calloc(pb->nr_objects, sizeof(*depths));
	GIT_ERROR_CHECK_ALLOC(depths);

#define DEPTH_OF(po) depths[(po) - pb->object_list]

	for (i = 0; i < len && !error; i++) {
		git_pobject *po = all->list[i], *base = po->delta;

		if (base && DEPTH_OF(base) >= all->depth) {
			if ((error = git_server_wait__check(0, 0)) < 0)
				break;

			while (DEPTH_OF(base) > all->depth / 2)
				base = base->delta;

			error = change_base(pb, po, base);
		}

		DEPTH_OF(po) = po->delta ? DEPTH_OF(po->delta) + 1 : 0;
	}

#undef DEPTH_OF

	git__free(depths);
	return error;
}

static int ll_find_deltas(git_packbuilder *pb, git_pobject **list,
			  size_t list_size, size_t window, size_t depth)
{
	struct searchers all = { pb, list };
	uint64_t bytes = 0;
	size_t threads, i;
	int error = 0;

	all.window = window;
	all.depth = depth;
	cut_into_pieces(&all, list_size);

	for (i = 0; i < list_size; i++)
		bytes += list[i]->size;

	threads = threads_for(pb, all.nr_pieces, bytes);

#ifdef GIT_THREADS
	if (threads > 1)
		error = search_with_threads(&all, threads);
#endif

	while (threads < 2 && !error && all.next < all.nr_pieces)
		error = search_piece(&all, all.next++, true);

	return error ? error : mend_depths(&all, list_size);
}

/* Simple Git Desktop: from here to git_packbuilder__prepare, what can be copied (README.md, patch 31) */

static void release_packs(git_packbuilder *pb)
{
	struct git_pack_file *p;
	size_t i;

	git_vector_foreach(&pb->packs, i, p)
		git_mwindow_put_pack(p);

	git_vector_clear(&pb->packs);
}

static int by_pack_and_offset(const void *_a, const void *_b)
{
	const git_pobject *a = _a, *b = _b;

	if (a->pack != b->pack)
		return (uintptr_t)a->pack < (uintptr_t)b->pack ? -1 : 1;

	return a->pack_offset < b->pack_offset ? -1 : (a->pack_offset > b->pack_offset);
}

/* Which pack has each object, if one does: a list of those, one pack after the other. */
static int locate_objects(git_pobject **list, size_t *len, git_packbuilder *pb)
{
	struct git_pack_file *last = NULL;
	size_t i, k;
	int error;

	*len = 0;

	for (i = 0; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;
		struct git_pack_entry e;

		if ((i % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
			return error;

		if (po->copy)
			po->delta = NULL;

		po->copy = 0;
		po->remade = 0;
		po->pack = NULL;

		if (git_odb__find_packed(&e, pb->odb, &po->id) < 0)
			continue;

		/* (one of these holds the pack for all its objects) */
		if (e.p == last || git_vector_search(&k, &pb->packs, e.p) == 0) {
			git_mwindow_put_pack(e.p);
		} else if ((error = git_vector_insert_sorted(&pb->packs, e.p, NULL)) < 0) {
			git_mwindow_put_pack(e.p);
			return error;
		}

		last = po->pack = e.p;
		po->pack_offset = e.offset;
		list[(*len)++] = po;
	}

	git_error_clear();
	git__tsort((void **)list, *len, by_pack_and_offset);
	return 0;
}

static int by_place(const void *key, const void *_place)
{
	const git_packfile_place *place = _place;
	off64_t offset = *(const off64_t *)key;

	return offset < place->offset ? -1 : (offset > place->offset);
}

/* A delta is copied when its base goes into the new pack, too. */
static void copy_with_base(git_pobject *po, git_pobject *base)
{
	if (base && base != po && base->type == po->type) {
		po->delta = base;
		po->copy = 1;
	}
}

static int by_base_offset(const void *_a, const void *_b)
{
	const git_pobject *a = _a, *b = _b;
	return a->offset < b->offset ? -1 : (a->offset > b->offset);
}

/* The objects of one pack: which of its entries are what is needed here. */
static int find_copies_in(git_packbuilder *pb, git_pobject **list, size_t len)
{
	struct git_pack_file *p = list[0]->pack;
	git_packfile_place *places = NULL;
	git_pobject **orphans = NULL;
	size_t i, n = 0, nr_orphans = 0;
	int error = 0;

	places = git__calloc(len, sizeof(*places));
	orphans = git__calloc(len, sizeof(*orphans));

	if (!places || !orphans) {
		error = -1;
		goto done;
	}

	for (i = 0; i < len; i++) {
		if (n && places[n - 1].offset == list[i]->pack_offset)
			continue;

		places[n].offset = list[i]->pack_offset;
		places[n++].payload = list[i];
	}

	/* (without a CRC, or with a pack that can't be read, nothing is copied) */
	if (git_packfile_find_places(p, places, n) < 0)
		goto done;

	for (i = 0; i < n; i++) {
		git_packfile_place *place = &places[i], *base;
		git_pobject *po = place->payload, *base_po = NULL;
		git_packfile_entry_head head;
		git_oid id;

		if ((i % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
			goto done;

		if (place->found != 1 ||
		    git_packfile_nth_id(&id, p, place->nth) < 0 ||
		    !git_oid_equal(&id, &po->id) ||
		    git_packfile_read_entry_head(&head, p, place->offset, place->end) < 0)
			continue;

		po->pack_end = place->end;
		po->pack_data = head.data;
		po->pack_crc = place->crc;

		switch ((int)head.type) {
		case GIT_PACKFILE_REF_DELTA:
			po->delta_size = head.size;

			if (git_packbuilder_pobjectmap_get(&base_po, &pb->object_ix, &head.base_id) == 0)
				copy_with_base(po, base_po);
			break;
		case GIT_PACKFILE_OFS_DELTA:
			po->delta_size = head.size;
			base = bsearch(&head.base_offset, places, n, sizeof(*places), by_place);

			if (base && base->found == 1) {
				copy_with_base(po, base->payload);
			} else {
				po->offset = head.base_offset;
				orphans[nr_orphans++] = po;
			}
			break;
		default:
			po->copy = (head.type == po->type && head.size == po->size);
		}
	}

	/* A base that isn't taken from this pack can be taken from another one. */
	if (!nr_orphans || pb->packs.length < 2)
		goto done;

	git__tsort((void **)orphans, nr_orphans, by_base_offset);
	memset(places, 0, len * sizeof(*places));

	for (i = n = 0; i < nr_orphans; i++) {
		if (!n || places[n - 1].offset != orphans[i]->offset)
			places[n++].offset = orphans[i]->offset;
	}

	if (git_packfile_find_places(p, places, n) < 0)
		goto done;

	for (i = 0; i < nr_orphans; i++) {
		git_packfile_place *base = bsearch(&orphans[i]->offset, places, n, sizeof(*places), by_place);
		git_pobject *base_po;
		git_oid id;

		if (base && base->found == 1 &&
		    git_packfile_nth_id(&id, p, base->nth) == 0 &&
		    git_packbuilder_pobjectmap_get(&base_po, &pb->object_ix, &id) == 0)
			copy_with_base(orphans[i], base_po);
	}

done:
	git__free(places);
	git__free(orphans);
	return error;
}

/* Two packs can have two objects each as a delta on the other. One of a circle isn't copied. */
static void break_circles(git_packbuilder *pb)
{
	size_t i;

	/* `filled`: looked at; `recursing`: in this walk */
	for (i = 0; i < pb->nr_objects; i++)
		pb->object_list[i].filled = 0;

	for (i = 0; i < pb->nr_objects; i++) {
		git_pobject *first = pb->object_list + i, *po = first, *last = NULL;

		while (po && !po->filled && !po->recursing) {
			po->recursing = 1;
			last = po;
			po = po->delta;
		}

		if (po && po->recursing) {
			last->delta = NULL;
			last->copy = 0;
			last->remade = 1;
		}

		for (po = first; po && po->recursing; po = po->delta) {
			po->recursing = 0;
			po->filled = 1;
		}
	}
}

static int find_copies(git_packbuilder *pb)
{
	git_pobject **list;
	size_t i, from, len;
	int error;

	release_packs(pb);

	list = git__mallocarray(pb->nr_objects, sizeof(*list));
	GIT_ERROR_CHECK_ALLOC(list);

	if ((error = locate_objects(list, &len, pb)) < 0)
		goto done;

	for (from = i = 0; i < len; i++) {
		if (i + 1 < len && list[i + 1]->pack == list[i]->pack)
			continue;

		if ((error = find_copies_in(pb, list + from, i + 1 - from)) < 0)
			goto done;

		from = i + 1;
	}

	for (i = 0; i < len; i++)
		list[i]->remade = !list[i]->copy;

	break_circles(pb);
	git_error_clear();

done:
	git__free(list);
	return error;
}

int git_packbuilder__prepare(git_packbuilder *pb)
{
	git_pobject **delta_list;
	size_t i, n = 0;
	int error;

	if (pb->nr_objects == 0 || pb->done)
		return 0; /* nothing to do */

	if ((error = find_copies(pb)) < 0)
		return error;

	if (pb->window_size == 0) {
		pb->done = true;
		return 0;
	}

	/*
	 * Although we do not report progress during deltafication, we
	 * at least report that we are in the deltafication stage
	 */
	if (pb->progress_cb) {
		if ((error = pb->progress_cb(GIT_PACKBUILDER_DELTAFICATION, 0, pb->nr_objects, pb->payload)) < 0)
			return git_error_set_after_callback(error);
	}

	delta_list = git__mallocarray(pb->nr_objects, sizeof(*delta_list));
	GIT_ERROR_CHECK_ALLOC(delta_list);

	for (i = 0; i < pb->nr_objects; ++i) {
		git_pobject *po = pb->object_list + i;

		/* Simple Git Desktop: it goes out as the delta it is */
		if (po->copy && po->delta)
			continue;

		/* Make sure the item is within our size limits */
		if (po->size < 50 || po->size > pb->big_file_threshold)
			continue;

		delta_list[n++] = po;
	}

	if (n > 1) {
		git__tsort((void **)delta_list, n, type_size_sort);
		if ((error = ll_find_deltas(pb, delta_list, n,
				   pb->window_size + 1,
				   pb->depth)) < 0) {
			git__free(delta_list);
			return error;
		}
	}

	error = report_delta_progress(pb, pb->nr_objects, true);

	pb->done = true;
	git__free(delta_list);
	return error;
}

#define PREPARE_PACK error = git_packbuilder__prepare(pb); if (error < 0) { return error; }

/*
 * Simple Git Desktop: the parts of a pack are often a few bytes long, and each
 * call may become a packet, or costs the indexer its mapped windows. They are
 * collected, but what waits doesn't get old while the next objects are made.
 */
#define JOIN_BUFLEN (64 * 1024)
#define JOIN_MAX_AGE 100 /* ms */

struct joined_writes {
	int (*cb)(void *buf, size_t size, void *payload);
	void *payload;
	unsigned char *buf;
	size_t len;
	uint64_t since;
};

static int flush_joined(struct joined_writes *joined)
{
	size_t len = joined->len;

	joined->len = 0;
	return len ? joined->cb(joined->buf, len, joined->payload) : 0;
}

static int write_joined(void *buf, size_t size, void *payload)
{
	struct joined_writes *joined = payload;
	uint64_t now = git_time_monotonic();
	int error;

	if (size > JOIN_BUFLEN - joined->len && (error = flush_joined(joined)) < 0)
		return error;

	if (size >= JOIN_BUFLEN)
		return joined->cb(buf, size, joined->payload);

	if (!joined->len)
		joined->since = now;

	memcpy(joined->buf + joined->len, buf, size);
	joined->len += size;

	return now - joined->since >= JOIN_MAX_AGE ? flush_joined(joined) : 0;
}

int git_packbuilder_foreach(git_packbuilder *pb, int (*cb)(void *buf, size_t size, void *payload), void *payload)
{
	struct joined_writes joined = { cb, payload };
	int error;
	PREPARE_PACK;

	joined.buf = git__malloc(JOIN_BUFLEN);
	GIT_ERROR_CHECK_ALLOC(joined.buf);

	if ((error = write_pack(pb, write_joined, &joined)) == 0)
		error = flush_joined(&joined);

	git__free(joined.buf);
	return error;
}

int git_packbuilder__write_buf(git_str *buf, git_packbuilder *pb)
{
	int error;
	PREPARE_PACK;

	return write_pack(pb, &write_pack_buf, buf);
}

int git_packbuilder_write_buf(git_buf *buf, git_packbuilder *pb)
{
	GIT_BUF_WRAP_PRIVATE(buf, git_packbuilder__write_buf, pb);
}

static int write_cb(void *buf, size_t len, void *payload)
{
	struct pack_write_context *ctx = payload;
	int error = git_indexer_append(ctx->indexer, buf, len, ctx->stats);

	/* Simple Git Desktop: a cancel while the last part was read, too */
	return error < 0 ? error : git_server_wait__check(0, 0);
}

int git_packbuilder_write(
	git_packbuilder *pb,
	const char *path,
	unsigned int mode,
	git_indexer_progress_cb progress_cb,
	void *payload)
{
	int error = -1;
	git_str object_path = GIT_STR_INIT;
	git_indexer_options opts = GIT_INDEXER_OPTIONS_INIT;
	git_indexer *indexer = NULL;
	git_indexer_progress stats = { 0 };
	struct pack_write_context ctx;
	int t;

	PREPARE_PACK;

	if (path == NULL) {
		if ((error = git_repository__item_path(&object_path, pb->repo, GIT_REPOSITORY_ITEM_OBJECTS)) < 0)
			goto cleanup;
		if ((error = git_str_joinpath(&object_path, git_str_cstr(&object_path), "pack")) < 0)
			goto cleanup;
		path = git_str_cstr(&object_path);
	}

	opts.progress_cb = progress_cb;
	opts.payload = payload;

	opts.mode = mode;
	opts.odb = pb->odb;
	opts.oid_type = pb->oid_type;

	error = git_indexer_new(&indexer, path, &opts);

	if (error < 0)
		goto cleanup;

	if (!git_repository__configmap_lookup(&t, pb->repo, GIT_CONFIGMAP_FSYNCOBJECTFILES) && t)
		git_indexer__set_fsync(indexer, 1);

	/*
	 * Simple Git Desktop: whoever calls this has written the pack: what
	 * comes is from `pb` (README.md, patch 153)
	 */
	if ((error = git_indexer__set_own_pack(indexer)) < 0)
		goto cleanup;

	/* Simple Git Desktop: as for a fetch */
	git_indexer__use_settings(indexer, pb->odb);
	git_indexer__set_outside(indexer, pb->odb->outside);

	ctx.indexer = indexer;
	ctx.stats = &stats;

	if ((error = git_packbuilder_foreach(pb, write_cb, &ctx)) < 0)
		goto cleanup;

	if ((error = git_indexer_commit(indexer, &stats)) < 0)
		goto cleanup;

#ifndef GIT_DEPRECATE_HARD
	git_oid_cpy(&pb->pack_oid, git_indexer_hash(indexer));
#endif

	pb->pack_name = git__strdup(git_indexer_name(indexer));
	GIT_ERROR_CHECK_ALLOC(pb->pack_name);

cleanup:
	git_indexer_free(indexer);
	git_str_dispose(&object_path);
	return error;
}

#undef PREPARE_PACK

#ifndef GIT_DEPRECATE_HARD
const git_oid *git_packbuilder_hash(git_packbuilder *pb)
{
	return &pb->pack_oid;
}
#endif

const char *git_packbuilder_name(git_packbuilder *pb)
{
	return pb->pack_name;
}


static int cb_tree_walk(
	const char *root, const git_tree_entry *entry, void *payload)
{
	int error;
	struct tree_walk_context *ctx = payload;

	/* A commit inside a tree represents a submodule commit and should be skipped. */
	if (git_tree_entry_type(entry) == GIT_OBJECT_COMMIT)
		return 0;

	if (!(error = git_str_sets(&ctx->buf, root)) &&
		!(error = git_str_puts(&ctx->buf, git_tree_entry_name(entry))))
		error = git_packbuilder_insert(
			ctx->pb, git_tree_entry_id(entry), git_str_cstr(&ctx->buf));

	return error;
}

int git_packbuilder_insert_commit(git_packbuilder *pb, const git_oid *oid)
{
	git_commit *commit;

	if (git_commit_lookup(&commit, pb->repo, oid) < 0 ||
		git_packbuilder_insert(pb, oid, NULL) < 0)
		return -1;

	if (git_packbuilder_insert_tree(pb, git_commit_tree_id(commit)) < 0)
		return -1;

	git_commit_free(commit);
	return 0;
}

int git_packbuilder_insert_tree(git_packbuilder *pb, const git_oid *oid)
{
	int error;
	git_tree *tree = NULL;
	struct tree_walk_context context = { pb, GIT_STR_INIT };

	if (!(error = git_tree_lookup(&tree, pb->repo, oid)) &&
	    !(error = git_packbuilder_insert(pb, oid, NULL)))
		error = git_tree_walk(tree, GIT_TREEWALK_PRE, cb_tree_walk, &context);

	git_tree_free(tree);
	git_str_dispose(&context.buf);
	return error;
}

int git_packbuilder_insert_recur(git_packbuilder *pb, const git_oid *id, const char *name)
{
	git_object *obj, *target;
	int error;

	GIT_ASSERT_ARG(pb);
	GIT_ASSERT_ARG(id);

	if ((error = git_object_lookup(&obj, pb->repo, id, GIT_OBJECT_ANY)) < 0)
		return error;

	/* Simple Git Desktop: README.md, patch 99. A tag of a tag, as long as it goes on */
	while (git_object_type(obj) == GIT_OBJECT_TAG) {
		if ((error = git_packbuilder_insert(pb, git_object_id(obj), name)) < 0 ||
		    (error = git_object_lookup(&target, pb->repo, git_tag_target_id((git_tag *)obj), GIT_OBJECT_ANY)) < 0)
			goto cleanup;

		git_object_free(obj);
		obj = target;
		id = git_object_id(obj);
		name = NULL;
	}

	switch (git_object_type(obj)) {
	case GIT_OBJECT_BLOB:
		error = git_packbuilder_insert(pb, id, name);
		break;
	case GIT_OBJECT_TREE:
		error = git_packbuilder_insert_tree(pb, id);
		break;
	case GIT_OBJECT_COMMIT:
		error = git_packbuilder_insert_commit(pb, id);
		break;
	default:
		git_error_set(GIT_ERROR_INVALID, "unknown object type");
		error = -1;
	}

cleanup:
	git_object_free(obj);
	return error;
}

int git_packbuilder_foreach_object(git_packbuilder *pb, git_packbuilder_object_cb cb, void *payload)
{
	size_t i;
	int error;

	GIT_ASSERT_ARG(pb);
	GIT_ASSERT_ARG(cb);

	for (i = 0; i < pb->nr_objects; i++) {
		git_pobject *po = pb->object_list + i;

		if ((error = cb(&po->id, po->type, po->size, payload)) != 0)
			return error;
	}

	return 0;
}

size_t git_packbuilder_object_count(git_packbuilder *pb)
{
	return pb->nr_objects;
}

size_t git_packbuilder_written(git_packbuilder *pb)
{
	return pb->nr_written;
}

static int lookup_walk_object(struct walk_object **out, git_packbuilder *pb, const git_oid *id)
{
	struct walk_object *obj;

	obj = git_pool_mallocz(&pb->object_pool, 1);
	if (!obj) {
		git_error_set_oom();
		return -1;
	}

	git_oid_cpy(&obj->id, id);

	*out = obj;
	return 0;
}

int git_packbuilder_insert(git_packbuilder *pb, const git_oid *oid,
			   const char *name)
{
	return insert_with_hash(pb, oid, name_hash(name), NULL);
}

static int retrieve_object(struct walk_object **out, git_packbuilder *pb, const git_oid *id)
{
	struct walk_object *obj;
	int error;

	/* Simple Git Desktop: a cancel ends the counting, too (each object comes by here) */
	if ((error = git_server_wait__check(0, 0)) < 0)
		return error;

	error = git_packbuilder_walk_objectmap_get(&obj, &pb->walk_objects, id);

	if (error == GIT_ENOTFOUND) {
		if ((error = lookup_walk_object(&obj, pb, id)) < 0)
			return error;

		if ((error = git_packbuilder_walk_objectmap_put(&pb->walk_objects, &obj->id, obj)) < 0)
			return error;
	} else if (error != 0) {
		return error;
	}

	*out = obj;
	return 0;
}

/*
 * Simple Git Desktop: each tree is read once and dropped after it, so nothing is
 * kept in the caches (README.md, patch 66). `tree` is for release_tree only.
 */
static int read_tree(git_tree *tree, git_packbuilder *pb, const git_oid *id, bool check)
{
	git_odb_object *object;
	int error;

	memset(tree, 0, sizeof(*tree));

	error = check ? git_odb__read_once(&object, pb->odb, id) :
		git_odb__read_unchecked(&object, pb->odb, id);
	if (error < 0 && error != GIT_ENOTFOUND && error != GIT_EUSER && pb->list_any_copy)
		error = git_odb__read_any_copy(&object, pb->odb, id);
	if (error < 0)
		return error;

	if (git_odb_object_type(object) != GIT_OBJECT_TREE) {
		git_error_set(GIT_ERROR_INVALID, "the requested type does not match the type in the ODB");
		error = GIT_ENOTFOUND;
	} else if (git_tree__parse_raw(tree, git_odb_object_data(object), git_odb_object_size(object), pb->oid_type) < 0) {
		error = -1;
	}

	if (error < 0) {
		git_array_clear(tree->entries);
		git_odb_object_free(object);
		return error;
	}

	tree->odb_obj = object;
	return 0;
}

static void release_tree(git_tree *tree)
{
	git_array_clear(tree->entries);
	git_odb_object_free(tree->odb_obj);
}

/*
 * Simple Git Desktop: what a push sends, without reading every folder of what
 * the other side has (README.md, patch 92).
 *
 * Only an entry of a tree that the other side has is ever marked, and only
 * what is marked is left out. So a folder that was not read, or could not be,
 * means that more is sent than needed, and never less.
 */
struct known_folder {
	git_array_t(struct walk_object *) known; /* the trees that the other side has at this path */
	git_array_t(git_tree) trees; /* the same, as they were read */
	unsigned int is_read:1;
};

struct candidate {
	struct walk_object *obj;
	unsigned int hash; /* of its name */
	size_t end; /* what is in a tree ends before this one */
	size_t size; /* of a tree, which was read */
	unsigned int is_tree:1;
};

/* A tree whose entries are being listed (README.md, patch 99) */
struct open_tree {
	git_tree tree;
	struct known_folder *folder;
	size_t next; /* the entry to look at */
	size_t first; /* its candidate */
	size_t length; /* of the path without its name */
};

struct listing {
	git_packbuilder *pb;
	git_array_t(struct open_tree) open; /* from the root down */
	git_hashmap_str folders;
	git_pool paths;
	git_str path;
	git_array_t(struct candidate) found;
	git_array_t(struct walk_object *) known; /* all known trees that were met, read or not */
	size_t new_names; /* candidates of a name that no known tree has at that path */
};

/* For each new name so many known folders more are read: it may have been moved from there. */
#define FOLDERS_FOR_A_NEW_NAME 16

static int add_known_tree(struct listing *all, struct walk_object *obj)
{
	struct walk_object **at;

	if (obj->uninteresting && obj->is_tree)
		return 0;

	obj->uninteresting = 1;
	obj->is_tree = 1;

	at = git_array_alloc(all->known);
	GIT_ERROR_CHECK_ALLOC(at);
	*at = obj;
	return 0;
}

static int mark_entries(struct listing *all, const git_tree *tree)
{
	struct walk_object *obj;
	size_t i;
	int error;

	for (i = 0; i < tree->entries.size; i++) {
		const git_tree_entry *entry = git_array_get(tree->entries, i);
		git_object_t type = git_tree_entry_type(entry);

		/* (a submodule, or something unknown: it is never sent) */
		if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
			continue;

		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
			return error;

		if (type == GIT_OBJECT_TREE) {
			if ((error = add_known_tree(all, obj)) < 0)
				return error;
		} else {
			obj->uninteresting = 1;
		}
	}

	return 0;
}

/* `is_there` says whether it could be read; when not, more is sent. */
static int read_known_tree(git_tree *out, bool *is_there, struct listing *all, struct walk_object *obj)
{
	int error = read_tree(out, all->pb, &obj->id, true);

	*is_there = !error;

	if (error == GIT_EUSER)
		return error;

	if (error < 0)
		git_error_clear();
	else if (!obj->was_read && (error = mark_entries(all, out)) < 0)
		release_tree(out);

	obj->was_read = 1;
	return error < 0 && *is_there ? error : 0;
}

static struct known_folder *new_folder(struct listing *all, const char *path)
{
	struct known_folder *folder = git__calloc(1, sizeof(*folder));
	char *key = folder ? git_pool_strdup(&all->paths, path) : NULL;

	if (!key || git_hashmap_str_put(&all->folders, key, folder) < 0) {
		git__free(folder);
		return NULL;
	}

	return folder;
}

static int add_to_folder(struct known_folder *folder, struct walk_object *obj)
{
	struct walk_object **at;
	size_t i;

	for (i = 0; i < folder->known.size; i++) {
		if (folder->known.ptr[i] == obj)
			return 0;
	}

	at = git_array_alloc(folder->known);
	GIT_ERROR_CHECK_ALLOC(at);
	*at = obj;
	return 0;
}

static int read_folder(struct listing *all, struct known_folder *folder)
{
	size_t i;
	int error;

	if (folder->is_read)
		return 0;

	folder->is_read = 1;

	for (i = 0; i < folder->known.size; i++) {
		git_tree tree, *at;
		bool is_there;

		if ((error = read_known_tree(&tree, &is_there, all, folder->known.ptr[i])) < 0)
			return error;

		if (!is_there)
			continue;

		if ((at = git_array_alloc(folder->trees)) == NULL) {
			release_tree(&tree);
			return -1;
		}
		*at = tree;
	}

	return 0;
}

/* The folder `name` in `parent`, which was read; `path` is that of the new one. */
static int folder_in(struct known_folder **out, struct listing *all, struct known_folder *parent, const char *name)
{
	void *folder;
	struct walk_object *obj;
	size_t i;
	int error;

	if (git_hashmap_str_get(&folder, &all->folders, git_str_cstr(&all->path)) == 0) {
		*out = folder;
		return 0;
	}

	if ((*out = new_folder(all, git_str_cstr(&all->path))) == NULL)
		return -1;

	for (i = 0; i < parent->trees.size; i++) {
		const git_tree_entry *entry = git_tree_entry_byname(&parent->trees.ptr[i], name);

		if (!entry || git_tree_entry_type(entry) != GIT_OBJECT_TREE)
			continue;

		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0 ||
		    (error = add_to_folder(*out, obj)) < 0)
			return error;
	}

	return 0;
}

static bool is_new_name(const struct known_folder *folder, const char *name)
{
	size_t i;

	for (i = 0; i < folder->trees.size; i++) {
		if (git_tree_entry_byname(&folder->trees.ptr[i], name))
			return false;
	}

	return true;
}

static int add_candidate(struct listing *all, struct walk_object *obj, const char *name)
{
	struct candidate *found = git_array_alloc(all->found);

	GIT_ERROR_CHECK_ALLOC(found);
	found->obj = obj;
	found->hash = name_hash(name);
	found->end = all->found.size;
	found->size = 0;
	found->is_tree = 0;
	return 0;
}

static void close_tree(struct listing *all)
{
	struct open_tree *last = git_array_pop(all->open);

	release_tree(&last->tree);
	git_str_truncate(&all->path, last->length);
}

/* Adds the tree to those that are open, unless it is listed or known already. */
static int open_tree(struct listing *all, const git_oid *id, struct known_folder *folder, size_t length)
{
	struct walk_object *obj;
	struct open_tree *at;
	git_tree tree;
	int error;

	if ((error = retrieve_object(&obj, all->pb, id)) < 0)
		return error;

	/* (most trees of a commit are those of its parent: that is known before one is read) */
	if (obj->is_tree && (obj->seen || obj->uninteresting))
		goto skip;

	if ((error = git_tree__check_depth(all->open.size)) < 0 ||
	    (error = read_tree(&tree, all->pb, id, !all->pb->list_unchecked)) < 0)
		return error;

	/* (what was named as a blob that is there already) */
	if (obj->uninteresting) {
		release_tree(&tree);
		goto skip;
	}

	if ((at = git_array_alloc(all->open)) == NULL) {
		release_tree(&tree);
		return -1;
	}

	obj->seen = 1;
	obj->is_tree = 1;
	at->tree = tree;
	at->folder = folder;
	at->next = 0;
	at->first = all->found.size;
	at->length = length;

	if ((error = add_candidate(all, obj, NULL)) < 0)
		return error;

	all->found.ptr[at->first].size = git_odb_object_size(tree.odb_obj);
	all->found.ptr[at->first].is_tree = 1;
	return read_folder(all, folder);

skip:
	git_str_truncate(&all->path, length);
	return 0;
}

/* The next entry of the tree that was opened last. */
static int list_entry(struct listing *all, struct open_tree *at)
{
	const git_tree_entry *entry = git_array_get(at->tree.entries, at->next);
	git_object_t type = git_tree_entry_type(entry);
	struct known_folder *child = at->folder;
	struct walk_object *obj;
	size_t length = git_str_len(&all->path);
	int error;

	at->next++;

	/* (a submodule or something unknown: we don't want it) */
	if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
		return 0;

	if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
		return error;

	if (type == GIT_OBJECT_BLOB ? (obj->is_added || obj->uninteresting) :
	    (obj->is_tree && (obj->seen || obj->uninteresting)))
		return 0;

	/* (when nothing is known, as in a clone, there is no folder to compare with) */
	if (all->known.size && is_new_name(at->folder, entry->filename))
		all->new_names++;

	if (type == GIT_OBJECT_BLOB) {
		obj->is_added = 1;
		return add_candidate(all, obj, entry->filename);
	}

	if (all->known.size &&
	    ((error = git_str_putc(&all->path, '/')) < 0 ||
	     (error = git_str_puts(&all->path, entry->filename)) < 0 ||
	     (error = folder_in(&child, all, at->folder, entry->filename)) < 0))
		return error;

	/* (`at` may move with this) */
	return open_tree(all, &entry->oid, child, length);
}

/*
 * The candidates in the order of a walk that goes into each folder where it
 * stands. A list and no function that calls itself: a worker's stack is small.
 */
static int list_tree(struct listing *all, const git_oid *id, struct known_folder *folder)
{
	int error = open_tree(all, id, folder, git_str_len(&all->path));

	while (!error && all->open.size) {
		struct open_tree *at = git_array_last(all->open);

		if (at->next < at->tree.entries.size) {
			error = list_entry(all, at);
		} else {
			all->found.ptr[at->first].end = all->found.size;
			close_tree(all);
		}
	}

	while (all->open.size)
		close_tree(all);

	return error;
}

static int add_known_commit(struct listing *all, struct known_folder *root, const git_oid *id)
{
	struct walk_object *obj;
	git_commit *commit;
	int error;

	if ((error = git_commit_lookup(&commit, all->pb->repo, id)) < 0)
		return error;

	if ((error = retrieve_object(&obj, all->pb, git_commit_tree_id(commit))) == 0 &&
	    (!obj->uninteresting || !obj->is_tree) &&
	    (error = add_known_tree(all, obj)) == 0)
		error = add_to_folder(root, obj);

	git_commit_free(commit);
	return error;
}

static int add_known_parents(struct listing *all, struct known_folder *root, git_revwalk *walk, const git_oid *id)
{
	git_commit_list_node *node = git_revwalk__commit_lookup(walk, id);
	uint16_t i;
	int error;

	GIT_ERROR_CHECK_ALLOC(node);

	for (i = 0; i < node->out_degree; i++) {
		if (!node->parents[i]->uninteresting)
			continue;

		if ((error = add_known_commit(all, root, &node->parents[i]->oid)) == GIT_EUSER)
			return error;

		if (error < 0)
			git_error_clear();
	}

	return 0;
}

static int look_for_moved(struct listing *all)
{
	size_t i, left;

	if (GIT_MULTIPLY_SIZET_OVERFLOW(&left, all->new_names, FOLDERS_FOR_A_NEW_NAME))
		left = SIZE_MAX;

	/* (the list grows while it is read) */
	for (i = 0; left && i < all->known.size; i++) {
		struct walk_object *obj = all->known.ptr[i];
		git_tree tree;
		bool is_there;
		int error;

		if (obj->was_read)
			continue;

		if ((error = read_known_tree(&tree, &is_there, all, obj)) < 0)
			return error;

		if (is_there)
			release_tree(&tree);

		left--;
	}

	return 0;
}

static void free_listing(struct listing *all)
{
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
	void *value;
	size_t i;

	while (git_hashmap_str_iterate(&iter, NULL, &value, &all->folders) == 0) {
		struct known_folder *folder = value;

		for (i = 0; i < folder->trees.size; i++)
			release_tree(&folder->trees.ptr[i]);

		git_array_clear(folder->trees);
		git_array_clear(folder->known);
		git__free(folder);
	}

	git_hashmap_str_dispose(&all->folders);
	git_pool_clear(&all->paths);
	git_str_dispose(&all->path);
	git_array_clear(all->found);
	git_array_clear(all->known);
	git_array_clear(all->open);
}

/*
 * Simple Git Desktop: the trees of the newest commits that the walk was told to
 * hide. The parents of the new commits are looked at in any case; these find
 * what another branch of the other side has. With 20,000 tags there, all their
 * trees took longer than the rest of a push. See
 * third_party/libgit2-sys/README.md, patch 95.
 */
#define HIDDEN_COMMITS_TO_READ 100

static int add_hidden_commits(struct listing *all, struct known_folder *root, git_revwalk *walk)
{
	git_vector hidden = GIT_VECTOR_INIT;
	git_commit_list_node *node;
	git_commit_list *list;
	size_t i;
	int error;

	if ((error = git_vector_init(&hidden, 0, git_commit_list_time_cmp)) < 0)
		return error;

	for (list = walk->user_input; list; list = list->next) {
		if (list->item->uninteresting &&
		    (error = git_vector_insert(&hidden, list->item)) < 0)
			goto done;
	}

	if (hidden.length > HIDDEN_COMMITS_TO_READ)
		git_vector_sort(&hidden);

	git_vector_foreach(&hidden, i, node) {
		if (i == HIDDEN_COMMITS_TO_READ)
			break;

		if ((error = add_known_commit(all, root, &node->oid)) < 0)
			goto done;
	}

done:
	git_vector_dispose(&hidden);
	return error;
}

/*
 * Simple Git Desktop: README.md, patch 98. The tree of a commit that the walk has
 * read. The walk doesn't look at the first line, and not for an author.
 */
static int tree_of_commit(git_oid *tree, git_packbuilder *pb, const git_oid *id)
{
	git_odb_object *object;
	git_oid parent;
	const char *at, *end;
	int error;

	if ((error = git_odb_read(&object, pb->odb, id)) < 0)
		return error;

	at = git_odb_object_data(object);
	end = at + git_odb_object_size(object);

	if (git_odb_object_type(object) == GIT_OBJECT_COMMIT &&
	    git_object__parse_oid_header(tree, &at, end, "tree ", pb->oid_type) == 0) {
		while (git_object__parse_oid_header(&parent, &at, end, "parent ", pb->oid_type) == 0)
			/* the next line */;

		if (git__prefixncmp(at, end - at, "author ") == 0) {
			git_odb_object_free(object);
			return 0;
		}
	}

	git_odb_object_free(object);
	git_error_set(GIT_ERROR_OBJECT, "failed to parse bad commit object");
	return GIT_EINVALID;
}

GIT_HASHMAP_OID_FUNCTIONS(git_revwalk_oidmap, GIT_HASHMAP_INLINE, git_commit_list_node *);

/*
 * Simple Git Desktop: README.md, patch 98. The walk ended with `error` at a commit
 * that it could not read, and its words needn't say which. When a good copy of it
 * is found, that is in the cache from now on.
 */
static int find_damaged_commit(git_packbuilder *pb, git_revwalk *walk, int error)
{
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
	git_commit_list_node *node;
	git_odb_object *object;
	git_error *said;
	int found = 0;

	if (git_error_save(&said) < 0)
		return error;

	while (git_revwalk_oidmap_iterate(&iter, NULL, &node, &walk->commits) == 0) {
		if (node->parsed)
			continue;

		if ((found = git_odb__read_once(&object, pb->odb, &node->oid)) == GIT_ENOTFOUND)
			continue;

		if (found < 0) {
			found = git_odb__read_any_copy(&object, pb->odb, &node->oid);
			if (!found)
				git_odb_object_free(object);
			break;
		}

		git_odb_object_free(object);
	}

	if (found < 0 && found != GIT_ENOTFOUND) {
		git_error_free(said);
		return found;
	}

	git_error_restore(said);
	return error;
}

int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
{
	struct listing all = { pb };
	struct known_folder *root;
	git_array_t(struct walk_object *) commits = GIT_ARRAY_INIT;
	struct walk_object *obj, **at;
	git_odb_object *object;
	git_oid id;
	size_t i;
	int error;

	GIT_ASSERT_ARG(pb);
	GIT_ASSERT_ARG(walk);

	if ((error = git_pool_init(&all.paths, 1)) < 0)
		return error;

	if ((root = new_folder(&all, "")) == NULL) {
		error = -1;
		goto done;
	}

	/*
	 * Simple Git Desktop: all commits first, for what the other side has must
	 * be known before the first tree. (At its end the walk forgets what is hidden.)
	 */
	while ((error = git_revwalk_next(&id, walk)) == 0) {
		if ((commits.size % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
			goto done;

		/* (the walk has read the dates now) */
		if (commits.size == 0 && (error = add_hidden_commits(&all, root, walk)) < 0)
			goto done;

		if ((error = add_known_parents(&all, root, walk, &id)) < 0 ||
		    (error = retrieve_object(&obj, pb, &id)) < 0)
			goto done;

		if ((at = git_array_alloc(commits)) == NULL) {
			error = -1;
			goto done;
		}
		*at = obj;
	}

	if (error != GIT_ITEROVER) {
		if (pb->list_any_copy && error != GIT_ENOTFOUND && error != GIT_EUSER)
			error = find_damaged_commit(pb, walk, error);
		goto done;
	}

	for (i = 0; i < commits.size; i++) {
		obj = commits.ptr[i];

		if (obj->seen || obj->uninteresting)
			continue;

		obj->seen = 1;

		if ((error = add_candidate(&all, obj, NULL)) < 0 ||
		    (error = tree_of_commit(&id, pb, &obj->id)) < 0 ||
		    (error = list_tree(&all, &id, root)) < 0)
			goto done;
	}

	if ((error = look_for_moved(&all)) < 0)
		goto done;

	/* (what is in a tree that the other side has is there, too) */
	for (i = 0; !error && i < all.found.size; ) {
		struct candidate *found = &all.found.ptr[i];

		if (found->obj->uninteresting) {
			size_t end = found->end;

			/* (these are not sent, but what they list was left out of other trees) */
			for (; !error && pb->list_unchecked && i < end; i++) {
				found = &all.found.ptr[i];

				if (found->is_tree &&
				    (error = git_odb__read_once(&object, pb->odb, &found->obj->id)) == 0)
					git_odb_object_free(object);
			}

			i = end;
		} else {
			git_rawobj tree = { NULL, found->size, GIT_OBJECT_TREE };

			error = insert_with_hash(pb, &found->obj->id, found->hash,
				found->is_tree ? &tree : NULL);
			i++;
		}
	}

done:
	git_array_clear(commits);
	free_listing(&all);
	return error;
}

int git_packbuilder_set_callbacks(git_packbuilder *pb, git_packbuilder_progress progress_cb, void *payload)
{
	if (!pb)
		return -1;

	pb->progress_cb = progress_cb;
	pb->payload = payload;

	return 0;
}

void git_packbuilder_free(git_packbuilder *pb)
{
	size_t i;

	if (pb == NULL)
		return;

#ifdef GIT_THREADS

	git_mutex_free(&pb->cache_mutex);
	git_mutex_free(&pb->progress_mutex);
	git_cond_free(&pb->progress_cond);

#endif

	if (pb->odb)
		git_odb_free(pb->odb);

	git_packbuilder_pobjectmap_dispose(&pb->object_ix);

	/* Simple Git Desktop: deltas that nobody wrote, when the search for them was stopped */
	for (i = 0; pb->object_list && i < pb->nr_objects; i++)
		git__free(pb->object_list[i].delta_data);

	if (pb->object_list)
		git__free(pb->object_list);

	git_packbuilder_walk_objectmap_dispose(&pb->walk_objects);
	git_pool_clear(&pb->object_pool);

	git_hash_ctx_cleanup(&pb->ctx);
	git_zstream_free(&pb->zstream);

	git__free(pb->pack_name);

	release_packs(pb);
	git_vector_dispose(&pb->packs);
	git_vector_dispose(&pb->chain);

	git__free(pb);
}
