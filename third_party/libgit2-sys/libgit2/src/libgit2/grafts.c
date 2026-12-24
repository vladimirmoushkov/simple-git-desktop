/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "grafts.h"

#include "futils.h"
#include "oid.h"
#include "oidarray.h"
#include "parse.h"
#include "hashmap_oid.h"

GIT_HASHMAP_OID_SETUP(git_grafts_oidmap, git_commit_graft *);

struct git_grafts {
	/* Map of `git_commit_graft`s */
	git_grafts_oidmap commits;

	/* Type of object IDs */
	git_oid_t oid_type;

	/* File backing the graft. NULL if it's an in-memory graft */
	char *path;
	unsigned char path_checksum[GIT_HASH_SHA256_SIZE];

	/* The file is `shallow`, which has rules of its own */
	bool shallow;
};

int git_grafts_new(git_grafts **out, git_oid_t oid_type)
{
	git_grafts *grafts;

	GIT_ASSERT_ARG(out && oid_type);

	grafts = git__calloc(1, sizeof(*grafts));
	GIT_ERROR_CHECK_ALLOC(grafts);

	grafts->oid_type = oid_type;

	*out = grafts;
	return 0;
}

int git_grafts_open(
	git_grafts **out,
	const char *path,
	git_oid_t oid_type)
{
	git_grafts *grafts = NULL;
	int error;

	GIT_ASSERT_ARG(out && path && oid_type);

	if ((error = git_grafts_new(&grafts, oid_type)) < 0)
		goto error;

	grafts->path = git__strdup(path);
	GIT_ERROR_CHECK_ALLOC(grafts->path);
	grafts->shallow = !git__suffixcmp(path, "/shallow");

	if ((error = git_grafts_refresh(grafts)) < 0)
		goto error;

	*out = grafts;

error:
	if (error < 0)
		git_grafts_free(grafts);

	return error;
}

int git_grafts_open_or_refresh(
	git_grafts **out,
	const char *path,
	git_oid_t oid_type)
{
	GIT_ASSERT_ARG(out && path && oid_type);

	return *out ? git_grafts_refresh(*out) : git_grafts_open(out, path, oid_type);
}

void git_grafts_free(git_grafts *grafts)
{
	if (!grafts)
		return;
	git__free(grafts->path);
	git_grafts_clear(grafts);
	git_grafts_oidmap_dispose(&grafts->commits);
	git__free(grafts);
}

void git_grafts_clear(git_grafts *grafts)
{
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
	git_commit_graft *graft;

	if (!grafts)
		return;

	while (git_grafts_oidmap_iterate(&iter, NULL, &graft, &grafts->commits) == 0) {
		git__free(graft->parents.ptr);
		git__free(graft);
	}

	git_grafts_oidmap_clear(&grafts->commits);
}

int git_grafts_refresh(git_grafts *grafts)
{
	git_str contents = GIT_STR_INIT;
	int error, updated = 0;

	GIT_ASSERT_ARG(grafts);

	if (!grafts->path)
		return 0;

	if ((error = git_futils_readbuffer_updated(&contents, grafts->path,
				grafts->path_checksum, &updated)) < 0) {

		if (error == GIT_ENOTFOUND) {
			git_grafts_clear(grafts);
			error = 0;
		}

		goto cleanup;
	}

	if (!updated) {
		goto cleanup;
	}

	if ((error = git_grafts_parse(grafts, contents.ptr, contents.size)) < 0)
		goto cleanup;

cleanup:
	git_str_dispose(&contents);
	return error;
}

/*
 * Simple Git Desktop: the lines mean what they mean to Git. In `shallow` a line
 * begins with an id, and what follows it does not matter. In `info/grafts` one
 * space or tab stands between the ids, the first line for a commit counts, and
 * comments, empty lines and bad ones do not.
 * See third_party/libgit2-sys/README.md, patch 56.
 */
int git_grafts_parse(git_grafts *grafts, const char *buf, size_t len)
{
	git_array_oid_t parents = GIT_ARRAY_INIT;
	size_t hexsize = git_oid_hexsize(grafts->oid_type), number = 0;
	const char *line, *eol, *next, *at, *end = buf + len;
	int error = 0;

	git_grafts_clear(grafts);

	for (line = buf; !error && line < end; line = next) {
		git_oid oid, *parent;
		bool good;

		number++;
		eol = memchr(line, '\n', end - line);
		next = eol ? eol + 1 : end;
		eol = eol ? eol : end;
		at = line + hexsize;

		if (!grafts->shallow) {
			while (eol > line && git__isspace(eol[-1]))
				eol--;
			if (eol == line || *line == '#')
				continue;
		}

		good = (size_t)(eol - line) >= hexsize &&
			!git_oid_from_prefix(&oid, line, hexsize, grafts->oid_type);

		if (grafts->shallow && !good) {
			git_error_set(GIT_ERROR_GRAFTS, "line %" PRIuZ
				" of %s does not begin with the id of a commit",
				number, grafts->path);
			error = -1;
			break;
		}

		git_array_clear(parents);
		while (!grafts->shallow && good && at < eol) {
			good = git__isspace(*at) && (size_t)(eol - at) > hexsize;
			if (good && (parent = git_array_alloc(parents)) == NULL)
				error = -1;
			good = good && !error && !git_oid_from_prefix(
				parent, at + 1, hexsize, grafts->oid_type);
			at += hexsize + 1;
		}

		if (good && !git_grafts_oidmap_contains(&grafts->commits, &oid))
			error = git_grafts_add(grafts, &oid, parents);
	}

	/* (a file that was not taken is read again) */
	if (error)
		memset(grafts->path_checksum, 0, sizeof(grafts->path_checksum));

	git_array_clear(parents);
	return error;
}

int git_grafts_add(git_grafts *grafts, const git_oid *oid, git_array_oid_t parents)
{
	git_commit_graft *graft;
	git_oid *parent_oid;
	int error;
	size_t i;

	GIT_ASSERT_ARG(grafts && oid);

	graft = git__calloc(1, sizeof(*graft));
	GIT_ERROR_CHECK_ALLOC(graft);

	git_array_init_to_size(graft->parents, git_array_size(parents));
	git_array_foreach(parents, i, parent_oid) {
		git_oid *id = git_array_alloc(graft->parents);
		GIT_ERROR_CHECK_ALLOC(id);

		git_oid_cpy(id, parent_oid);
	}
	git_oid_cpy(&graft->oid, oid);

	if ((error = git_grafts_remove(grafts, &graft->oid)) < 0 && error != GIT_ENOTFOUND)
		goto cleanup;

	if ((error = git_grafts_oidmap_put(&grafts->commits, &graft->oid, graft)) < 0)
		goto cleanup;

	return 0;

cleanup:
	git_array_clear(graft->parents);
	git__free(graft);
	return error;
}

int git_grafts_remove(git_grafts *grafts, const git_oid *oid)
{
	git_commit_graft *graft;
	int error;

	GIT_ASSERT_ARG(grafts && oid);

	if (git_grafts_oidmap_get(&graft, &grafts->commits, oid) != 0)
		return GIT_ENOTFOUND;

	if ((error = git_grafts_oidmap_remove(&grafts->commits, oid)) < 0)
		return error;

	git__free(graft->parents.ptr);
	git__free(graft);

	return 0;
}

int git_grafts_get(git_commit_graft **out, git_grafts *grafts, const git_oid *oid)
{
	GIT_ASSERT_ARG(out && grafts && oid);
	return git_grafts_oidmap_get(out, &grafts->commits, oid);
}

int git_grafts_oids(git_oid **out, size_t *out_len, git_grafts *grafts)
{
	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
	git_array_oid_t array = GIT_ARRAY_INIT;
	const git_oid *oid;
	size_t existing;

	GIT_ASSERT_ARG(out && grafts);

	if ((existing = git_grafts_oidmap_size(&grafts->commits)) > 0)
		git_array_init_to_size(array, existing);

	while (git_grafts_oidmap_iterate(&iter, &oid, NULL, &grafts->commits) == 0) {
		git_oid *cpy = git_array_alloc(array);
		GIT_ERROR_CHECK_ALLOC(cpy);
		git_oid_cpy(cpy, oid);
	}

	*out = array.ptr;
	*out_len = array.size;

	return 0;
}

size_t git_grafts_size(git_grafts *grafts)
{
	return git_grafts_oidmap_size(&grafts->commits);
}
