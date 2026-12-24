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

static int named(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const git_oid *id,
	unsigned char kind)
{
	struct git_pack_entry *entry;

	/* (one of another kind than it is named for stays noted) */
	if (git_pack_oidmap_get(&entry, here, id) == 0 && fits(kind, entry->type))
		return 0;

	return note(outside, id, kind);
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

static int names_of_tree(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const char *data,
	size_t len)
{
	size_t raw = git_oid_size(outside->oid_type);
	const char *zero;
	git_oid id;
	unsigned char kind;
	bool folder, submodule;

	while (len) {
		folder = (len > 6 && !memcmp(data, "40000 ", 6)) ||
			(len > 7 && !memcmp(data, "040000 ", 7));
		submodule = len > 7 && !memcmp(data, "160000 ", 7);

		if ((zero = memchr(data, '\0', len)) == NULL ||
		    len - (size_t)(zero + 1 - data) < raw) {
			outside->unsure = 1;
			return 0;
		}

		len -= (size_t)(zero + 1 - data) + raw;
		data = zero + 1 + raw;

		if (submodule)
			continue;

		if (git_oid_from_raw(&id, (const unsigned char *)zero + 1, outside->oid_type) < 0)
			return -1;

		kind = folder ? GIT_PACK_OUTSIDE_TREE : GIT_PACK_OUTSIDE_ANY;
		if (named(outside, here, &id, kind) < 0)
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
	struct noted *entry;
	git_oid name;

	if (outside_map_get(&entry, &outside->noted, id) == 0 &&
	    fits(entry->kinds, type)) {
		outside_map_remove(&outside->noted, id);
		entry->next_free = outside->free;
		outside->free = entry;
	}

	switch (type) {
	case GIT_OBJECT_COMMIT:
		if (!line(&name, &data, &len, "tree ", outside->oid_type)) {
			outside->unsure = 1;
			return 0;
		}

		if (named(outside, here, &name, GIT_PACK_OUTSIDE_TREE) < 0)
			return -1;

		while (line(&name, &data, &len, "parent ", outside->oid_type)) {
			if (named(outside, here, &name, GIT_PACK_OUTSIDE_COMMIT) < 0)
				return -1;
		}
		return 0;

	case GIT_OBJECT_TREE:
		return names_of_tree(outside, here, data, len);

	case GIT_OBJECT_TAG:
		if (!line(&name, &data, &len, "object ", outside->oid_type)) {
			outside->unsure = 1;
			return 0;
		}
		return named(outside, here, &name, GIT_PACK_OUTSIDE_ANY);

	default:
		return 0;
	}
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
