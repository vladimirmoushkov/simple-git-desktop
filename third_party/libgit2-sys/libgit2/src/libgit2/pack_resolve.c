/*
 * Simple Git Desktop: README.md, patch 26.
 *
 * The deltas of a pack hang on each other like the branches of a tree. An
 * object is unpacked, then each delta on it is applied to it, and so on
 * downwards: every delta once. A thread takes a whole tree; when another one
 * has nothing to do, it is given a part of the branches that are left.
 *
 * Of the objects above the one at hand a thread keeps `keep_most` bytes, the
 * nearest ones. What does not fit is unpacked again when the next branch of it
 * is due. Objects from LARGE on are for one thread at a time, so the memory for
 * them does not grow with the threads.
 *
 * What cannot be unpacked here is left out and said so. The caller has another
 * way for it, which also finds the words for an error.
 */

#include "pack_resolve.h"

#include "delta.h"
#include "object.h"
#include "oid.h"
#include "posix.h"
#include "thread.h"

#include "git2/object.h"
#include "zstream.h"

/* From this size on (of the unpacked object) one thread works at a time. */
#define LARGE ((size_t)16 * 1024 * 1024)
/*
 * So much is kept whatever the setting says: a long line of deltas, unpacked
 * again from its start for each of them, would take for ever.
 */
#define KEEP_LEAST ((size_t)16 * 1024 * 1024)
/* Larger ones are left to the caller; zlib counts in 32 bits. */
#define LARGEST ((uint64_t)1024 * 1024 * 1024)
/* With fewer deltas than this, threads cost more than they save. */
#define FEW 256
/* The header of an object: its size, and the base of a delta */
#define HEADER_MAX (10 + 10 + GIT_OID_MAX_SIZE)

/* Deltas that were unpacked here (for tests, like p_fsync__cnt) */
size_t git_pack_resolve__count;
/* Threads that were started for it, and how many can be from now on (for tests) */
size_t git_pack_resolve__started;
int git_pack_resolve__threads_to_be_had = INT_MAX;

struct on_offset {
	off64_t base;
	size_t delta;
};

struct on_id {
	git_oid base;
	size_t delta;
};

/* An unpacked object */
struct content {
	git_atomic32 users;
	git_object_t type;
	size_t len;
	void *data;
};

/* An object with deltas on it that are left: parts of the two lists */
struct branch {
	struct content *content; /* NULL: unpack it again */
	off64_t at;
	git_oid oid;
	size_t offset, offset_end;
	size_t id, id_end;
};

struct gift {
	struct gift *next;
	struct branch branch;
};

struct git_pack_resolve {
	git_pack_resolve_options options;
	const off64_t *starts, *deltas;
	size_t starts_len, deltas_len;
	off64_t list_end; /* where the last object of the list ends */
	off64_t end; /* the same with the bases that were added since */
	struct on_offset *on_offset;
	size_t on_offset_len;
	struct on_id *on_id;
	size_t on_id_len;

	/* one run */
	const git_pack_resolve_root *roots;
	size_t roots_len;
	bool alone;
	git_mutex lock; /* for all that follows, and for `save` */
	git_mutex large;
	git_cond work; /* there is a gift, or the end */
	git_cond news; /* for the caller's thread */
	size_t root;
	struct gift *gifts;
	unsigned int workers, waiting;
	unsigned int asleep, given; /* gifts that nobody has taken yet */
	bool changed;
	int failed; /* `save` or `progress` */
	git_atomic32 hungry; /* more are asleep than there are gifts */
	git_atomic32 stop, left_out;
};

struct worker {
	git_pack_resolve *resolve;
	z_stream zlib;
	bool has_zlib, has_large;
	unsigned char *raw;
	size_t raw_size;
	git_array_t(struct branch) line; /* from the root to the object at hand */
	size_t kept, first_kept;
	void *seen;
};

static void content_free(struct content *content)
{
	if (content && git_atomic32_dec(&content->users) == 0) {
		git__free(content->data);
		git__free(content);
	}
}

static struct content *content_new(git_object_t type, void *data, size_t len)
{
	struct content *content = git__calloc(1, sizeof(*content));

	if (!content) {
		git__free(data);
		return NULL;
	}

	git_atomic32_set(&content->users, 1);
	content->type = type;
	content->data = data;
	content->len = len;
	return content;
}

/* The place of the first that is not below `at` */
static size_t place_of(const off64_t *list, size_t len, off64_t at)
{
	size_t low = 0, high = len, middle;

	while (low < high) {
		middle = low + (high - low) / 2;
		if (list[middle] < at)
			low = middle + 1;
		else
			high = middle;
	}
	return low;
}

static int compare_offsets(const void *a, const void *b)
{
	const struct on_offset *one = a, *other = b;

	if (one->base != other->base)
		return one->base < other->base ? -1 : 1;
	return one->delta < other->delta ? -1 : one->delta > other->delta;
}

static int compare_ids(const void *a, const void *b)
{
	const struct on_id *one = a, *other = b;
	int order = git_oid_cmp(&one->base, &other->base);

	return order ? order : one->delta < other->delta ? -1 : one->delta > other->delta;
}

/* The deltas on the object at `at` with the name `id` */
static void find_deltas(git_pack_resolve *resolve, struct branch *branch, const git_oid *id)
{
	size_t low = 0, high = resolve->on_offset_len, middle;

	git_oid_cpy(&branch->oid, id);

	while (low < high) {
		middle = low + (high - low) / 2;
		if (resolve->on_offset[middle].base < branch->at)
			low = middle + 1;
		else
			high = middle;
	}
	branch->offset = low;
	while (low < resolve->on_offset_len && resolve->on_offset[low].base == branch->at)
		low++;
	branch->offset_end = low;

	low = 0;
	high = resolve->on_id_len;
	while (low < high) {
		middle = low + (high - low) / 2;
		if (git_oid_cmp(&resolve->on_id[middle].base, id) < 0)
			low = middle + 1;
		else
			high = middle;
	}
	branch->id = low;
	while (low < resolve->on_id_len && git_oid_equal(&resolve->on_id[low].base, id))
		low++;
	branch->id_end = low;
}

static size_t branches(const struct branch *branch)
{
	return (branch->offset_end - branch->offset) + (branch->id_end - branch->id);
}

struct header {
	unsigned int type;
	uint64_t size;
	off64_t base; /* of an offset delta */
	unsigned char base_id[GIT_OID_MAX_SIZE]; /* of a delta by name */
	size_t len;
};

/* As in gitformat-pack(5) */
static bool read_header(
	struct header *header,
	const unsigned char *data,
	size_t len,
	off64_t at,
	git_oid_t oid_type)
{
	size_t used = 0;
	unsigned int shift = 4;
	unsigned char byte;
	uint64_t back;

	if (!len)
		return false;

	byte = data[used++];
	header->type = (byte >> 4) & 7;
	header->size = byte & 15;
	while (byte & 0x80) {
		if (used == len || shift > 56)
			return false;
		byte = data[used++];
		header->size |= (uint64_t)(byte & 0x7f) << shift;
		shift += 7;
	}

	header->base = 0;

	if (header->type == GIT_PACKFILE_OFS_DELTA) {
		if (used == len)
			return false;
		byte = data[used++];
		back = byte & 0x7f;
		while (byte & 0x80) {
			if (used == len || back >= ((uint64_t)1 << 55))
				return false;
			byte = data[used++];
			back = ((back + 1) << 7) | (byte & 0x7f);
		}
		if (!back || back >= (uint64_t)at)
			return false;
		header->base = at - (off64_t)back;
	} else if (header->type == GIT_PACKFILE_REF_DELTA) {
		if (len - used < git_oid_size(oid_type))
			return false;
		memcpy(header->base_id, data + used, git_oid_size(oid_type));
		used += git_oid_size(oid_type);
	}

	header->len = used;
	return true;
}

int git_pack_resolve_new(
	git_pack_resolve **out,
	const git_pack_resolve_options *options,
	const off64_t *starts, size_t starts_len,
	const off64_t *deltas, size_t deltas_len,
	off64_t end)
{
	git_pack_resolve *resolve;
	git_mwindow *window = NULL;
	struct header header;
	unsigned char *data;
	unsigned int left;
	size_t i, known, want;
	int error = -1;

	*out = NULL;

	resolve = git__calloc(1, sizeof(*resolve));
	GIT_ERROR_CHECK_ALLOC(resolve);

	resolve->options = *options;
	resolve->starts = starts;
	resolve->starts_len = starts_len;
	resolve->deltas = deltas;
	resolve->deltas_len = deltas_len;
	resolve->list_end = end;

	resolve->on_offset = git__calloc(deltas_len, sizeof(*resolve->on_offset));
	if (!resolve->on_offset)
		goto done;

	error = 1;
	for (i = 0; i < deltas_len; i++) {
		if (deltas[i] >= end)
			goto done;

		want = (size_t)min(end - deltas[i], (off64_t)HEADER_MAX);
		data = git_mwindow_open(&options->pack->mwf, &window, deltas[i], want, &left);
		if (!data) {
			error = -1;
			goto done;
		}

		if (!read_header(&header, data, min((size_t)left, want), deltas[i], options->oid_type))
			goto done;

		if (header.type == GIT_PACKFILE_OFS_DELTA) {
			known = place_of(starts, starts_len, header.base);
			if (known == starts_len || starts[known] != header.base)
				goto done;
			resolve->on_offset[resolve->on_offset_len].base = header.base;
			resolve->on_offset[resolve->on_offset_len++].delta = i;
		} else if (header.type == GIT_PACKFILE_REF_DELTA) {
			if (!resolve->on_id &&
			    (resolve->on_id = git__calloc(deltas_len - i, sizeof(*resolve->on_id))) == NULL) {
				error = -1;
				goto done;
			}
			git_oid_from_raw(&resolve->on_id[resolve->on_id_len].base, header.base_id, options->oid_type);
			resolve->on_id[resolve->on_id_len++].delta = i;
		} else {
			goto done;
		}
	}

	if (resolve->on_offset_len)
		qsort(resolve->on_offset, resolve->on_offset_len, sizeof(*resolve->on_offset), compare_offsets);
	if (resolve->on_id_len)
		qsort(resolve->on_id, resolve->on_id_len, sizeof(*resolve->on_id), compare_ids);
	error = 0;

done:
	git_mwindow_close(&window);
	if (error)
		git_pack_resolve_free(resolve);
	else
		*out = resolve;
	return error;
}

void git_pack_resolve_free(git_pack_resolve *resolve)
{
	if (!resolve)
		return;

	git__free(resolve->on_offset);
	git__free(resolve->on_id);
	git__free(resolve);
}

static bool read_at(int fd, unsigned char *into, size_t len, off64_t at)
{
	ssize_t got;

	while (len) {
		got = p_pread(fd, into, min(len, (size_t)INT_MAX), at);
		if (got < 0 && errno == EINTR)
			continue;
		if (got <= 0)
			return false;
		into += got;
		at += got;
		len -= (size_t)got;
	}
	return true;
}

/* Other threads wait here while one has large objects. */
static void take_large(struct worker *worker)
{
	if (!worker->has_large && !worker->resolve->alone) {
		git_mutex_lock(&worker->resolve->large);
		worker->has_large = true;
	}
}

/* What is stored at `at`: an object, or the text of a delta */
static bool inflate_at(
	void **out,
	struct header *header,
	uint32_t *crc,
	struct worker *worker,
	off64_t at)
{
	git_pack_resolve *resolve = worker->resolve;
	size_t next = place_of(resolve->starts, resolve->starts_len, at + 1);
	off64_t end = resolve->end;
	size_t len;
	unsigned char *data;
	int done;

	if (next < resolve->starts_len)
		end = resolve->starts[next];
	else if (at <= resolve->starts[resolve->starts_len - 1])
		end = resolve->list_end;

	if (end <= at || (uint64_t)(end - at) > LARGEST)
		return false;
	len = (size_t)(end - at);

	if (len > worker->raw_size) {
		git__free(worker->raw);
		worker->raw_size = len < 65536 ? 65536 : len;
		if ((worker->raw = git__malloc(worker->raw_size)) == NULL) {
			worker->raw_size = 0;
			return false;
		}
	}

	if (!read_at(resolve->options.pack->mwf.fd, worker->raw, len, at) ||
	    !read_header(header, worker->raw, len, at, resolve->options.oid_type) ||
	    header->size > LARGEST)
		return false;

	if (header->size >= LARGE)
		take_large(worker);

	if (crc)
		*crc = htonl((uint32_t)crc32(crc32(0L, Z_NULL, 0), worker->raw, (uInt)len));

	if ((data = git__malloc((size_t)header->size + 1)) == NULL)
		return false;

	if (inflateReset(&worker->zlib) != Z_OK) {
		git__free(data);
		return false;
	}
	worker->zlib.next_in = worker->raw + header->len;
	worker->zlib.avail_in = (uInt)(len - header->len);
	worker->zlib.next_out = data;
	worker->zlib.avail_out = (uInt)header->size + 1;
	done = inflate(&worker->zlib, Z_FINISH);

	/* (the next object begins where this one ends) */
	if (done != Z_STREAM_END || worker->zlib.avail_in || worker->zlib.avail_out != 1) {
		git__free(data);
		return false;
	}

	if (worker->raw_size > LARGE) {
		git__free(worker->raw);
		worker->raw = NULL;
		worker->raw_size = 0;
	}

	data[header->size] = '\0';
	*out = data;
	return true;
}

static struct content *unpack_root(struct worker *worker, off64_t at)
{
	struct header header;
	void *data;

	if (!inflate_at(&data, &header, NULL, worker, at))
		return NULL;

	if (header.type != GIT_OBJECT_COMMIT && header.type != GIT_OBJECT_TREE &&
	    header.type != GIT_OBJECT_BLOB && header.type != GIT_OBJECT_TAG) {
		git__free(data);
		return NULL;
	}

	return content_new((git_object_t)header.type, data, (size_t)header.size);
}

/*
 * `base` is the object with the name `base_id` at `base_at`. The delta has to
 * say so, too: nothing else checks these bytes, and the checksum in the index
 * is made of what is read here.
 */
static struct content *unpack_delta(
	struct worker *worker,
	off64_t at,
	const struct content *base,
	off64_t base_at,
	const git_oid *base_id,
	uint32_t *crc)
{
	struct header header;
	void *delta, *data = NULL;
	size_t base_len, len;
	int error;

	if (!inflate_at(&delta, &header, crc, worker, at))
		return NULL;

	if (header.type == GIT_PACKFILE_OFS_DELTA ? header.base != base_at :
	    header.type != GIT_PACKFILE_REF_DELTA ||
	    memcmp(header.base_id, base_id->id, git_oid_size(worker->resolve->options.oid_type)) != 0) {
		git__free(delta);
		return NULL;
	}

	if (git_delta_read_header(&base_len, &len, delta, (size_t)header.size) < 0 ||
	    base_len != base->len || len > LARGEST) {
		git__free(delta);
		return NULL;
	}

	if (len >= LARGE)
		take_large(worker);

	error = git_delta_apply(&data, &len, base->data, base->len, delta, (size_t)header.size);
	git__free(delta);

	return error < 0 ? NULL : content_new(base->type, data, len);
}

/*
 * The first of the line keeps its content: all others can be made from it.
 * What is far from `at` goes first; it is needed last.
 */
static void keep_less(struct worker *worker, size_t at)
{
	size_t most = max(worker->resolve->options.keep_most, KEEP_LEAST);
	struct branch *branch;

	while (worker->kept > most && worker->first_kept < at) {
		branch = &worker->line.ptr[worker->first_kept++];
		if (branch->content) {
			worker->kept -= branch->content->len;
			content_free(branch->content);
			branch->content = NULL;
		}
	}
}

/*
 * Makes it again when it was given up, and keeps what lies above it as far as
 * it may: that is needed next. So one long way down does for many steps back.
 */
static struct content *content_of_last(struct worker *worker)
{
	size_t last = worker->line.size - 1, i = last;
	struct branch *line = worker->line.ptr;

	while (!line[i].content)
		i--;

	if (i < last && worker->first_kept > i + 1)
		worker->first_kept = i + 1;

	for (; i < last; i++) {
		/* (the way down can be long) */
		if (git_atomic32_get(&worker->resolve->stop) ||
		    (line[i + 1].content = unpack_delta(worker, line[i + 1].at,
				line[i].content, line[i].at, &line[i].oid, NULL)) == NULL)
			return NULL;
		worker->kept += line[i + 1].content->len;

		/* (nothing is left to do on this one) */
		if (i && !branches(&line[i])) {
			worker->kept -= line[i].content->len;
			content_free(line[i].content);
			line[i].content = NULL;
		}
		keep_less(worker, i + 1);
	}

	return line[last].content;
}

static void leave_last(struct worker *worker)
{
	struct branch *branch = git_array_pop(worker->line);

	if (branch->content) {
		if (worker->line.size)
			worker->kept -= branch->content->len;
		content_free(branch->content);
	}
	if (worker->first_kept > worker->line.size)
		worker->first_kept = worker->line.size;
}

/* With the lock. (A wait can end without a reason, so this counts anew.) */
static void count_hungry(git_pack_resolve *resolve)
{
	git_atomic32_set(&resolve->hungry, resolve->asleep > resolve->given);
}

/* Half of the branches that are left where the line begins, for a thread that waits */
static void give_away(struct worker *worker)
{
	git_pack_resolve *resolve = worker->resolve;
	struct branch *branch = NULL;
	struct gift *gift;
	size_t i, count;

	for (i = 0; i < worker->line.size; i++) {
		branch = &worker->line.ptr[i];
		if (branch->content && branches(branch) > (i + 1 == worker->line.size))
			break;
	}
	if (i == worker->line.size || (gift = git__calloc(1, sizeof(*gift))) == NULL)
		return;

	gift->branch = *branch;
	if ((count = branch->offset_end - branch->offset) > 0) {
		count = (count + 1) / 2;
		branch->offset_end -= count;
		gift->branch.offset = branch->offset_end;
		gift->branch.id = gift->branch.id_end;
	} else {
		count = (branch->id_end - branch->id + 1) / 2;
		branch->id_end -= count;
		gift->branch.id = branch->id_end;
	}
	git_atomic32_inc(&gift->branch.content->users);

	git_mutex_lock(&resolve->lock);
	gift->next = resolve->gifts;
	resolve->gifts = gift;
	resolve->given++;
	count_hungry(resolve);
	git_cond_signal(&resolve->work);
	git_mutex_unlock(&resolve->lock);
}

/* The next branch: a gift, else a root. False: all is done. */
static bool take_work(struct worker *worker)
{
	git_pack_resolve *resolve = worker->resolve;
	struct branch branch = { 0 };
	struct gift *gift;
	bool found = false;

	git_mutex_lock(&resolve->lock);
	resolve->waiting++;
	for (;;) {
		if (git_atomic32_get(&resolve->stop))
			break;

		if ((gift = resolve->gifts) != NULL) {
			resolve->gifts = gift->next;
			resolve->given--;
			count_hungry(resolve);
			branch = gift->branch;
			git__free(gift);
			found = true;
			break;
		}

		while (!found && resolve->root < resolve->roots_len) {
			branch.at = resolve->roots[resolve->root].at;
			find_deltas(resolve, &branch, resolve->roots[resolve->root].id);
			resolve->root++;
			found = branches(&branch) > 0;
		}
		if (found)
			break;

		/* (whoever works can still give something away) */
		if (resolve->waiting == resolve->workers)
			break;

		resolve->asleep++;
		count_hungry(resolve);
		git_cond_wait(&resolve->work, &resolve->lock);
		resolve->asleep--;
		count_hungry(resolve);

		if (resolve->waiting == resolve->workers && !resolve->gifts)
			break;
	}
	if (found) {
		resolve->waiting--;
	} else {
		/* It is over: each one that waits wakes up the next. */
		git_cond_signal(&resolve->work);
		git_cond_signal(&resolve->news);
	}
	git_mutex_unlock(&resolve->lock);

	if (found) {
		struct branch *first = git_array_alloc(worker->line);

		if (!first) {
			content_free(branch.content);
			git_atomic32_set(&resolve->left_out, 1);
			return take_work(worker);
		}
		*first = branch;
		worker->kept = 0;
		worker->first_kept = 1;
	}

	return found;
}

static void save(struct worker *worker, const git_pack_resolved *object)
{
	git_pack_resolve *resolve = worker->resolve;
	int error;

	git_mutex_lock(&resolve->lock);
	if (!resolve->failed) {
		if ((error = resolve->options.save(object, resolve->options.payload)) < 0) {
			resolve->failed = error;
			git_atomic32_set(&resolve->stop, 1);
		} else if (error) {
			git_atomic32_set(&resolve->left_out, 1);
		} else {
			git_pack_resolve__count++;
		}
		if (!resolve->changed && !resolve->alone) {
			resolve->changed = true;
			git_cond_signal(&resolve->news);
		}
	}
	git_mutex_unlock(&resolve->lock);

	if (resolve->alone && !resolve->failed) {
		resolve->options.shown(resolve->options.payload);
		if ((error = resolve->options.progress(resolve->options.payload)) < 0) {
			resolve->failed = error;
			git_atomic32_set(&resolve->stop, 1);
		}
	}
}

/* One delta on the last of the line */
static bool unpack_next(struct worker *worker)
{
	git_pack_resolve *resolve = worker->resolve;
	git_object_id_options id_options = GIT_OBJECT_ID_OPTIONS_INIT;
	git_pack_resolved object = { 0 };
	struct branch branch = { 0 }, *last, *added;
	struct content *base, *content;

	last = git_array_last(worker->line);
	if ((base = content_of_last(worker)) == NULL) {
		/* nor can anything on it */
		last->offset = last->offset_end;
		last->id = last->id_end;
		return false;
	}

	object.delta = last->offset < last->offset_end ?
		resolve->on_offset[last->offset++].delta :
		resolve->on_id[last->id++].delta;
	object.at = resolve->deltas[object.delta];

	if ((content = unpack_delta(worker, object.at, base, last->at, &last->oid, &object.crc)) == NULL)
		return false;

	id_options.object_type = content->type;
	id_options.oid_type = resolve->options.oid_type;
	if (git_object_id_from_buffer(&object.id, content->data, content->len, &id_options) < 0) {
		content_free(content);
		return false;
	}

	object.type = content->type;
	object.data = content->data;
	object.len = content->len;
	object.base = base->data;
	object.base_len = base->len;
	object.seen = worker->seen;
	if (resolve->options.see(&object, resolve->options.payload) < 0) {
		content_free(content);
		return false;
	}
	worker->seen = object.seen;
	save(worker, &object);

	/* (the last delta of an object: nobody needs it any more, but the first of the line) */
	if (!branches(last) && worker->line.size > 1) {
		worker->kept -= base->len;
		content_free(base);
		last->content = NULL;
	}

	branch.at = object.at;
	find_deltas(resolve, &branch, &object.id);
	if (!branches(&branch)) {
		content_free(content);
		return true;
	}

	if ((added = git_array_alloc(worker->line)) == NULL) {
		content_free(content);
		return false;
	}
	branch.content = content;
	*added = branch;
	worker->kept += content->len;
	keep_less(worker, worker->line.size - 1);
	return true;
}

static void *work(void *payload)
{
	struct worker *worker = payload;
	git_pack_resolve *resolve = worker->resolve;
	struct branch *first;

	while (take_work(worker)) {
		first = worker->line.ptr;

		if (!first->content && (first->content = unpack_root(worker, first->at)) == NULL) {
			git_atomic32_set(&resolve->left_out, 1);
			worker->line.size = 0;
		} else if (first->content->len >= LARGE) {
			take_large(worker);
		}

		while (worker->line.size && !git_atomic32_get(&resolve->stop)) {
			if (!branches(git_array_last(worker->line))) {
				leave_last(worker);
				continue;
			}

			if (!unpack_next(worker))
				git_atomic32_set(&resolve->left_out, 1);

			if (!worker->has_large && git_atomic32_get(&resolve->hungry))
				give_away(worker);
		}

		while (worker->line.size)
			leave_last(worker);

		if (worker->has_large) {
			git_mutex_unlock(&resolve->large);
			worker->has_large = false;
		}
	}

	return NULL;
}

static bool worker_init(struct worker *worker, git_pack_resolve *resolve)
{
	worker->resolve = resolve;
	worker->has_zlib = inflateInit(&worker->zlib) == Z_OK;
	return worker->has_zlib;
}

static void worker_dispose(struct worker *worker)
{
	if (worker->has_zlib)
		inflateEnd(&worker->zlib);
	git__free(worker->raw);
	git_array_clear(worker->line);
	if (worker->seen)
		worker->resolve->options.forget(worker->seen);
}

/* The caller's thread shows the progress while the others work. */
static void show_until_done(git_pack_resolve *resolve)
{
	int error;

	git_mutex_lock(&resolve->lock);
	while (resolve->waiting < resolve->workers && !git_atomic32_get(&resolve->stop)) {
		if (!resolve->changed) {
			git_cond_wait(&resolve->news, &resolve->lock);
			continue;
		}

		resolve->changed = false;
		resolve->options.shown(resolve->options.payload);
		git_mutex_unlock(&resolve->lock);
		error = resolve->options.progress(resolve->options.payload);
		git_mutex_lock(&resolve->lock);

		if (error < 0 && !resolve->failed) {
			resolve->failed = error;
			git_atomic32_set(&resolve->stop, 1);
		}
	}
	git_cond_signal(&resolve->work);
	git_mutex_unlock(&resolve->lock);
}

static int run_threads(git_pack_resolve *resolve, unsigned int count)
{
	struct worker *workers;
	git_thread *threads;
	unsigned int i, started = 0;
	int error = 0;

	workers = git__calloc(count, sizeof(*workers));
	threads = git__calloc(count, sizeof(*threads));
	if (!workers || !threads) {
		git__free(workers);
		git__free(threads);
		return -1;
	}

	/* (none can find that all the others wait before all are counted) */
	git_mutex_lock(&resolve->lock);
	for (i = 0; i < count; i++) {
		if (!worker_init(&workers[i], resolve) ||
		    i >= (unsigned int)git_pack_resolve__threads_to_be_had ||
		    git_thread_create(&threads[started], work, &workers[i]) != 0)
			break;
		started++;
	}
	resolve->workers = started;
	git_pack_resolve__started += started;
	git_mutex_unlock(&resolve->lock);

	if (started)
		show_until_done(resolve);

	for (i = 0; i < started; i++)
		git_thread_join(&threads[i], NULL);

	/* nothing was done */
	if (!started)
		error = 1;

	for (i = 0; i < count; i++) {
		if (workers[i].resolve)
			worker_dispose(&workers[i]);
	}
	git__free(workers);
	git__free(threads);
	return error;
}

static int run_alone(git_pack_resolve *resolve)
{
	struct worker worker = { 0 };
	int error = 1;

	resolve->alone = true;
	resolve->workers = 1;
	if (worker_init(&worker, resolve)) {
		work(&worker);
		error = 0;
	}
	worker_dispose(&worker);
	return error;
}

int git_pack_resolve_run(
	git_pack_resolve *resolve,
	const git_pack_resolve_root *roots,
	size_t roots_len,
	off64_t end)
{
	unsigned int threads = resolve->options.threads;
	struct gift *gift;
	int error;

	resolve->end = end;
	resolve->roots = roots;
	resolve->roots_len = roots_len;
	resolve->root = 0;
	resolve->waiting = resolve->workers = 0;
	resolve->asleep = resolve->given = 0;
	resolve->changed = resolve->alone = false;
	resolve->failed = 0;
	git_atomic32_set(&resolve->hungry, 0);
	git_atomic32_set(&resolve->stop, 0);
	git_atomic32_set(&resolve->left_out, 0);

#ifndef GIT_THREADS
	threads = 1;
#endif

	if (git_mutex_init(&resolve->lock) != 0)
		return -1;
	git_mutex_init(&resolve->large);
	git_cond_init(&resolve->work);
	git_cond_init(&resolve->news);

	/* (roots that come later are the bases of a thin pack, one by one) */
	if (threads > 1 && resolve->deltas_len >= FEW && roots_len > 1)
		error = run_threads(resolve, threads);
	else
		error = run_alone(resolve);

	while ((gift = resolve->gifts) != NULL) {
		resolve->gifts = gift->next;
		content_free(gift->branch.content);
		git__free(gift);
	}

	git_cond_free(&resolve->news);
	git_cond_free(&resolve->work);
	git_mutex_free(&resolve->large);
	git_mutex_free(&resolve->lock);

	if (error)
		return error;
	if (resolve->failed)
		return resolve->failed;
	return git_atomic32_get(&resolve->left_out);
}
