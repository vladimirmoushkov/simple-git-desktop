/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "tree-cache.h"

#include "pool.h"
#include "tree.h"

static git_tree_cache *find_child(
	const git_tree_cache *tree, const char *path, const char *end)
{
	size_t i, dirlen = end ? (size_t)(end - path) : strlen(path);

	for (i = 0; i < tree->children_count; ++i) {
		git_tree_cache *child = tree->children[i];

		if (child->namelen == dirlen && !memcmp(path, child->name, dirlen))
			return child;
	}

	return NULL;
}

void git_tree_cache_invalidate_path(git_tree_cache *tree, const char *path)
{
	const char *ptr = path, *end;

	if (tree == NULL)
		return;

	tree->entry_count = -1;

	while (ptr != NULL) {
		end = strchr(ptr, '/');

		if (end == NULL) /* End of path */
			break;

		tree = find_child(tree, ptr, end);
		if (tree == NULL) /* We don't have that tree */
			return;

		tree->entry_count = -1;
		ptr = end + 1;
	}
}

const git_tree_cache *git_tree_cache_get(const git_tree_cache *tree, const char *path)
{
	const char *ptr = path, *end;

	if (tree == NULL) {
		return NULL;
	}

	while (1) {
		end = strchr(ptr, '/');

		tree = find_child(tree, ptr, end);
		if (tree == NULL) /* Can't find it */
			return NULL;

		if (end == NULL || *end + 1 == '\0')
			return tree;

		ptr = end + 1;
	}
}

/*
 * Simple Git Desktop: README.md, patch 105. A folder that is open, and the next one
 * in it. A list of them and not a call for each: how much stack a thread has differs.
 */
struct open_node {
	git_tree_cache *node;
	size_t next;
};

typedef git_array_t(struct open_node) open_nodes;

static int open_node(open_nodes *open, git_tree_cache *node)
{
	struct open_node *last = git_array_alloc(*open);
	GIT_ERROR_CHECK_ALLOC(last);

	last->node = node;
	last->next = 0;
	return 0;
}

/* Where the next node goes; NULL when there is none. */
static git_tree_cache **next_node(open_nodes *open)
{
	struct open_node *last;

	while ((last = git_array_last(*open)) != NULL) {
		if (last->next < last->node->children_count) {
			last->next++;
			return &last->node->children[last->next - 1];
		}
		open->size--;
	}

	return NULL;
}

/* One node, with room for those in it. */
static int read_node(
	git_tree_cache **out,
	const char **buffer_in,
	const char *buffer_end,
	git_oid_t oid_type,
	git_pool *pool)
{
	git_tree_cache *tree = NULL;
	const char *name_start, *buffer;
	size_t oid_size = git_oid_size(oid_type);
	int count;

	buffer = name_start = *buffer_in;

	if ((buffer = memchr(buffer, '\0', buffer_end - buffer)) == NULL)
		goto corrupted;

	if (++buffer >= buffer_end)
		goto corrupted;

	if (git_tree_cache_new(&tree, name_start, oid_type, pool) < 0)
		return -1;

	/* Blank-terminated ASCII decimal number of entries in this tree */
	if (git__strntol32(&count, buffer, buffer_end - buffer, &buffer, 10) < 0)
		goto corrupted;

	tree->entry_count = count;

	if (*buffer != ' ' || ++buffer >= buffer_end)
		goto corrupted;

	 /* Number of children of the tree, newline-terminated */
	if (git__strntol32(&count, buffer, buffer_end - buffer, &buffer, 10) < 0 || count < 0)
		goto corrupted;

	tree->children_count = count;

	if (*buffer != '\n' || ++buffer > buffer_end)
		goto corrupted;

	/* The OID is only there if it's not invalidated */
	if (tree->entry_count >= 0) {
		/* 160-bit SHA-1 for this tree and it's children */
		if (buffer + oid_size > buffer_end)
			goto corrupted;

		git_oid_from_raw(&tree->oid, (const unsigned char *)buffer, oid_type);
		buffer += oid_size;
	}

	if (tree->children_count > 0) {
		size_t bufsize;

		GIT_ERROR_CHECK_ALLOC_MULTIPLY(&bufsize, tree->children_count, sizeof(git_tree_cache*));

		tree->children = git_pool_malloc(pool, bufsize);
		GIT_ERROR_CHECK_ALLOC(tree->children);

		memset(tree->children, 0x0, bufsize);
	}

	*buffer_in = buffer;
	*out = tree;
	return 0;

 corrupted:
	git_error_set(GIT_ERROR_INDEX, "corrupted TREE extension in index");
	return -1;
}

/* Simple Git Desktop: README.md, patch 99. GIT_ITEROVER for one that is deeper than a tree is read. */
static int read_nodes(
	git_tree_cache **out,
	const char **buffer,
	const char *buffer_end,
	git_oid_t oid_type,
	git_pool *pool)
{
	git_tree_cache *root = NULL, **next = &root;
	open_nodes open = GIT_ARRAY_INIT;
	int error = 0;

	do {
		if (open.size > GIT_TREE_MAX_DEPTH) {
			error = GIT_ITEROVER;
			break;
		}

		if ((error = read_node(next, buffer, buffer_end, oid_type, pool)) < 0 ||
		    (error = open_node(&open, *next)) < 0)
			break;
	} while ((next = next_node(&open)) != NULL);

	git_array_clear(open);

	if (!error)
		*out = root;
	return error;
}

int git_tree_cache_read(
	git_tree_cache **tree,
	const char *buffer,
	size_t buffer_size,
	git_oid_t oid_type,
	git_pool *pool)
{
	const char *buffer_end = buffer + buffer_size;
	int error = read_nodes(tree, &buffer, buffer_end, oid_type, pool);

	/* (the entries of the index say the same: it is read without the extension) */
	if (error == GIT_ITEROVER) {
		*tree = NULL;
		return 0;
	}

	if (error < 0)
		return -1;

	if (buffer < buffer_end) {
		git_error_set(GIT_ERROR_INDEX, "corrupted TREE extension in index (unexpected trailing data)");
		return -1;
	}

	return 0;
}

/* A folder of a tree, and the node that is made of it. */
struct open_tree {
	git_tree_cache *cache;
	git_tree *tree;
	size_t next_entry, next_child;
};

typedef git_array_t(struct open_tree) open_trees;

/* `tree` belongs to the list, or is freed. */
static int open_tree(open_trees *open, git_tree_cache *cache, git_tree *tree, git_pool *pool)
{
	struct open_tree *last;
	size_t i, nentries, ntrees = 0, alloc_size;

	if (git_tree__check_depth(open->size) < 0 || (last = git_array_alloc(*open)) == NULL) {
		git_tree_free(tree);
		return -1;
	}
	last->cache = cache;
	last->tree = tree;
	last->next_entry = last->next_child = 0;

	git_oid_cpy(&cache->oid, git_tree_id(tree));
	nentries = git_tree_entrycount(tree);

	/*
	 * We make sure we know how many trees we need to allocate for
	 * so we don't have to realloc and change the pointers for the
	 * parents.
	 */
	for (i = 0; i < nentries; i++) {
		if (git_tree_entry_filemode(git_tree_entry_byindex(tree, i)) == GIT_FILEMODE_TREE)
			ntrees++;
	}

	GIT_ERROR_CHECK_ALLOC_MULTIPLY(&alloc_size, ntrees, sizeof(git_tree_cache *));

	cache->children_count = ntrees;
	cache->children = git_pool_mallocz(pool, alloc_size);
	GIT_ERROR_CHECK_ALLOC(cache->children);
	return 0;
}

/* Simple Git Desktop: README.md, patch 105. */
static int read_trees(git_tree_cache *cache, git_tree *root, git_pool *pool)
{
	git_repository *repo = git_tree_owner(root);
	open_trees open = GIT_ARRAY_INIT;
	struct open_tree *at;
	const git_tree_entry *entry;
	git_tree_cache *child;
	git_tree *tree;
	int error;

	if ((error = git_tree_dup(&tree, root)) < 0)
		return error;

	error = open_tree(&open, cache, tree, pool);

	while (!error && (at = git_array_last(open)) != NULL) {
		if (at->next_entry == git_tree_entrycount(at->tree)) {
			child = at->cache;
			git_tree_free(at->tree);
			open.size--;

			if ((at = git_array_last(open)) != NULL)
				at->cache->entry_count += child->entry_count;
			continue;
		}

		entry = git_tree_entry_byindex(at->tree, at->next_entry);
		at->next_entry++;

		if (git_tree_entry_filemode(entry) != GIT_FILEMODE_TREE) {
			at->cache->entry_count++;
			continue;
		}

		if ((error = git_tree_cache_new(&child, git_tree_entry_name(entry), cache->oid_type, pool)) < 0)
			break;

		at->cache->children[at->next_child] = child;
		at->next_child++;

		if ((error = git_tree_lookup(&tree, repo, git_tree_entry_id(entry))) == 0)
			error = open_tree(&open, child, tree, pool);
	}

	while ((at = git_array_pop(open)) != NULL)
		git_tree_free(at->tree);
	git_array_clear(open);
	return error;
}

int git_tree_cache_read_tree(git_tree_cache **out, const git_tree *tree, git_oid_t oid_type, git_pool *pool)
{
	int error;
	git_tree_cache *cache;

	if ((error = git_tree_cache_new(&cache, "", oid_type, pool)) < 0)
		return error;

	if ((error = read_trees(cache, (git_tree *)tree, pool)) < 0)
		return error;

	*out = cache;
	return 0;
}

int git_tree_cache_new(git_tree_cache **out, const char *name, git_oid_t oid_type, git_pool *pool)
{
	size_t name_len, alloc_size;
	git_tree_cache *tree;

	name_len = strlen(name);

	GIT_ERROR_CHECK_ALLOC_ADD3(&alloc_size, sizeof(git_tree_cache), name_len, 1);

	tree = git_pool_malloc(pool, alloc_size);
	GIT_ERROR_CHECK_ALLOC(tree);

	memset(tree, 0x0, sizeof(git_tree_cache));
	/* NUL-terminated tree name */
	tree->oid_type = oid_type;
	tree->namelen = name_len;
	memcpy(tree->name, name, name_len);
	tree->name[name_len] = '\0';

	*out = tree;
	return 0;
}

static void write_node(git_str *out, const git_tree_cache *tree)
{
	git_str_printf(out, "%s%c%"PRIdZ" %"PRIuZ"\n", tree->name, 0, tree->entry_count, tree->children_count);

	if (tree->entry_count != -1)
		git_str_put(out, (char *)&tree->oid.id, git_oid_size(tree->oid_type));
}

int git_tree_cache_write(git_str *out, git_tree_cache *tree)
{
	/* Simple Git Desktop: README.md, patch 105 */
	open_nodes open = GIT_ARRAY_INIT;
	git_tree_cache **next = &tree;
	int error;

	do {
		write_node(out, *next);
		error = open_node(&open, *next);
	} while (!error && (next = next_node(&open)) != NULL);

	git_array_clear(open);

	return error < 0 || git_str_oom(out) ? -1 : 0;
}
