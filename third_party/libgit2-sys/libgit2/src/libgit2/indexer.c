/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "indexer.h"

#include "git2/indexer.h"
#include "git2/object.h"

#include "commit.h"
#include "tree.h"
#include "tag.h"
#include "pack.h"
#include "mwindow.h"
#include "posix.h"
#include "pack.h"
#include "filebuf.h"
#include "oid.h"
#include "oidarray.h"
#include "zstream.h"
#include "object.h"
#include "hashmap_oid.h"
#include "pack_outside.h"
#include "pack_resolve.h"

#define UINT31_MAX (0x7FFFFFFF)

size_t git_indexer__max_objects = UINT32_MAX;
size_t git_indexer__max_object_size = UINT31_MAX;

GIT_HASHMAP_OID_SETUP(git_indexer_oidmap, git_oid *);

struct entry {
	git_oid oid;
	uint32_t crc;
	uint32_t offset;
	uint64_t offset_long;
};

struct git_indexer {
	unsigned int parsed_header :1,
		pack_committed :1,
		have_stream :1,
		have_delta :1,
		do_verify :1,
		promisor :1; /* Simple Git Desktop: README.md, patch 57 */
	char *promisor_made; /* the file, until the pack is in its place */
	git_pack_outside *outside; /* Simple Git Desktop: README.md, patch 60 */
	git_odb_new_pack_cb new_pack; /* Simple Git Desktop: README.md, patch 164 */
	void *new_pack_payload;
	unsigned int threads; /* Simple Git Desktop: README.md, patch 26 */
	size_t keep_most; /* the same */
	int fsync_how; /* Simple Git Desktop: README.md, patch 34 */
	git_oid_t oid_type;
	struct git_pack_header hdr;
	struct git_pack_file *pack;
	unsigned int mode;
	off64_t off;
	off64_t entry_start;
	git_object_t entry_type;
	size_t entry_size; /* what its head says; README.md, patch 46 */
	size_t entry_read; /* what has come out of it so far */
	git_str entry_data;
	git_packfile_stream stream;
	size_t nr_objects;
	git_vector objects;
	git_vector deltas;
	unsigned int fanout[256];
	git_hash_ctx hash_ctx;
	unsigned char checksum[GIT_HASH_MAX_SIZE];
	char name[(GIT_HASH_MAX_SIZE * 2) + 1];
	git_indexer_progress_cb progress_cb;
	void *payload;
	char objbuf[8*1024];

	/* OIDs referenced from pack objects. Used for verification. */
	git_indexer_oidmap expected_oids;

	/* Needed to look up objects which we want to inject to fix a thin pack */
	git_odb *odb;

	/* Fields for calculating the packfile trailer (hash of everything before it) */
	char inbuf[GIT_HASH_MAX_SIZE];
	size_t inbuf_len;
	git_hash_ctx trailer;
};

struct delta_info {
	off64_t delta_off;
};

#ifndef GIT_DEPRECATE_HARD
const git_oid *git_indexer_hash(const git_indexer *idx)
{
	return (git_oid *)idx->checksum;
}
#endif

const char *git_indexer_name(const git_indexer *idx)
{
	return idx->name;
}

static int parse_header(struct git_pack_header *hdr, struct git_pack_file *pack)
{
	int error;
	git_map map;

	if ((error = p_mmap(&map, sizeof(*hdr), GIT_PROT_READ, GIT_MAP_PRIVATE, pack->mwf.fd, 0)) < 0)
		return error;

	memcpy(hdr, map.data, sizeof(*hdr));
	p_munmap(&map);

	/* Verify we recognize this pack file format. */
	if (hdr->hdr_signature != ntohl(PACK_SIGNATURE)) {
		git_error_set(GIT_ERROR_INDEXER, "wrong pack signature");
		return -1;
	}

	if (!pack_version_ok(hdr->hdr_version)) {
		git_error_set(GIT_ERROR_INDEXER, "wrong pack version");
		return -1;
	}

	return 0;
}

static int objects_cmp(const void *a, const void *b)
{
	const struct entry *entrya = a;
	const struct entry *entryb = b;

	return git_oid__cmp(&entrya->oid, &entryb->oid);
}

int git_indexer_options_init(git_indexer_options *opts, unsigned int version)
{
	GIT_INIT_STRUCTURE_FROM_TEMPLATE(
		opts, version, git_indexer_options, GIT_INDEXER_OPTIONS_INIT);
	return 0;
}

#ifndef GIT_DEPRECATE_HARD
int git_indexer_init_options(git_indexer_options *opts, unsigned int version)
{
	return git_indexer_options_init(opts, version);
}
#endif

GIT_INLINE(git_hash_algorithm_t) indexer_hash_algorithm(git_indexer *idx)
{
	switch (idx->oid_type) {
		case GIT_OID_SHA1:
			return GIT_HASH_ALGORITHM_SHA1;
		case GIT_OID_SHA256:
			return GIT_HASH_ALGORITHM_SHA256;
	}

	return GIT_HASH_ALGORITHM_NONE;
}

static int indexer_new(
	git_indexer **out,
	const char *prefix,
	git_oid_t oid_type,
	unsigned int mode,
	git_odb *odb,
	git_indexer_options *in_opts)
{
	git_indexer_options opts = GIT_INDEXER_OPTIONS_INIT;
	git_indexer *idx;
	git_str path = GIT_STR_INIT, tmp_path = GIT_STR_INIT;
	/* Simple Git Desktop: README.md, patch 164. `git gc` removes an old `tmp_*` */
	static const char suff[] = "/tmp_pack";
	git_hash_algorithm_t checksum_type;
	int error, fd = -1;

	if (in_opts)
		memcpy(&opts, in_opts, sizeof(opts));

	if (oid_type)
		GIT_ASSERT_ARG(git_oid_type_is_valid(oid_type));

	idx = git__calloc(1, sizeof(git_indexer));
	GIT_ERROR_CHECK_ALLOC(idx);
	idx->oid_type = oid_type ? oid_type : GIT_OID_DEFAULT;
	idx->odb = odb;
	idx->progress_cb = opts.progress_cb;

	idx->payload =
#ifndef GIT_DEPRECATE_HARD
		opts.progress_cb_payload ? opts.progress_cb_payload :
#endif
		opts.payload;

	idx->mode = mode ? mode : GIT_PACK_FILE_MODE;
	git_str_init(&idx->entry_data, 0);

	checksum_type = indexer_hash_algorithm(idx);

	if ((error = git_hash_ctx_init(&idx->hash_ctx, checksum_type)) < 0 ||
	    (error = git_hash_ctx_init(&idx->trailer, checksum_type)) < 0)
		goto cleanup;

	idx->do_verify = opts.verify;

	idx->fsync_how = p_fsync_wanted(P_FSYNC_PACK,
		git_repository__fsync_gitdir ? P_FSYNC_HOW_LIBGIT2 : 0);

	error = git_str_joinpath(&path, prefix, suff);
	if (error < 0)
		goto cleanup;

	fd = git_futils_mktmp(&tmp_path, git_str_cstr(&path), idx->mode);
	git_str_dispose(&path);
	if (fd < 0)
		goto cleanup;

	error = git_packfile_alloc(&idx->pack, git_str_cstr(&tmp_path), oid_type);
	git_str_dispose(&tmp_path);

	if (error < 0)
		goto cleanup;

	idx->pack->mwf.fd = fd;
	if ((error = git_mwindow_file_register(&idx->pack->mwf)) < 0)
		goto cleanup;

	*out = idx;
	return 0;

cleanup:
	if (fd != -1)
		p_close(fd);

	if (git_str_len(&tmp_path) > 0)
		p_unlink(git_str_cstr(&tmp_path));

	if (idx->pack != NULL)
		p_unlink(idx->pack->pack_name);

	git_str_dispose(&path);
	git_str_dispose(&tmp_path);
	git__free(idx);
	return -1;
}

int git_indexer_new(
	git_indexer **out,
	const char *prefix,
	git_indexer_options *opts)
{
	return indexer_new(
		out,
		prefix,
		opts ? opts->oid_type : 0,
		opts ? opts->mode : 0,
		opts ? opts->odb : NULL,
		opts);
}

void git_indexer__set_fsync(git_indexer *idx, int do_fsync)
{
	idx->fsync_how = p_fsync_wanted(P_FSYNC_PACK, do_fsync ? P_FSYNC_HOW_LIBGIT2 : 0);
}

/* Try to store the delta so we can try to resolve it later */
static int store_delta(git_indexer *idx)
{
	struct delta_info *delta;

	delta = git__calloc(1, sizeof(struct delta_info));
	GIT_ERROR_CHECK_ALLOC(delta);
	delta->delta_off = idx->entry_start;

	if (git_vector_insert(&idx->deltas, delta) < 0)
		return -1;

	return 0;
}

static int hash_header(git_hash_ctx *ctx, off64_t len, git_object_t type)
{
	char buffer[64];
	size_t hdrlen;
	int error;

	if ((error = git_odb__format_object_header(&hdrlen,
		buffer, sizeof(buffer), (size_t)len, type)) < 0)
		return error;

	return git_hash_update(ctx, buffer, hdrlen);
}

/* Simple Git Desktop: README.md, patch 46. An object is as long as its head says. */
static int count_entry_data(git_indexer *idx, size_t read, bool done)
{
	idx->entry_read += read;

	if (idx->entry_read > idx->entry_size ||
	    (done && idx->entry_read != idx->entry_size)) {
		git_error_set(GIT_ERROR_INDEXER,
			"the pack is damaged: the object at offset %" PRId64
			" is not as long as it says", (int64_t)idx->entry_start);
		return -1;
	}

	return 0;
}

static int hash_object_stream(git_indexer*idx, git_packfile_stream *stream)
{
	ssize_t read;

	GIT_ASSERT_ARG(idx);
	GIT_ASSERT_ARG(stream);

	do {
		if ((read = git_packfile_stream_read(stream, idx->objbuf, sizeof(idx->objbuf))) < 0)
			break;

		if (count_entry_data(idx, read, read == 0) < 0)
			return -1;

		if ((idx->do_verify || (idx->outside && idx->entry_type != GIT_OBJECT_BLOB)) &&
		    git_str_put(&idx->entry_data, idx->objbuf, read) < 0)
			return -1;

		git_hash_update(&idx->hash_ctx, idx->objbuf, read);
	} while (read > 0);

	if (read < 0)
		return (int)read;

	return 0;
}

/* In order to create the packfile stream, we need to skip over the delta base description */
static int advance_delta_offset(git_indexer *idx, git_object_t type)
{
	git_mwindow *w = NULL;

	GIT_ASSERT_ARG(type == GIT_PACKFILE_REF_DELTA || type == GIT_PACKFILE_OFS_DELTA);

	if (type == GIT_PACKFILE_REF_DELTA) {
		idx->off += git_oid_size(idx->oid_type);
	} else {
		off64_t base_off;
		int error = get_delta_base(&base_off, idx->pack, &w, &idx->off, type, idx->entry_start);
		git_mwindow_close(&w);
		if (error < 0)
			return error;
	}

	return 0;
}

/* Read from the stream and discard any output */
static int read_object_stream(git_indexer *idx, git_packfile_stream *stream)
{
	ssize_t read;

	GIT_ASSERT_ARG(stream);

	do {
		read = git_packfile_stream_read(stream, idx->objbuf, sizeof(idx->objbuf));

		if (read >= 0 && count_entry_data(idx, read, read == 0) < 0)
			return -1;
	} while (read > 0);

	if (read < 0)
		return (int)read;

	return 0;
}

static int crc_object(uint32_t *crc_out, git_mwindow_file *mwf, off64_t start, off64_t size)
{
	void *ptr;
	uint32_t crc;
	unsigned int left, len;
	git_mwindow *w = NULL;

	crc = crc32(0L, Z_NULL, 0);
	while (size) {
		ptr = git_mwindow_open(mwf, &w, start, (size_t)size, &left);
		if (ptr == NULL)
			return -1;

		/* (README.md, patch 45: the size in its full width) */
		len = (off64_t)left < size ? left : (unsigned int)size;
		crc = crc32(crc, ptr, len);
		size -= len;
		start += len;
		git_mwindow_close(&w);
	}

	*crc_out = htonl(crc);
	return 0;
}

static int add_expected_oid(git_indexer *idx, const git_oid *oid)
{
	/*
	 * If we know about that object because it is stored in our ODB or
	 * because we have already processed it as part of our pack file, we do
	 * not have to expect it.
	 */
	if ((!idx->odb || !git_odb_exists(idx->odb, oid)) &&
	    !git_pack_oidmap_contains(&idx->pack->idx_cache, oid) &&
	    !git_indexer_oidmap_contains(&idx->expected_oids, oid)) {
		    git_oid *dup = git__malloc(sizeof(*oid));
		    GIT_ERROR_CHECK_ALLOC(dup);
		    git_oid_cpy(dup, oid);
		    return git_indexer_oidmap_put(&idx->expected_oids, dup, dup);
	}

	return 0;
}

static int check_object_connectivity(git_indexer *idx, const git_rawobj *obj)
{
	git_object *object;
	git_oid *expected;
	int error = 0;

	if (obj->type != GIT_OBJECT_BLOB &&
	    obj->type != GIT_OBJECT_TREE &&
	    obj->type != GIT_OBJECT_COMMIT &&
	    obj->type != GIT_OBJECT_TAG)
		return 0;

	if (git_object__from_raw(&object, obj->data, obj->len, obj->type, idx->oid_type) < 0) {
		/*
		 * parse_raw returns EINVALID on invalid data; downgrade
		 * that to a normal -1 error code.
		 */
		error = -1;
		goto out;
	}

	if (git_indexer_oidmap_get(&expected, &idx->expected_oids, &object->cached.oid) == 0) {
		git_indexer_oidmap_remove(&idx->expected_oids, &object->cached.oid);
		git__free(expected);
	}

	/*
	 * Check whether this is a known object. If so, we can just continue as
	 * we assume that the ODB has a complete graph.
	 */
	if (idx->odb && git_odb_exists(idx->odb, &object->cached.oid))
		goto out;

	switch (obj->type) {
		case GIT_OBJECT_TREE:
		{
			git_tree *tree = (git_tree *) object;
			git_tree_entry *entry;
			size_t i;

			git_array_foreach(tree->entries, i, entry)
				if (add_expected_oid(idx, &entry->oid) < 0)
					goto out;

			break;
		}
		case GIT_OBJECT_COMMIT:
		{
			git_commit *commit = (git_commit *) object;
			git_oid *parent_oid;
			size_t i;

			git_array_foreach(commit->parent_ids, i, parent_oid)
				if (add_expected_oid(idx, parent_oid) < 0)
					goto out;

			if (add_expected_oid(idx, &commit->tree_id) < 0)
				goto out;

			break;
		}
		case GIT_OBJECT_TAG:
		{
			git_tag *tag = (git_tag *) object;

			if (add_expected_oid(idx, &tag->target) < 0)
				goto out;

			break;
		}
		case GIT_OBJECT_BLOB:
		default:
			break;
	}

out:
	git_object_free(object);

	return error;
}

/*
 * Simple Git Desktop: the caller has written the pack itself, in this process,
 * so its checksum is made without the search for a collision attack; that of
 * every other pack, and the names of all objects, are made with it. To be said
 * before the first byte comes (README.md, patch 153).
 */
int git_indexer__set_own_pack(git_indexer *idx)
{
	git_hash_ctx own;

	if (idx->pack->mwf.size > 0) {
		git_error_set(GIT_ERROR_INDEXER, "the pack has begun already");
		return -1;
	}

	if (git_hash_ctx_init(&own, git_oid__checksum_algorithm(idx->oid_type)) < 0)
		return -1;

	git_hash_ctx_cleanup(&idx->trailer);
	idx->trailer = own;
	return 0;
}

void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside)
{
	idx->outside = outside;

	if (outside)
		git_pack_outside__begin(outside);
}

/* An object that the pack has now; `pentry` is in the list of what it has. */
static int note_object(
	git_indexer *idx,
	struct git_pack_entry *pentry,
	git_object_t type,
	const char *data,
	size_t len)
{
	pentry->type = (unsigned char)type;

	if (!idx->outside)
		return 0;

	return git_pack_outside__object(idx->outside,
		&idx->pack->idx_cache, &pentry->id, type, data, len);
}

/* Simple Git Desktop: README.md, patch 45 */
static int refuse_twice(const git_oid *id)
{
	git_error_set(GIT_ERROR_INDEXER,
		"the pack has the object %s twice; such a pack is refused", git_oid_tostr_s(id));
	return -1;
}

static int store_object(git_indexer *idx)
{
	int i, error;
	git_oid oid;
	struct entry *entry;
	off64_t entry_size;
	struct git_pack_entry *pentry;
	off64_t entry_start = idx->entry_start;

	entry = git__calloc(1, sizeof(*entry));
	GIT_ERROR_CHECK_ALLOC(entry);

	pentry = git__calloc(1, sizeof(struct git_pack_entry));
	GIT_ERROR_CHECK_ALLOC(pentry);

	memset(&oid, 0, sizeof(git_oid));

	if (git_hash_final(oid.id, &idx->hash_ctx)) {
		git__free(pentry);
		goto on_error;
	}

	oid.type = idx->oid_type;

	entry_size = idx->off - entry_start;
	if (entry_start > UINT31_MAX) {
		entry->offset = UINT32_MAX;
		entry->offset_long = entry_start;
	} else {
		entry->offset = (uint32_t)entry_start;
	}

	if (idx->do_verify) {
		git_rawobj rawobj = {
		    idx->entry_data.ptr,
		    idx->entry_data.size,
		    idx->entry_type
		};

		if ((error = check_object_connectivity(idx, &rawobj)) < 0) {
			git__free(pentry);
			goto on_error;
		}
	}

	git_oid_cpy(&pentry->id, &oid);
	pentry->offset = entry_start;

	if (git_pack_oidmap_contains(&idx->pack->idx_cache, &pentry->id)) {
		error = refuse_twice(&pentry->id);
		git__free(pentry);
		goto on_error;
	}

	if ((error = git_pack_oidmap_put(&idx->pack->idx_cache, &pentry->id, pentry)) < 0) {
		git__free(pentry);
		git_error_set_oom();
		goto on_error;
	}

	if (note_object(idx, pentry, idx->entry_type,
			idx->entry_data.ptr, idx->entry_data.size) < 0)
		goto on_error;

	git_oid_cpy(&entry->oid, &oid);

	if (crc_object(&entry->crc, &idx->pack->mwf, entry_start, entry_size) < 0)
		goto on_error;

	/* Add the object to the list */
	if (git_vector_insert(&idx->objects, entry) < 0)
		goto on_error;

	for (i = oid.id[0]; i < 256; ++i) {
		idx->fanout[i]++;
	}

	return 0;

on_error:
	git__free(entry);

	return -1;
}

GIT_INLINE(bool) has_entry(git_indexer *idx, const git_oid *id)
{
	return git_pack_oidmap_contains(&idx->pack->idx_cache, id);
}

/*
 * Simple Git Desktop: README.md, patch 45. Both entries are in the lists
 * afterwards, or neither is: after an error they belong to the caller.
 */
static int save_entry(git_indexer *idx, struct entry *entry, struct git_pack_entry *pentry, off64_t entry_start)
{
	int i;

	if (entry_start > UINT31_MAX) {
		entry->offset = UINT32_MAX;
		entry->offset_long = entry_start;
	} else {
		entry->offset = (uint32_t)entry_start;
	}

	pentry->offset = entry_start;

	if (git_pack_oidmap_contains(&idx->pack->idx_cache, &pentry->id) ||
	    git_pack_oidmap_put(&idx->pack->idx_cache, &pentry->id, pentry) < 0) {
		git_error_set(GIT_ERROR_INDEXER, "cannot insert object into pack");
		return -1;
	}

	/* Add the object to the list */
	if (git_vector_insert(&idx->objects, entry) < 0) {
		git_pack_oidmap_remove(&idx->pack->idx_cache, &pentry->id);
		return -1;
	}

	for (i = entry->oid.id[0]; i < 256; ++i) {
		idx->fanout[i]++;
	}

	return 0;
}

/* (the data of the object stays the caller's, whatever happens) */
static int hash_and_save(git_indexer *idx, git_rawobj *obj, off64_t entry_start)
{
	git_object_id_options id_opts = GIT_OBJECT_ID_OPTIONS_INIT;
	git_oid oid;
	size_t entry_size;
	struct entry *entry;
	struct git_pack_entry *pentry = NULL;

	entry = git__calloc(1, sizeof(*entry));
	GIT_ERROR_CHECK_ALLOC(entry);

	id_opts.object_type = obj->type;
	id_opts.oid_type = idx->oid_type;

	if (git_object_id_from_buffer(&oid, obj->data, obj->len, &id_opts) < 0) {
		git_error_set(GIT_ERROR_INDEXER, "failed to hash object");
		goto on_error;
	}

	/* Simple Git Desktop: README.md, patch 45 */
	if (has_entry(idx, &oid)) {
		refuse_twice(&oid);
		goto on_error;
	}

	pentry = git__calloc(1, sizeof(struct git_pack_entry));
	GIT_ERROR_CHECK_ALLOC(pentry);

	git_oid_cpy(&pentry->id, &oid);
	git_oid_cpy(&entry->oid, &oid);
	entry->crc = crc32(0L, Z_NULL, 0);

	entry_size = (size_t)(idx->off - entry_start);
	if (crc_object(&entry->crc, &idx->pack->mwf, entry_start, entry_size) < 0)
		goto on_error;

	if (save_entry(idx, entry, pentry, entry_start) < 0)
		goto on_error;

	/* (the entries are in the lists now, also when this fails) */
	return note_object(idx, pentry, obj->type, obj->data, obj->len);

on_error:
	git__free(pentry);
	git__free(entry);
	return -1;
}

static int do_progress_callback(git_indexer *idx, git_indexer_progress *stats)
{
	if (idx->progress_cb)
		return git_error_set_after_callback_function(
			idx->progress_cb(stats, idx->payload),
			"indexer progress");
	return 0;
}

/* Hash everything but the checksum trailer */
static void hash_partially(git_indexer *idx, const uint8_t *data, size_t size)
{
	size_t to_expell, to_keep;
	size_t oid_size = git_oid_size(idx->oid_type);

	if (size == 0)
		return;

	/*
	 * Easy case, dump the buffer and the data minus the trailing
	 * checksum (SHA1 or SHA256).
	 */
	if (size >= oid_size) {
		git_hash_update(&idx->trailer, idx->inbuf, idx->inbuf_len);
		git_hash_update(&idx->trailer, data, size - oid_size);

		data += size - oid_size;
		memcpy(idx->inbuf, data, oid_size);
		idx->inbuf_len = oid_size;
		return;
	}

	/* We can just append */
	if (idx->inbuf_len + size <= oid_size) {
		memcpy(idx->inbuf + idx->inbuf_len, data, size);
		idx->inbuf_len += size;
		return;
	}

	/* We need to partially drain the buffer and then append */
	to_keep   = oid_size - size;
	to_expell = idx->inbuf_len - to_keep;

	git_hash_update(&idx->trailer, idx->inbuf, to_expell);

	memmove(idx->inbuf, idx->inbuf + to_expell, to_keep);
	memcpy(idx->inbuf + to_keep, data, size);
	idx->inbuf_len += size - to_expell;
}

#if defined(NO_MMAP) || !defined(GIT_WIN32)

static int write_at(git_indexer *idx, const void *data, off64_t offset, size_t size)
{
	size_t remaining_size = size;
	const char *ptr = (const char *)data;

	/* Handle data size larger that ssize_t */
	while (remaining_size > 0) {
		ssize_t nb;
		HANDLE_EINTR(nb, p_pwrite(idx->pack->mwf.fd, (void *)ptr,
					  remaining_size, offset));
		if (nb <= 0)
			return -1;

		ptr += nb;
		offset += nb;
		remaining_size -= nb;
	}

	return 0;
}

static int append_to_pack(git_indexer *idx, const void *data, size_t size)
{
	if (write_at(idx, data, idx->pack->mwf.size, size) < 0) {
		git_error_set(GIT_ERROR_OS, "cannot extend packfile '%s'", idx->pack->pack_name);
		return -1;
	}

	return 0;
}

#else

/*
 * Windows may keep different views to a networked file for the mmap- and
 * open-accessed versions of a file, so any writes done through
 * `write(2)`/`pwrite(2)` may not be reflected on the data that `mmap(2)` is
 * able to read.
 */

static int write_at(git_indexer *idx, const void *data, off64_t offset, size_t size)
{
	git_file fd = idx->pack->mwf.fd;
	size_t mmap_alignment;
	size_t page_offset;
	off64_t page_start;
	unsigned char *map_data;
	git_map map;
	int error;

	GIT_ASSERT_ARG(data);
	GIT_ASSERT_ARG(size);

	if ((error = git__mmap_alignment(&mmap_alignment)) < 0)
		return error;

	/* the offset needs to be at the mmap boundary for the platform */
	page_offset = offset % mmap_alignment;
	page_start = offset - page_offset;

	if ((error = p_mmap(&map, page_offset + size, GIT_PROT_WRITE, GIT_MAP_SHARED, fd, page_start)) < 0)
		return error;

	map_data = (unsigned char *)map.data;
	memcpy(map_data + page_offset, data, size);
	p_munmap(&map);

	return 0;
}

static int append_to_pack(git_indexer *idx, const void *data, size_t size)
{
	off64_t new_size;
	size_t mmap_alignment;
	size_t page_offset;
	off64_t page_start;
	off64_t current_size = idx->pack->mwf.size;
	int error;

	if (!size)
		return 0;

	if ((error = git__mmap_alignment(&mmap_alignment)) < 0)
		return error;

	/* Write a single byte to force the file system to allocate space now or
	 * report an error, since we can't report errors when writing using mmap.
	 * Round the size up to the nearest page so that we only need to perform file
	 * I/O when we add a page, instead of whenever we write even a single byte. */
	new_size = current_size + size;
	page_offset = new_size % mmap_alignment;
	page_start = new_size - page_offset;

	if (p_pwrite(idx->pack->mwf.fd, data, 1, page_start + mmap_alignment - 1) < 0) {
		git_error_set(GIT_ERROR_OS, "cannot extend packfile '%s'", idx->pack->pack_name);
		return -1;
	}

	return write_at(idx, data, idx->pack->mwf.size, size);
}

#endif

static int read_stream_object(git_indexer *idx, git_indexer_progress *stats)
{
	git_packfile_stream *stream = &idx->stream;
	off64_t entry_start = idx->off;
	size_t oid_size, entry_size;
	git_object_t type;
	git_mwindow *w = NULL;
	int error;

	oid_size = git_oid_size(idx->oid_type);

	if (idx->pack->mwf.size <= idx->off + (long long)oid_size)
		return GIT_EBUFS;

	if (!idx->have_stream) {
		error = git_packfile_unpack_header(&entry_size, &type, idx->pack, &w, &idx->off);
		if (error == GIT_EBUFS) {
			idx->off = entry_start;
			return error;
		}
		if (error < 0)
			return error;

		git_mwindow_close(&w);

		if (entry_size > git_indexer__max_object_size) {
			git_error_set(GIT_ERROR_INDEXER, "object too large");
			return -1;
		}

		/* Simple Git Desktop: README.md, patch 46 */
		if (type == GIT_PACKFILE_REF_DELTA || type == GIT_PACKFILE_OFS_DELTA) {
			/* (the shortest one) */
			if (entry_size < 4) {
				git_error_set(GIT_ERROR_INDEXER,
					"the pack is damaged: the delta at offset %" PRId64
					" is too short", (int64_t)entry_start);
				return -1;
			}
		} else if (!git_object_type_is_valid(type)) {
			git_error_set(GIT_ERROR_INDEXER,
				"the pack is damaged: the object at offset %" PRId64
				" has the type %d, which does not exist", (int64_t)entry_start, (int)type);
			return -1;
		}

		idx->entry_start = entry_start;
		idx->entry_size = entry_size;
		idx->entry_read = 0;
		git_hash_init(&idx->hash_ctx);
		git_str_clear(&idx->entry_data);

		if (type == GIT_PACKFILE_REF_DELTA || type == GIT_PACKFILE_OFS_DELTA) {
			error = advance_delta_offset(idx, type);
			if (error == GIT_EBUFS) {
				idx->off = entry_start;
				return error;
			}
			if (error < 0)
				return error;

			idx->have_delta = 1;
		} else {
			idx->have_delta = 0;

			error = hash_header(&idx->hash_ctx, entry_size, type);
			if (error < 0)
				return error;
		}

		idx->have_stream = 1;
		idx->entry_type = type;

		error = git_packfile_stream_open(stream, idx->pack, idx->off);
		if (error < 0)
			return error;
	}

	if (idx->have_delta) {
		error = read_object_stream(idx, stream);
	} else {
		error = hash_object_stream(idx, stream);
	}

	idx->off = stream->curpos;
	if (error == GIT_EBUFS)
		return error;

	/* We want to free the stream reasorces no matter what here */
	idx->have_stream = 0;
	git_packfile_stream_dispose(stream);

	if (error < 0)
		return error;

	if (idx->have_delta) {
		error = store_delta(idx);
	} else {
		error = store_object(idx);
	}

	if (error < 0)
		return error;

	if (!idx->have_delta) {
		stats->indexed_objects++;
	}
	stats->received_objects++;

	if ((error = do_progress_callback(idx, stats)) != 0)
		return error;

	return 0;
}

int git_indexer_append(git_indexer *idx, const void *data, size_t size, git_indexer_progress *stats)
{
	int error = -1;
	struct git_pack_header *hdr = &idx->hdr;
	git_mwindow_file *mwf = &idx->pack->mwf;

	GIT_ASSERT_ARG(idx);
	GIT_ASSERT_ARG(data);
	GIT_ASSERT_ARG(stats);

	if ((error = append_to_pack(idx, data, size)) < 0)
		return error;

	hash_partially(idx, data, (int)size);

	/* Make sure we set the new size of the pack */
	idx->pack->mwf.size += size;

	if (!idx->parsed_header) {
		unsigned int total_objects;

		if ((unsigned)idx->pack->mwf.size < sizeof(struct git_pack_header))
			return 0;

		if ((error = parse_header(&idx->hdr, idx->pack)) < 0)
			return error;

		idx->parsed_header = 1;
		idx->nr_objects = ntohl(hdr->hdr_entries);
		idx->off = sizeof(struct git_pack_header);

		if (idx->nr_objects <= git_indexer__max_objects) {
			total_objects = (unsigned int)idx->nr_objects;
		} else {
			git_error_set(GIT_ERROR_INDEXER, "too many objects");
			return -1;
		}

		idx->pack->has_cache = 1;
		if (git_vector_init(&idx->objects, total_objects, objects_cmp) < 0)
			return -1;

		if (git_vector_init(&idx->deltas, total_objects / 2, NULL) < 0)
			return -1;

		stats->total_objects = total_objects;
		stats->indexed_objects = 0;
		stats->received_objects = 0;
		stats->local_objects = 0;
		stats->total_deltas = 0;
		stats->indexed_deltas = 0;

		if ((error = do_progress_callback(idx, stats)) != 0)
			return error;
	}

	/* Now that we have data in the pack, let's try to parse it */

	/* As the file grows any windows we try to use will be out of date */
	if ((error = git_mwindow_free_all(mwf)) < 0)
		goto on_error;

	while (stats->indexed_objects < idx->nr_objects) {
		if ((error = read_stream_object(idx, stats)) != 0) {
			if (error == GIT_EBUFS)
				break;
			else
				goto on_error;
		}
	}

	return 0;

on_error:
	git_mwindow_free_all(mwf);
	return error;
}

static int index_path(git_str *path, git_indexer *idx, const char *suffix)
{
	const char prefix[] = "pack-";
	size_t slash = (size_t)path->size;

	/* search backwards for '/' */
	while (slash > 0 && path->ptr[slash - 1] != '/')
		slash--;

	if (git_str_grow(path, slash + 1 + strlen(prefix) +
		git_oid_hexsize(idx->oid_type) + strlen(suffix) + 1) < 0)
		return -1;

	git_str_truncate(path, slash);
	git_str_puts(path, prefix);
	git_str_puts(path, idx->name);
	git_str_puts(path, suffix);

	return git_str_oom(path) ? -1 : 0;
}

void git_indexer__set_promisor(git_indexer *idx, int promisor)
{
	idx->promisor = !!promisor;
}

void git_indexer__set_new_pack(
	git_indexer *idx,
	git_odb_new_pack_cb callback,
	void *payload)
{
	idx->new_pack = callback;
	idx->new_pack_payload = payload;
}

/* Simple Git Desktop: README.md, patch 164 */
static int tell_new_pack(git_indexer *idx)
{
	git_str path = GIT_STR_INIT;
	int error = -1;

	if (git_str_sets(&path, idx->pack->pack_name) == 0 &&
	    index_path(&path, idx, "") == 0)
		error = idx->new_pack(path.ptr, idx->new_pack_payload);

	git_str_dispose(&path);
	return error;
}

/*
 * The empty file that says that the pack is from a promisor remote. One that
 * is there already belongs to the same pack, and stays whatever happens.
 */
static int write_promisor(git_indexer *idx)
{
	git_str path = GIT_STR_INIT;
	int fd, error = -1;

	if (git_str_sets(&path, idx->pack->pack_name) < 0 ||
	    index_path(&path, idx, ".promisor") < 0)
		goto done;

	fd = p_open(path.ptr, O_WRONLY | O_CREAT | O_EXCL, idx->mode);

	if (fd >= 0) {
		idx->promisor_made = git_str_detach(&path);
		error = p_close(fd);
	} else if (errno == EEXIST) {
		error = 0;
	}

	if (error < 0)
		git_error_set(GIT_ERROR_OS, "failed to write the promisor file of the pack");

done:
	git_str_dispose(&path);
	return error;
}

/**
 * Rewind the packfile by the trailer, as we might need to fix the
 * packfile by injecting objects at the tail and must overwrite it.
 */
static int seek_back_trailer(git_indexer *idx)
{
	idx->pack->mwf.size -= git_oid_size(idx->oid_type);
	return git_mwindow_free_all(&idx->pack->mwf);
}

static int inject_object(git_indexer *idx, git_oid *id)
{
	git_odb_object *obj = NULL;
	struct entry *entry = NULL;
	struct git_pack_entry *pentry = NULL;
	unsigned char empty_checksum[GIT_HASH_MAX_SIZE] = {0};
	unsigned char hdr[64];
	git_str buf = GIT_STR_INIT;
	off64_t entry_start;
	const void *data;
	size_t len, hdr_len;
	size_t checksum_size;
	int error;

	checksum_size = git_hash_size(indexer_hash_algorithm(idx));

	if ((error = seek_back_trailer(idx)) < 0)
		goto cleanup;

	entry_start = idx->pack->mwf.size;

	if ((error = git_odb_read(&obj, idx->odb, id)) < 0) {
		git_error_set(GIT_ERROR_INDEXER, "missing delta bases");
		goto cleanup;
	}

	data = git_odb_object_data(obj);
	len = git_odb_object_size(obj);

	entry = git__calloc(1, sizeof(*entry));
	GIT_ERROR_CHECK_ALLOC(entry);

	entry->crc = crc32(0L, Z_NULL, 0);

	/* Write out the object header */
	if ((error = git_packfile__object_header(&hdr_len, hdr, len, git_odb_object_type(obj))) < 0 ||
	    (error = append_to_pack(idx, hdr, hdr_len)) < 0)
		goto cleanup;

	idx->pack->mwf.size += hdr_len;
	entry->crc = crc32(entry->crc, hdr, (uInt)hdr_len);

	if ((error = git_zstream_deflatebuf(&buf, data, len)) < 0)
		goto cleanup;

	/* And then the compressed object */
	if ((error = append_to_pack(idx, buf.ptr, buf.size)) < 0)
		goto cleanup;

	idx->pack->mwf.size += buf.size;
	entry->crc = htonl(crc32(entry->crc, (unsigned char *)buf.ptr, (uInt)buf.size));
	git_str_dispose(&buf);

	/* Write a fake trailer so the pack functions play ball */

	if ((error = append_to_pack(idx, empty_checksum, checksum_size)) < 0)
		goto cleanup;

	idx->pack->mwf.size += git_oid_size(idx->oid_type);

	pentry = git__calloc(1, sizeof(struct git_pack_entry));
	GIT_ERROR_CHECK_ALLOC(pentry);

	git_oid_cpy(&pentry->id, id);
	git_oid_cpy(&entry->oid, id);
	idx->off = entry_start + hdr_len + len;

	if ((error = save_entry(idx, entry, pentry, entry_start)) == 0) {
		error = note_object(idx, pentry, git_odb_object_type(obj), data, len);
		/* (they are in the lists now) */
		if (error < 0)
			entry = NULL, pentry = NULL;
	}

cleanup:
	if (error) {
		git__free(entry);
		git__free(pentry);
	}

	git_odb_object_free(obj);
	return error;
}

static int fix_thin_pack(git_indexer *idx, git_indexer_progress *stats)
{
	int error, found_ref_delta = 0;
	unsigned int i;
	struct delta_info *delta;
	size_t size;
	git_object_t type;
	git_mwindow *w = NULL;
	off64_t curpos = 0;
	unsigned char *base_info;
	unsigned int left = 0;
	git_oid base;

	GIT_ASSERT(git_vector_length(&idx->deltas) > 0);

	if (idx->odb == NULL) {
		git_error_set(GIT_ERROR_INDEXER, "cannot fix a thin pack without an ODB");
		return -1;
	}

	/* Loop until we find the first REF delta */
	git_vector_foreach(&idx->deltas, i, delta) {
		if (!delta)
			continue;

		curpos = delta->delta_off;
		error = git_packfile_unpack_header(&size, &type, idx->pack, &w, &curpos);
		if (error < 0)
			return error;

		if (type == GIT_PACKFILE_REF_DELTA) {
			found_ref_delta = 1;
			break;
		}
	}

	if (!found_ref_delta) {
		git_error_set(GIT_ERROR_INDEXER, "no REF_DELTA found, cannot inject object");
		return -1;
	}

	/* curpos now points to the base information, which is an OID */
	base_info = git_mwindow_open(&idx->pack->mwf, &w, curpos, git_oid_size(idx->oid_type), &left);
	if (base_info == NULL) {
		git_error_set(GIT_ERROR_INDEXER, "failed to map delta information");
		return -1;
	}

	git_oid_from_raw(&base, base_info, idx->oid_type);
	git_mwindow_close(&w);

	/* Simple Git Desktop: README.md, patch 45 */
	if (has_entry(idx, &base)) {
		git_error_set(GIT_ERROR_INDEXER, "a delta cannot be resolved");
		return -1;
	}

	if (inject_object(idx, &base) < 0)
		return -1;

	stats->local_objects++;

	return 0;
}

/* Simple Git Desktop: README.md, patch 26, from here to resolve_deltas */

void git_indexer__set_threads(git_indexer *idx, unsigned int threads, size_t keep_most)
{
	idx->threads = threads;
	idx->keep_most = keep_most;
}

struct resolving {
	git_indexer *idx;
	git_indexer_progress *stats;
	git_indexer_progress shown;
	git_pack_resolve *resolve;
	off64_t *starts, *deltas;
	git_pack_resolve_root *roots;
	size_t roots_size, objects; /* those that were roots */
	bool declined;
	/* patch 45: the object that the error names */
	bool has_twice;
	git_oid twice;
};

static off64_t entry_offset(const struct entry *entry)
{
	return entry->offset == UINT32_MAX ? (off64_t)entry->offset_long : (off64_t)entry->offset;
}

static int see_resolved(git_pack_resolved *object, void *payload)
{
	struct resolving *resolving = payload;
	git_pack_outside_names *names = object->seen;

	if (!resolving->idx->outside)
		return 0;

	if (!names) {
		names = object->seen = git__calloc(1, sizeof(*names));
		GIT_ERROR_CHECK_ALLOC(names);
	}

	return git_pack_outside__read(names, resolving->idx->oid_type,
		object->type, object->data, object->len, object->base, object->base_len);
}

static void forget_seen(void *seen)
{
	git_pack_outside_names *names = seen;

	git_array_dispose(names->names);
	git__free(names);
}

static int save_resolved(const git_pack_resolved *object, void *payload)
{
	struct resolving *resolving = payload;
	git_indexer *idx = resolving->idx;
	struct entry *entry;
	struct git_pack_entry *pentry;
	struct delta_info *delta;

	/*
	 * Simple Git Desktop: README.md, patch 45. An error, not something for
	 * the other way. (Its words stay in their thread; resolve_once finds them.)
	 */
	if (has_entry(idx, &object->id)) {
		git_oid_cpy(&resolving->twice, &object->id);
		resolving->has_twice = true;
		return -1;
	}

	entry = git__calloc(1, sizeof(*entry));
	pentry = git__calloc(1, sizeof(*pentry));
	if (!entry || !pentry) {
		git__free(entry);
		git__free(pentry);
		return -1;
	}

	git_oid_cpy(&pentry->id, &object->id);
	git_oid_cpy(&entry->oid, &object->id);
	pentry->type = (unsigned char)object->type;
	entry->crc = object->crc;

	if (save_entry(idx, entry, pentry, object->at) < 0) {
		git__free(entry);
		git__free(pentry);
		return -1;
	}

	if (idx->outside && git_pack_outside__note(idx->outside, &idx->pack->idx_cache,
			&pentry->id, object->type, object->seen) < 0)
		return -1;

	resolving->stats->indexed_objects++;
	resolving->stats->indexed_deltas++;

	delta = git_vector_get(&idx->deltas, object->delta);
	git_vector_set(NULL, &idx->deltas, object->delta, NULL);
	git__free(delta);
	return 0;
}

static void copy_progress(void *payload)
{
	struct resolving *resolving = payload;
	memcpy(&resolving->shown, resolving->stats, sizeof(resolving->shown));
}

static int show_progress(void *payload)
{
	struct resolving *resolving = payload;
	return do_progress_callback(resolving->idx, &resolving->shown);
}

static off64_t end_of_objects(git_indexer *idx)
{
	return idx->pack->mwf.size - (off64_t)git_oid_size(idx->oid_type);
}

/* 1: the other way has to do it */
static int start_resolving(struct resolving *resolving)
{
	git_indexer *idx = resolving->idx;
	git_pack_resolve_options options = { 0 };
	size_t objects = idx->objects.length, deltas = idx->deltas.length;
	size_t i = 0, j = 0, n = 0;
	struct delta_info *delta;
	off64_t object_at = 0, delta_at = 0;

	if (idx->do_verify || idx->pack->mwf.fd < 0)
		return 1;

	resolving->starts = git__calloc(objects + deltas, sizeof(off64_t));
	resolving->deltas = git__calloc(deltas, sizeof(off64_t));
	if (!resolving->starts || !resolving->deltas)
		return -1;

	/* Both lists are in the order of the pack. */
	while (i < objects || j < deltas) {
		if (i < objects)
			object_at = entry_offset(git_vector_get(&idx->objects, i));
		if (j < deltas) {
			if ((delta = git_vector_get(&idx->deltas, j)) == NULL)
				return 1;
			delta_at = delta->delta_off;
		}

		if (j == deltas || (i < objects && object_at < delta_at)) {
			resolving->starts[n] = object_at;
			i++;
		} else {
			resolving->starts[n] = resolving->deltas[j++] = delta_at;
		}

		if (n && resolving->starts[n] <= resolving->starts[n - 1])
			return 1;
		n++;
	}

	options.pack = idx->pack;
	options.oid_type = idx->oid_type;
	options.threads = idx->threads;
	options.keep_most = idx->keep_most;
	options.see = see_resolved;
	options.save = save_resolved;
	options.forget = forget_seen;
	options.shown = copy_progress;
	options.progress = show_progress;
	options.payload = resolving;

	return git_pack_resolve_new(&resolving->resolve, &options,
		resolving->starts, n, resolving->deltas, deltas, end_of_objects(idx));
}

static void stop_resolving(struct resolving *resolving)
{
	git_pack_resolve_free(resolving->resolve);
	git__free(resolving->starts);
	git__free(resolving->deltas);
	git__free(resolving->roots);
	resolving->resolve = NULL;
	resolving->starts = resolving->deltas = NULL;
	resolving->roots = NULL;
}

/*
 * Resolves what hangs on the objects that came since the last time. 0: the
 * deltas that are left need a base that the pack does not have. 1: the other
 * way has to look at them.
 */
static int resolve_once(struct resolving *resolving)
{
	git_indexer *idx = resolving->idx;
	size_t first = resolving->objects, count = idx->objects.length - first, i;
	struct entry *entry;
	int error;

	if (resolving->declined)
		return 1;

	if (!resolving->resolve) {
		error = start_resolving(resolving);
		if (error < 0)
			return error;
		if (error)
			goto decline;
	}

	if (!count)
		goto decline;

	if (count > resolving->roots_size) {
		git__free(resolving->roots);
		resolving->roots = git__calloc(count, sizeof(*resolving->roots));
		GIT_ERROR_CHECK_ALLOC(resolving->roots);
		resolving->roots_size = count;
	}

	for (i = 0; i < count; i++) {
		entry = git_vector_get(&idx->objects, first + i);
		resolving->roots[i].at = entry_offset(entry);
		resolving->roots[i].id = &entry->oid;
	}

	error = git_pack_resolve_run(resolving->resolve, resolving->roots, count, end_of_objects(idx));
	resolving->objects = idx->objects.length;
	/* Simple Git Desktop: README.md, patch 45 */
	if (error < 0 && resolving->has_twice)
		return refuse_twice(&resolving->twice);
	if (error <= 0)
		return error;

decline:
	resolving->declined = true;
	stop_resolving(resolving);
	return 1;
}

static int resolve_deltas_one_by_one(
	git_indexer *idx,
	git_indexer_progress *stats,
	struct resolving *resolving);

static int resolve_deltas(git_indexer *idx, git_indexer_progress *stats)
{
	struct resolving resolving = { 0 };
	int error;

	resolving.idx = idx;
	resolving.stats = stats;
	error = resolve_deltas_one_by_one(idx, stats, &resolving);
	stop_resolving(&resolving);
	return error;
}

static bool deltas_left(git_indexer *idx)
{
	struct delta_info *delta;
	unsigned int i;

	git_vector_foreach(&idx->deltas, i, delta) {
		if (delta)
			return true;
	}
	return false;
}

static int resolve_deltas_one_by_one(
	git_indexer *idx,
	git_indexer_progress *stats,
	struct resolving *resolving)
{
	unsigned int i;
	int error;
	struct delta_info *delta;
	int progressed = 0, non_null = 0, progress_cb_result;

	while (idx->deltas.length > 0) {
		/*
		 * Simple Git Desktop: README.md, patch 45. Each round asks whether
		 * to go on. What cannot be stored is an error.
		 */
		if ((progress_cb_result = do_progress_callback(idx, stats)) < 0)
			return progress_cb_result;

		/* Simple Git Desktop: README.md, patch 26 */
		if ((error = resolve_once(resolving)) < 0)
			return error;
		if (!deltas_left(idx))
			break;
		if (!error) {
			if (fix_thin_pack(idx, stats) < 0)
				return -1;
			continue;
		}

		progressed = 0;
		non_null = 0;
		git_vector_foreach(&idx->deltas, i, delta) {
			git_rawobj obj = {0};

			if (!delta)
				continue;

			non_null = 1;
			idx->off = delta->delta_off;
			if ((error = git_packfile_unpack(&obj, idx->pack, &idx->off)) < 0) {
				if (error == GIT_PASSTHROUGH) {
					/* We have not seen the base object, we'll try again later. */
					continue;
				}
				return -1;
			}

			/* (the data stays ours, whatever happens) */
			error = idx->do_verify ? check_object_connectivity(idx, &obj) : 0;
			if (!error)
				error = hash_and_save(idx, &obj, delta->delta_off);
			git__free(obj.data);
			if (error < 0)
				return -1;

			stats->indexed_objects++;
			stats->indexed_deltas++;
			progressed = 1;
			if ((progress_cb_result = do_progress_callback(idx, stats)) < 0)
				return progress_cb_result;

			/* remove from the list */
			git_vector_set(NULL, &idx->deltas, i, NULL);
			git__free(delta);
		}

		/* if none were actually set, we're done */
		if (!non_null)
			break;

		if (!progressed && (fix_thin_pack(idx, stats) < 0)) {
			return -1;
		}
	}

	return 0;
}

static int update_header_and_rehash(git_indexer *idx, git_indexer_progress *stats)
{
	void *ptr;
	size_t chunk = 1024*1024;
	off64_t hashed = 0;
	git_mwindow *w = NULL;
	git_mwindow_file *mwf;
	unsigned int left;

	mwf = &idx->pack->mwf;

	git_hash_init(&idx->trailer);


	/* Update the header to include the number of local objects we injected */
	idx->hdr.hdr_entries = htonl(stats->total_objects + stats->local_objects);
	if (write_at(idx, &idx->hdr, 0, sizeof(struct git_pack_header)) < 0)
		return -1;

	/*
	 * We now use the same technique as before to determine the
	 * hash. We keep reading up to the end and let
	 * hash_partially() keep the existing trailer out of the
	 * calculation.
	 */
	if (git_mwindow_free_all(mwf) < 0)
		return -1;

	idx->inbuf_len = 0;
	while (hashed < mwf->size) {
		ptr = git_mwindow_open(mwf, &w, hashed, chunk, &left);
		if (ptr == NULL)
			return -1;

		hash_partially(idx, ptr, left);
		hashed += left;

		git_mwindow_close(&w);
	}

	return 0;
}

#define WHOLE_PIECE (64 * 1024)

/*
 * Simple Git Desktop: whether the file ends with this checksum, and it is the
 * one of all that is before it.
 */
static bool is_whole(const char *path, const unsigned char *checksum, git_indexer *idx)
{
	git_hash_algorithm_t algorithm = indexer_hash_algorithm(idx);
	size_t size = git_hash_size(algorithm), left, part;
	unsigned char end[GIT_HASH_MAX_SIZE], found[GIT_HASH_MAX_SIZE];
	git_hash_ctx ctx;
	struct stat st;
	char *buffer = NULL;
	bool whole = false;
	int fd;

	if (p_stat(path, &st) < 0 || !S_ISREG(st.st_mode) || (uint64_t)st.st_size <= size ||
	    (uint64_t)st.st_size > SIZE_MAX || git_hash_ctx_init(&ctx, algorithm) < 0)
		return false;

	if ((fd = p_open(path, O_RDONLY)) < 0 || (buffer = git__malloc(WHOLE_PIECE)) == NULL)
		goto done;

	for (left = (size_t)st.st_size - size; left > 0; left -= part) {
		part = min(left, WHOLE_PIECE);

		if (p_read(fd, buffer, part) != (ssize_t)part ||
		    git_hash_update(&ctx, buffer, part) < 0)
			goto done;
	}

	whole = p_read(fd, end, size) == (ssize_t)size &&
		git_hash_final(found, &ctx) == 0 &&
		!memcmp(end, checksum, size) && !memcmp(found, checksum, size);

done:
	if (fd >= 0)
		p_close(fd);
	git__free(buffer);
	git_hash_ctx_cleanup(&ctx);
	return whole;
}

/*
 * Simple Git Desktop: README.md, patch 69. On Windows a pack that is open can't be
 * replaced. When the same one is there already, whole, it stays; a damaged one
 * never does. It is the same with an index (`is_whole`).
 */
static bool is_same_pack(const char *path, git_indexer *idx)
{
	struct stat st;

	return p_stat(path, &st) == 0 &&
		(uint64_t)st.st_size == (uint64_t)idx->pack->mwf.size &&
		is_whole(path, idx->checksum, idx);
}

/*
 * Simple Git Desktop: README.md, patch 164. A new pack whose index has not got its
 * name goes again: nobody sees it. With any index at all somebody can be using it
 * (one of another version has another checksum): then it stays.
 */
static void take_back(git_indexer *idx)
{
	git_str path = GIT_STR_INIT;
	struct stat st;

	if (git_str_sets(&path, idx->pack->pack_name) < 0 ||
	    index_path(&path, idx, ".idx") < 0)
		goto done;

	if (p_stat(path.ptr, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0)
		idx->pack_committed = 1;
	else if (index_path(&path, idx, ".pack") == 0)
		p_unlink(path.ptr);

done:
	git_str_dispose(&path);
}

int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
{
	git_mwindow *w = NULL;
	unsigned int i, long_offsets = 0, left;
	int error;
	struct git_pack_idx_header hdr;
	git_str filename = GIT_STR_INIT;
	struct entry *entry;
	unsigned char checksum[GIT_HASH_MAX_SIZE];
	git_filebuf index_file = {0};
	void *packfile_trailer;
	size_t checksum_size;
	int filebuf_hash, pack_fd;
	bool mismatch, was_there, new_name = false;

	if (!idx->parsed_header) {
		git_error_set(GIT_ERROR_INDEXER, "incomplete pack header");
		return -1;
	}

	checksum_size = git_hash_size(indexer_hash_algorithm(idx));
	filebuf_hash = git_filebuf_hash_flags(indexer_hash_algorithm(idx));
	GIT_ASSERT(checksum_size);

	/* Test for this before resolve_deltas(), as it plays with idx->off */
	if (idx->off + (ssize_t)checksum_size < idx->pack->mwf.size) {
		git_error_set(GIT_ERROR_INDEXER, "unexpected data at the end of the pack");
		return -1;
	}
	if (idx->off + (ssize_t)checksum_size > idx->pack->mwf.size) {
		git_error_set(GIT_ERROR_INDEXER, "missing trailer at the end of the pack");
		return -1;
	}

	packfile_trailer = git_mwindow_open(&idx->pack->mwf, &w, idx->pack->mwf.size - checksum_size, checksum_size, &left);
	if (packfile_trailer == NULL) {
		git_mwindow_close(&w);
		goto on_error;
	}

	/* Compare the packfile trailer as it was sent to us and what we calculated */
	git_hash_final(checksum, &idx->trailer);
	mismatch = !!memcmp(checksum, packfile_trailer, checksum_size);
	git_mwindow_close(&w);

	if (mismatch) {
		git_error_set(GIT_ERROR_INDEXER, "packfile trailer mismatch");
		return -1;
	}

	/* Freeze the number of deltas */
	stats->total_deltas = stats->total_objects - stats->indexed_objects;

	if ((error = resolve_deltas(idx, stats)) < 0)
		return error;

	if (stats->indexed_objects != stats->total_objects) {
		git_error_set(GIT_ERROR_INDEXER, "early EOF");
		return -1;
	}

	if (stats->local_objects > 0) {
		if (update_header_and_rehash(idx, stats) < 0)
			return -1;

		git_hash_final(checksum, &idx->trailer);
		write_at(idx, checksum, idx->pack->mwf.size - checksum_size, checksum_size);
	}

	/*
	 * Is the resulting graph fully connected or are we still
	 * missing some objects? In the second case, we can
	 * bail out due to an incomplete and thus corrupt
	 * packfile.
	 */
	if (git_indexer_oidmap_size(&idx->expected_oids) > 0) {
		git_error_set(GIT_ERROR_INDEXER, "packfile is missing %"PRIuZ" objects",
			(size_t)git_indexer_oidmap_size(&idx->expected_oids));
		return -1;
	}

	git_vector_sort(&idx->objects);

	/* Use the trailer hash as the pack file name to ensure
	 * files with different contents have different names */
	memcpy(idx->checksum, checksum, checksum_size);
	if (git_hash_fmt(idx->name, checksum, checksum_size) < 0)
		return -1;

	git_str_sets(&filename, idx->pack->pack_name);
	git_str_shorten(&filename, strlen("pack"));
	git_str_puts(&filename, "idx");
	if (git_str_oom(&filename))
		return -1;

	if (git_filebuf_open(&index_file, filename.ptr, filebuf_hash, idx->mode) < 0)
		goto on_error;
	index_file.fsync_how = idx->fsync_how;

	/* Write out the header */
	hdr.idx_signature = htonl(PACK_IDX_SIGNATURE);
	hdr.idx_version = htonl(2);
	git_filebuf_write(&index_file, &hdr, sizeof(hdr));

	/* Write out the fanout table */
	for (i = 0; i < 256; ++i) {
		uint32_t n = htonl(idx->fanout[i]);
		git_filebuf_write(&index_file, &n, sizeof(n));
	}

	/* Write out the object names (SHA-1 hashes) */
	git_vector_foreach(&idx->objects, i, entry) {
		git_filebuf_write(&index_file, &entry->oid.id, git_oid_size(idx->oid_type));
	}

	/* Write out the CRC32 values */
	git_vector_foreach(&idx->objects, i, entry) {
		git_filebuf_write(&index_file, &entry->crc, sizeof(uint32_t));
	}

	/* Write out the offsets */
	git_vector_foreach(&idx->objects, i, entry) {
		uint32_t n;

		if (entry->offset == UINT32_MAX)
			n = htonl(0x80000000 | long_offsets++);
		else
			n = htonl(entry->offset);

		git_filebuf_write(&index_file, &n, sizeof(uint32_t));
	}

	/* Write out the long offsets */
	git_vector_foreach(&idx->objects, i, entry) {
		uint32_t split[2];

		if (entry->offset != UINT32_MAX)
			continue;

		split[0] = htonl(entry->offset_long >> 32);
		split[1] = htonl(entry->offset_long & 0xffffffff);

		git_filebuf_write(&index_file, &split, sizeof(uint32_t) * 2);
	}

	/* Write out the packfile trailer to the index */
	if (git_filebuf_write(&index_file, checksum, checksum_size) < 0)
		goto on_error;

	/* Write out the hash of the idx */
	if (git_filebuf_hash(checksum, &index_file) < 0)
		goto on_error;

	git_filebuf_write(&index_file, checksum, checksum_size);

	if (git_mwindow_free_all(&idx->pack->mwf) < 0)
		goto on_error;

#if !defined(NO_MMAP) && defined(GIT_WIN32)
	/*
	 * Some non-Windows remote filesystems fail when truncating files if the
	 * file permissions change after opening the file (done by p_mkstemp).
	 *
	 * Truncation is only needed when mmap is used to undo rounding up to next
	 * page_size in append_to_pack.
	 */
	if (p_ftruncate(idx->pack->mwf.fd, idx->pack->mwf.size) < 0) {
		git_error_set(GIT_ERROR_OS, "failed to truncate pack file '%s'", idx->pack->pack_name);
		goto on_error;
	}
#endif

	if ((idx->fsync_how & P_FSYNC_HOW_FILE) &&
	    p_fsync_how(idx->pack->mwf.fd, idx->fsync_how) < 0) {
		git_error_set(GIT_ERROR_OS, "failed to fsync packfile");
		goto on_error;
	}

	/*
	 * We need to close the descriptor here so Windows doesn't choke on commit_at
	 *
	 * Simple Git Desktop: README.md, patch 127 (it is gone when the close
	 * fails, too, and git_indexer_free must not close the number again)
	 */
	pack_fd = idx->pack->mwf.fd;
	idx->pack->mwf.fd = -1;

	if (p_close(pack_fd) < 0) {
		git_error_set(GIT_ERROR_OS, "failed to close packfile");
		goto on_error;
	}

	/* Before the index: with it, others see the pack */
	if (idx->new_pack && tell_new_pack(idx) < 0)
		goto on_error;
	if (idx->promisor && write_promisor(idx) < 0)
		goto on_error;

	/*
	 * Simple Git Desktop: README.md, patch 164. The pack gets its name first and
	 * its index last: `git gc` removes an index that has no pack.
	 */
	if (index_path(&filename, idx, ".pack") < 0)
		goto on_error;

	was_there = git_fs_path_exists(filename.ptr);

	if (p_rename(idx->pack->pack_name, git_str_cstr(&filename)) < 0) {
		git_error_set(GIT_ERROR_OS, "failed to rename the pack to '%s'", git_str_cstr(&filename));

		if (!is_same_pack(filename.ptr, idx))
			goto on_error;

		git_error_clear();
		p_unlink(idx->pack->pack_name);
	} else {
		new_name = !was_there;
	}

	/* And fsync the parent directory if we're asked to. */
	if ((idx->fsync_how & P_FSYNC_HOW_FOLDER) &&
		git_futils_fsync_parent(git_str_cstr(&filename)) < 0)
		goto on_error;

	if (index_path(&filename, idx, ".idx") < 0)
		goto on_error;

	was_there = git_fs_path_exists(filename.ptr);

	if (git_filebuf_commit_at(&index_file, filename.ptr) < 0) {
		if (!was_there || !is_whole(filename.ptr, checksum, idx))
			goto on_error;

		git_error_clear();
	}

	idx->pack_committed = 1;

	git_str_dispose(&filename);

	if (idx->outside)
		return git_pack_outside__end(idx->outside, idx->name);
	return 0;

on_error:
	if (new_name)
		take_back(idx);

	git_mwindow_free_all(&idx->pack->mwf);
	git_filebuf_cleanup(&index_file);
	git_str_dispose(&filename);
	return -1;
}

void git_indexer_free(git_indexer *idx)
{
	struct git_pack_entry *pentry;
	git_oid *id;
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;

	if (idx == NULL)
		return;

	if (idx->have_stream)
		git_packfile_stream_dispose(&idx->stream);

	git_vector_dispose_deep(&idx->objects);

	while (git_pack_oidmap_iterate(&iter, NULL, &pentry, &idx->pack->idx_cache) == 0)
		git__free(pentry);

	git_pack_oidmap_dispose(&idx->pack->idx_cache);

	git_vector_dispose_deep(&idx->deltas);

	if (idx->promisor_made && !idx->pack_committed)
		p_unlink(idx->promisor_made);
	git__free(idx->promisor_made);

	git_packfile_free(idx->pack, !idx->pack_committed);

	iter = GIT_HASHMAP_ITER_INIT;
	while (git_indexer_oidmap_iterate(&iter, NULL, &id, &idx->expected_oids) == 0)
		git__free(id);

	git_hash_ctx_cleanup(&idx->trailer);
	git_hash_ctx_cleanup(&idx->hash_ctx);
	git_str_dispose(&idx->entry_data);
	git_indexer_oidmap_dispose(&idx->expected_oids);
	git__free(idx);
}
