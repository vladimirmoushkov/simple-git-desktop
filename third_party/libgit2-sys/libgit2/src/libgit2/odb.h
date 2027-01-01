/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */
#ifndef INCLUDE_odb_h__
#define INCLUDE_odb_h__

#include "common.h"

#include "git2/odb.h"
#include "git2/odb_backend.h"
#include "git2/oid.h"
#include "git2/types.h"
#include "git2/sys/commit_graph.h"

#include "cache.h"
#include "commit_graph.h"
#include "filter.h"
#include "posix.h"
#include "vector.h"

#define GIT_OBJECTS_DIR "objects/"
#define GIT_OBJECT_DIR_MODE 0777
#define GIT_OBJECT_FILE_MODE 0444

#define GIT_ODB_DEFAULT_LOOSE_PRIORITY 1
#define GIT_ODB_DEFAULT_PACKED_PRIORITY 2

extern bool git_odb__strict_hash_verification;

/* DO NOT EXPORT */
typedef struct {
	void *data;			/**< Raw, decompressed object data. */
	size_t len;			/**< Total number of bytes in data. */
	git_object_t type;		/**< Type of this object. */
} git_rawobj;

/* EXPORT */
struct git_odb_object {
	git_cached_obj cached;
	void *buffer;
};

/* EXPORT */
struct git_odb {
	git_refcount rc;
	git_mutex lock;  /* protects backends */
	git_odb_options options;
	git_vector backends;
	size_t backends_added; /* Simple Git Desktop: grows with the list */
	git_cache own_cache;
	git_commit_graph *cgraph;
	unsigned int do_fsync :1;
	unsigned int promisor :1; /* Simple Git Desktop: README.md, patch 57 */
	git_pack_outside *outside; /* Simple Git Desktop: README.md, patch 60 */
	git_odb_new_pack_cb new_pack; /* Simple Git Desktop: README.md, patch 164 */
	void *new_pack_payload;
};

typedef enum {
	GIT_ODB_CAP_FROM_OWNER = -1
} git_odb_cap_t;

/*
 * Set the capabilities for the object database.
 */
int git_odb__set_caps(git_odb *odb, int caps);

/*
 * Add the default loose and packed backends for a database.
 */
int git_odb__add_default_backends(
	git_odb *db, const char *objects_dir,
	bool as_alternates, int alternate_depth);

/*
 * Format the object header such as it would appear in the on-disk object
 */
int git_odb__format_object_header(size_t *out_len, char *hdr, size_t hdr_size, git_object_size_t obj_len, git_object_t obj_type);

/**
 * Generate a GIT_EMISMATCH error for the ODB.
 */
int git_odb__error_mismatch(
	const git_oid *expected, const git_oid *actual);

/*
 * Generate a GIT_ENOTFOUND error for the ODB.
 */
int git_odb__error_notfound(
	const char *message, const git_oid *oid, size_t oid_len);

/*
 * Generate a GIT_EAMBIGUOUS error for the ODB.
 */
int git_odb__error_ambiguous(const char *message);

/*
 * Ensure that the given object id is of the expected type; returns
 * GIT_EINVALID and sets an error message if it is not.
 */
int git_odb__check_oid_type(git_oid_t expected, const git_oid *id);

/*
 * Attempt to read object header or just return whole object if it could
 * not be read.
 */
int git_odb__read_header_or_object(
	git_odb_object **out, size_t *len_p, git_object_t *type_p,
	git_odb *db, const git_oid *id);

/*
 * Attempt to get the ODB's commit-graph file. This object is still owned by
 * the ODB. If the repository does not contain a commit-graph, it will return
 * GIT_ENOTFOUND.
 */
int git_odb__get_commit_graph_file(git_commit_graph_file **out, git_odb *odb);

/*
 * Simple Git Desktop: where a pack has an object, as `git_odb_read` would find
 * it. The pack stays open until `git_mwindow_put_pack`. GIT_ENOTFOUND when it
 * is in none.
 */
struct git_pack_entry;
int git_odb__find_packed(struct git_pack_entry *out, git_odb *db, const git_oid *id);

/* Simple Git Desktop: called by a read after it let go of the lock (for tests) */
extern void (*git_odb__on_read_without_lock)(git_odb *db);

/* Simple Git Desktop: whether it is libgit2's own for loose objects. Nothing of that one changes once it is made. */
bool git_odb_backend_loose__is(const git_odb_backend *backend);

/* Simple Git Desktop: as git_odb_read, but the object isn't put into the cache */
int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id);
int git_odb__read_unchecked(git_odb_object **out, git_odb *db, const git_oid *id);

/*
 * Simple Git Desktop: reads an object of which one copy is damaged: each copy
 * there is, until one has the content of its name.
 */
int git_odb__read_any_copy(git_odb_object **out, git_odb *db, const git_oid *id);

/* Of the backend for packs (odb_pack.c); GIT_PASSTHROUGH for any other. */
int git_odb_backend_pack__find(struct git_pack_entry *out, git_odb_backend *backend, const git_oid *id);
int git_odb_backend_pack__read_nth_copy(git_rawobj *out, git_odb_backend *backend, const git_oid *id, size_t *nth);

/* freshen an entry in the object database */
int git_odb__freshen(git_odb *db, const git_oid *id);

/*
 * Simple Git Desktop: README.md, patch 159. git_odb_write, which also tells whether
 * it has written the object. If not, a file of that name was there and was made
 * young; nobody has looked into it.
 */
int git_odb__write_told(
	int *is_written,
	git_oid *oid,
	git_odb *db,
	const void *data,
	size_t len,
	git_object_t type);

/* fully free the object; internal method, DO NOT EXPORT */
void git_odb_object__free(void *object);

/* SHA256 support */

int git_odb__backend_loose(
	git_odb_backend **out,
	const char *objects_dir,
	git_odb_backend_loose_options *opts);

#endif
