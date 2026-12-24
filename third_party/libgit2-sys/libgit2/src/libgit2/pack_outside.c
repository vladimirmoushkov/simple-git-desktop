/*
 * Simple Git Desktop: README.md, patch 60.
 *
 * The indexer has each object unpacked once, to name it. What a commit, a
 * folder or a tag names is noted here, and struck out when the pack turns out
 * to have it. What is left at the end is outside of the pack: when that is
 * complete, so is all that the pack brought, and nobody has to unpack it again.
 */

#include "pack_outside.h"

#include "hashmap_oid.h"
#include "odb.h"
#include "oid.h"
#include "vector.h"

struct noted {
	git_oid id;
	unsigned char kinds; /* GIT_PACK_OUTSIDE_... */
	uint32_t parents; /* how often it is named as one */
	struct noted *next_free;
};

GIT_HASHMAP_OID_SETUP(outside_map, struct noted *);

#define BLOCK 1024

struct git_pack_outside {
	git_oid_t oid_type;
	outside_map noted;
	git_vector blocks;
	size_t used; /* in the last block */
	struct noted *free;
	git_vector packs; /* their names */
	git_pack_outside_names names; /* of the object at hand */
	unsigned int open :1, /* a pack that did not come to its end */
		unsure :1; /* an object that could not be read here */
};

int git_pack_outside_new(git_pack_outside **out, git_odb *odb)
{
	git_pack_outside *outside;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(odb);

	outside = git__calloc(1, sizeof(*outside));
	GIT_ERROR_CHECK_ALLOC(outside);

	outside->oid_type = odb->options.oid_type;
	*out = outside;
	return 0;
}

void git_pack_outside_free(git_pack_outside *outside)
{
	if (!outside)
		return;

	outside_map_dispose(&outside->noted);
	git_vector_dispose_deep(&outside->blocks);
	git_vector_dispose_deep(&outside->packs);
	git_array_dispose(outside->names.names);
	git__free(outside);
}

static int note(git_pack_outside *outside, const git_oid *id, unsigned char kind)
{
	struct noted *entry, *block;

	if (outside_map_get(&entry, &outside->noted, id) == 0) {
		entry->kinds |= kind;
		entry->parents += kind == GIT_PACK_OUTSIDE_COMMIT;
		return 0;
	}

	if (outside->free) {
		entry = outside->free;
		outside->free = entry->next_free;
	} else {
		if (!outside->blocks.length || outside->used == BLOCK) {
			block = git__calloc(BLOCK, sizeof(*block));
			GIT_ERROR_CHECK_ALLOC(block);

			if (git_vector_insert(&outside->blocks, block) < 0) {
				git__free(block);
				return -1;
			}
			outside->used = 0;
		}

		block = git_vector_last(&outside->blocks);
		entry = &block[outside->used++];
	}

	git_oid_cpy(&entry->id, id);
	entry->kinds = kind;
	entry->parents = kind == GIT_PACK_OUTSIDE_COMMIT;
	return outside_map_put(&outside->noted, &entry->id, entry);
}

static bool fits(unsigned char kinds, git_object_t type)
{
	return (!(kinds & GIT_PACK_OUTSIDE_COMMIT) || type == GIT_OBJECT_COMMIT) &&
		(!(kinds & GIT_PACK_OUTSIDE_TREE) || type == GIT_OBJECT_TREE);
}

static int add_name(git_pack_outside_names *names, const git_oid *id, unsigned char kind)
{
	struct git_pack_outside_name *name = git_array_alloc(names->names);
	GIT_ERROR_CHECK_ALLOC(name);

	git_oid_cpy(&name->id, id);
	name->kind = kind;
	return 0;
}

/* `<word><hex id>\n` at the start of the text; the text goes on behind it */
static bool line(git_oid *id, const char **data, size_t *len, const char *word, git_oid_t oid_type)
{
	size_t start = strlen(word), hex = git_oid_hexsize(oid_type);

	if (*len <= start + hex || memcmp(*data, word, start) != 0 ||
	    (*data)[start + hex] != '\n' ||
	    git_oid_from_prefix(id, *data + start, hex, oid_type) < 0)
		return false;

	*data += start + hex + 1;
	*len -= start + hex + 1;
	return true;
}

struct tree_entry {
	const char *start; /* the mode */
	const char *name;
	const char *id;
	size_t len; /* of all of it */
};

/* The next entry. False: there is none, or `data` is NULL and it is none. */
static bool next_entry(struct tree_entry *entry, const char **data, size_t *len, size_t raw)
{
	const char *space, *zero;

	if (!*data || !*len)
		return false;

	entry->start = *data;
	if ((space = memchr(*data, ' ', *len)) == NULL ||
	    (zero = memchr(space, '\0', *len - (size_t)(space - *data))) == NULL ||
	    *len - (size_t)(zero + 1 - *data) < raw) {
		*data = NULL;
		return false;
	}

	entry->name = space + 1;
	entry->id = zero + 1;
	entry->len = (size_t)(entry->id - entry->start) + raw;
	*data += entry->len;
	*len -= entry->len;
	return true;
}

static bool is_mode(const struct tree_entry *entry, const char *mode)
{
	size_t len = strlen(mode);

	return (size_t)(entry->name - entry->start) == len + 1 &&
		!memcmp(entry->start, mode, len);
}

static int names_of_tree(
	git_pack_outside_names *names,
	git_oid_t oid_type,
	const char *data,
	size_t len,
	const char *base,
	size_t base_len)
{
	size_t raw = git_oid_size(oid_type);
	struct tree_entry entry, old;
	bool has_old = next_entry(&old, &base, &base_len, raw);
	git_oid id;

	while (next_entry(&entry, &data, &len, raw)) {
		/*
		 * Both are in order. Should they not be, or where a folder
		 * and a file sort apart, an entry is noted once more.
		 */
		while (has_old && strcmp(old.name, entry.name) < 0)
			has_old = next_entry(&old, &base, &base_len, raw);

		if (has_old && old.len == entry.len && !memcmp(old.start, entry.start, entry.len))
			continue;

		if (is_mode(&entry, "160000"))
			continue;

		if (git_oid_from_raw(&id, (const unsigned char *)entry.id, oid_type) < 0 ||
		    add_name(names, &id, is_mode(&entry, "40000") || is_mode(&entry, "040000") ?
				GIT_PACK_OUTSIDE_TREE : GIT_PACK_OUTSIDE_ANY) < 0)
			return -1;
	}

	if (!data)
		names->unsure = 1;
	return 0;
}

int git_pack_outside__read(
	git_pack_outside_names *names,
	git_oid_t oid_type,
	git_object_t type,
	const char *data,
	size_t len,
	const char *base,
	size_t base_len)
{
	git_oid name;

	names->names.size = 0;
	names->unsure = 0;

	switch (type) {
	case GIT_OBJECT_COMMIT:
		if (!line(&name, &data, &len, "tree ", oid_type)) {
			names->unsure = 1;
			return 0;
		}

		if (add_name(names, &name, GIT_PACK_OUTSIDE_TREE) < 0)
			return -1;

		while (line(&name, &data, &len, "parent ", oid_type)) {
			if (add_name(names, &name, GIT_PACK_OUTSIDE_COMMIT) < 0)
				return -1;
		}
		return 0;

	case GIT_OBJECT_TREE:
		return len ? names_of_tree(names, oid_type, data, len, base, base_len) : 0;

	case GIT_OBJECT_TAG:
		if (!line(&name, &data, &len, "object ", oid_type)) {
			names->unsure = 1;
			return 0;
		}
		return add_name(names, &name, GIT_PACK_OUTSIDE_ANY);

	default:
		return 0;
	}
}

int git_pack_outside__note(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const git_oid *id,
	git_object_t type,
	const git_pack_outside_names *names)
{
	const struct git_pack_outside_name *name;
	struct git_pack_entry *known;
	struct noted *entry;
	size_t i;

	if (outside_map_get(&entry, &outside->noted, id) == 0 &&
	    fits(entry->kinds, type)) {
		outside_map_remove(&outside->noted, id);
		entry->next_free = outside->free;
		outside->free = entry;
	}

	if (names->unsure)
		outside->unsure = 1;

	for (i = 0; i < names->names.size; i++) {
		name = &names->names.ptr[i];

		/* (one of another kind than it is named for stays noted) */
		if (git_pack_oidmap_get(&known, here, &name->id) == 0 &&
		    fits(name->kind, known->type))
			continue;

		if (note(outside, &name->id, name->kind) < 0)
			return -1;
	}

	return 0;
}

int git_pack_outside__object(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const git_oid *id,
	git_object_t type,
	const char *data,
	size_t len)
{
	if (git_pack_outside__read(&outside->names, outside->oid_type, type, data, len, NULL, 0) < 0)
		return -1;

	return git_pack_outside__note(outside, here, id, type, &outside->names);
}

void git_pack_outside__begin(git_pack_outside *outside)
{
	/* (one that is open already never came to its end) */
	if (outside->open)
		outside->unsure = 1;
	outside->open = 1;
}

int git_pack_outside__end(git_pack_outside *outside, const char *name)
{
	char *copy = git__strdup(name);
	GIT_ERROR_CHECK_ALLOC(copy);

	if (git_vector_insert(&outside->packs, copy) < 0) {
		git__free(copy);
		return -1;
	}

	outside->open = 0;
	return 0;
}

int git_pack_outside_known(const git_pack_outside *outside)
{
	return !outside->open && !outside->unsure;
}

const char *git_pack_outside_pack(const git_pack_outside *outside, size_t n)
{
	return git_vector_get(&outside->packs, n);
}

size_t git_pack_outside_count(git_pack_outside *outside)
{
	return outside_map_size(&outside->noted);
}

int git_pack_outside_foreach(
	git_pack_outside *outside,
	git_pack_outside_cb callback,
	void *payload)
{
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
	struct noted *entry;
	int error;

	while (outside_map_iterate(&iter, NULL, &entry, &outside->noted) == 0) {
		if ((error = callback(&entry->id, entry->kinds, entry->parents, payload)) != 0)
			return error;
	}

	return 0;
}
