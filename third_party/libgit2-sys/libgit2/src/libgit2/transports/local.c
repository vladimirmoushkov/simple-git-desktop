/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "common.h"

#include "pack-objects.h"
#include "refs.h"
#include "refdb.h"
#include "posix.h"
#include "fs_path.h"
#include "repository.h"
#include "odb.h"
#include "push.h"
#include "remote.h"
#include "proxy.h"
#include "hashmap_oid.h"
#include "oidarray.h"
#include "pool.h"
#include "rand.h"
#include "tree.h"
#include "streams/socket.h"

#include "git2/types.h"
#include "git2/net.h"
#include "git2/repository.h"
#include "git2/object.h"
#include "git2/tag.h"
#include "git2/transport.h"
#include "git2/revwalk.h"
#include "git2/odb_backend.h"
#include "git2/pack.h"
#include "git2/commit.h"
#include "git2/revparse.h"
#include "git2/sys/refdb_backend.h"
#include "git2/sys/remote.h"
#include "git2/sys/transport.h"

typedef struct {
	git_transport parent;
	git_remote *owner;
	char *url;
	int direction;
	git_atomic32 cancelled;
	git_repository *repo;
	git_remote_connect_options connect_opts;
	git_vector refs;
	unsigned connected : 1,
		have_refs : 1;
	/* Simple Git Desktop: README.md, patch 115. Where a push changed the list
	 * since it was read; NULL while it was not. */
	char *renew_from;
	git_oid_t oid_type;
	/* Simple Git Desktop: README.md, patch 38 */
	git_array_oid_t shallow_roots;
} transport_local;

static void free_head(git_remote_head *head)
{
	git__free(head->name);
	git__free(head->symref_target);
	git__free(head);
}

static void free_heads(git_vector *heads)
{
	git_remote_head *head;
	size_t i;

	git_vector_foreach(heads, i, head)
		free_head(head);

	git_vector_dispose(heads);
}

static int insert_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target)
{
	git_remote_head *head = git__calloc(1, sizeof(git_remote_head));
	int error = -1;

	GIT_ERROR_CHECK_ALLOC(head);
	git_oid_cpy(&head->oid, id);

	if ((head->name = git__strdup(name)) == NULL ||
	    (symref_target && (head->symref_target = git__strdup(symref_target)) == NULL) ||
	    (error = git_vector_insert(&t->refs, head)) < 0)
		free_head(head);

	return error;
}

/*
 * Simple Git Desktop: README.md, patch 79. What can't be read is in the list,
 * with an id of zeros: it is not the same as what is not there.
 */
static int insert_unreadable(transport_local *t, const char *name)
{
	git_oid none;

	git_oid_clear(&none, t->oid_type);
	return insert_head(t, name, &none, NULL);
}

/* Simple Git Desktop: README.md, patch 72 */
static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target);

/* A reference is followed through this many names at most, its own included. */
#define MAX_NAMES 5

/*
 * Simple Git Desktop: README.md, patch 82. Where `name` leads: GIT_ENOTFOUND
 * when that is nowhere (no such reference, a name that can't be one, a circle,
 * too many names). What can't be read on the way is another error.
 */
static int follow(git_reference **out, git_repository *repo, const char *name)
{
	git_reference *ref, *next;
	int error, names;

	if ((error = git_reference_lookup(&ref, repo, name)) < 0)
		return error;

	for (names = 1; git_reference_type(ref) == GIT_REFERENCE_SYMBOLIC; names++) {
		if (names == MAX_NAMES) {
			git_reference_free(ref);
			return GIT_ENOTFOUND;
		}

		error = git_reference_lookup(&next, repo, git_reference_symbolic_target(ref));
		git_reference_free(ref);

		if (error < 0)
			return error == GIT_EINVALIDSPEC ? GIT_ENOTFOUND : error;
		ref = next;
	}

	*out = ref;
	return 0;
}

static int add_ref(transport_local *t, const char *name)
{
	git_reference *ref, *end;
	bool symbolic;
	int error;

	if ((error = git_reference_lookup(&ref, t->repo, name)) < 0)
		return error;

	symbolic = git_reference_type(ref) == GIT_REFERENCE_SYMBOLIC;
	git_reference_free(ref);

	if ((error = follow(&end, t->repo, name)) < 0) {
		/* What leads nowhere is not in the list, HEAD of an empty
		 * repository for one. */
		if (symbolic && error == GIT_ENOTFOUND) {
			git_error_clear();
			return 0;
		}
		return error;
	}

	error = add_head(t, name, git_reference_target(end),
		symbolic ? git_reference_name(end) : NULL);

	git_reference_free(end);
	return error;
}

static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target)
{
	const char peeled[] = "^{}";
	git_object *obj = NULL, *target = NULL;
	git_str buf = GIT_STR_INIT;
	int error;

	/* (all is read before the first line of it is in the list) */
	if ((error = git_object_lookup(&obj, t->repo, id, GIT_OBJECT_ANY)) < 0)
		return error;

	/* An annotated tag has a second line with what it leads to, unless
	 * we're mocking git-receive-pack */
	if (git_object_type(obj) == GIT_OBJECT_TAG &&
	    t->direction == GIT_DIRECTION_FETCH &&
	    ((error = git_tag_peel(&target, (git_tag *)obj)) < 0 ||
	     (error = git_str_join(&buf, 0, name, peeled)) < 0))
		goto done;

	if ((error = insert_head(t, name, id, symref_target)) == 0 && target)
		error = insert_head(t, buf.ptr, git_object_id(target), NULL);

done:
	git_str_dispose(&buf);
	git_object_free(obj);
	git_object_free(target);

	return error;
}

static int reference_name_cmp(const void *a, const void *b)
{
	return strcmp(git_reference_name(a), git_reference_name(b));
}

/*
 * The value is the iterator's where a look-up by name would give the same.
 * All else is looked up, for its answer or its error: what leads to another
 * name, a name that is not valid, and what the iterator marks.
 */
static int add_value(transport_local *t, const git_reference *ref)
{
	const char *name = git_reference_name(ref);
	int valid = 0;

#ifdef GIT_I18N_ICONV
	/* (a look-up by name can take the other spelling of an accent) */
	if (git_fs_path_has_non_ascii(name, strlen(name)))
		return add_ref(t, name);
#endif

	if (git_reference_type(ref) == GIT_REFERENCE_DIRECT &&
	    !ref->by_name) {
		if (git_reference_name_is_valid(&valid, name) < 0)
			return -1;
		if (valid)
			return add_head(t, name, git_reference_target(ref), NULL);
	}

	return add_ref(t, name);
}

/* Simple Git Desktop: README.md, patch 79 */
static int add_listed(transport_local *t, const git_reference *ref)
{
	const char *name = git_reference_name(ref);
	bool folder = git__suffixcmp(name, "/") == 0;
	git_reference *again = NULL;
	int error, tries;

	if (folder)
		return t->direction == GIT_DIRECTION_FETCH ?
			insert_unreadable(t, name) : 0;

	error = add_value(t, ref);

	/* Deleted since the files were listed? A packed one that the look-up
	 * misses is there, and one can be written again meanwhile: that one is
	 * read, and only what stays unreadable is told as such. */
	for (tries = 0; error == GIT_ENOTFOUND && tries < 10 && ref->by_name &&
	     git_reference_type(ref) == GIT_REFERENCE_DIRECT &&
	     git_oid_is_zero(git_reference_target(ref)); tries++) {
		if (git_reference_lookup(&again, t->repo, name) == GIT_ENOTFOUND) {
			git_error_clear();
			return 0;
		}
		git_reference_free(again);
		error = add_value(t, ref);
	}

	if (error == 0)
		return 0;

	/* (nothing is pushed beside what can't be read) */
	if (t->direction != GIT_DIRECTION_FETCH)
		return error;

	git_error_clear();
	return insert_unreadable(t, name);
}

/* A HEAD that can't be read is no repository; what it leads to can be broken. */
static int add_remote_head(transport_local *t)
{
	git_reference *head;
	int error;

	if ((error = add_ref(t, GIT_HEAD_REF)) == 0)
		return 0;

	if ((error = git_reference_lookup(&head, t->repo, GIT_HEAD_REF)) < 0)
		return error;

	git_reference_free(head);
	git_error_clear();
	return insert_unreadable(t, GIT_HEAD_REF);
}

static int store_refs(transport_local *t)
{
	git_vector listed = GIT_VECTOR_INIT;
	git_reference_iterator *iter = NULL;
	git_reference *ref;
	size_t i;
	int error;

	GIT_ASSERT_ARG(t);

	/* Simple Git Desktop: README.md, patch 123. What cannot be read is told. */
	if ((error = git_vector_init(&listed, 8, reference_name_cmp)) < 0 ||
	    (error = git_reference__iterator_readable(&iter, t->repo, NULL)) < 0)
		goto done;

	iter->tell_unreadable = 1;

	while ((error = git_reference_next(&ref, iter)) == 0) {
		if ((error = git_vector_insert(&listed, ref)) < 0) {
			git_reference_free(ref);
			goto done;
		}
	}
	if (error != GIT_ITEROVER)
		goto done;

	/* Clear all heads we might have fetched in a previous connect */
	free_heads(&t->refs);

	git_vector_sort(&listed);

	/* Add HEAD iff direction is fetch */
	if (t->direction == GIT_DIRECTION_FETCH &&
	    (error = add_remote_head(t)) < 0)
		goto done;

	git_vector_foreach(&listed, i, ref) {
		if ((error = add_listed(t, ref)) < 0)
			goto done;
	}

	t->have_refs = 1;
	error = 0;

done:
	git_reference_iterator_free(iter);
	git_vector_foreach(&listed, i, ref)
		git_reference_free(ref);
	git_vector_dispose(&listed);

	if (error < 0) {
		free_heads(&t->refs);
		return -1;
	}
	return 0;
}

static int open_folder(git_repository **out, const char *url)
{
	git_str path = GIT_STR_INIT;
	int error;

	/* 'url' may be a url or path; convert to a path */
	if ((error = git_fs_path_from_url_or_path(&path, url)) == 0)
		error = git_repository__open_target(out, git_str_cstr(&path));

	git_str_dispose(&path);
	return error;
}

/*
 * Simple Git Desktop: README.md, patch 115. A push does not list the references
 * again, whoever asks for them after it does. The list is the old one until the
 * new one is whole, and nobody is given the old one.
 */
static int renew_refs(transport_local *t)
{
	git_repository *before = t->repo;
	git_vector old = t->refs;
	int error;

	if (!t->renew_from)
		return 0;
	if ((error = open_folder(&t->repo, t->renew_from)) < 0) {
		t->repo = before;
		return error;
	}

	memset(&t->refs, 0, sizeof(t->refs));
	if ((error = store_refs(t)) < 0) {
		t->refs = old;
		git_repository_free(t->repo);
		t->repo = before;
		return error;
	}

	/* (a transport that was closed has no repository) */
	if (t->connected)
		git_repository_free(before);
	else {
		git_repository_free(t->repo);
		t->repo = before;
	}
	free_heads(&old);
	git__free(t->renew_from);
	t->renew_from = NULL;
	return 0;
}

/*
 * Try to open the url as a git directory. The direction doesn't
 * matter in this case because we're calculating the heads ourselves.
 */
static int local_connect(
	git_transport *transport,
	const char *url,
	int direction,
	const git_remote_connect_options *connect_opts)
{
	git_repository *repo;
	int error;
	transport_local *t = (transport_local *)transport;
	const char *path;
	git_oid *roots = NULL;
	size_t i, roots_len = 0;
	git_str buf = GIT_STR_INIT;

	if (t->connected)
		return 0;

	if (git_remote_connect_options_normalize(&t->connect_opts, t->owner->repo, connect_opts) < 0)
		return -1;

	free_heads(&t->refs);
	git__free(t->renew_from);
	t->renew_from = NULL;

	t->url = git__strdup(url);
	GIT_ERROR_CHECK_ALLOC(t->url);
	t->direction = direction;

	/* 'url' may be a url or path; convert to a path */
	if ((error = git_fs_path_from_url_or_path(&buf, url)) < 0) {
		git_str_dispose(&buf);
		return error;
	}
	path = git_str_cstr(&buf);

	/* Simple Git Desktop: README.md, patch 130. A folder on another computer
	 * needs no entry in safe.directory to be fetched from, and none by the letter
	 * of a connected drive to be pushed to, as with Git. */
	if (direction == GIT_DIRECTION_FETCH)
		error = git_repository__open_source(&repo, path);
	else
		error = git_repository__open_target(&repo, path);

	git_str_dispose(&buf);

	if (error < 0)
		return -1;

	t->repo = repo;
	t->oid_type = repo->oid_type;

	if (store_refs(t) < 0)
		return -1;

	/* until something is downloaded: where the history begins there */
	git_array_clear(t->shallow_roots);
	error = git_repository__shallow_roots(&roots, &roots_len, repo);
	for (i = 0; !error && i < roots_len; i++)
		error = git_oidarray__add(&t->shallow_roots, &roots[i]);
	git__free(roots);

	if (error < 0)
		return -1;

	t->connected = 1;

	return 0;
}

static int local_set_connect_opts(
	git_transport *transport,
	const git_remote_connect_options *connect_opts)
{
	transport_local *t = (transport_local *)transport;

	if (!t->connected) {
		git_error_set(GIT_ERROR_NET, "cannot reconfigure a transport that is not connected");
		return -1;
	}

	return git_remote_connect_options_normalize(&t->connect_opts, t->owner->repo, connect_opts);
}

static int local_capabilities(unsigned int *capabilities, git_transport *transport)
{
	GIT_UNUSED(transport);

	*capabilities = GIT_REMOTE_CAPABILITY_TIP_OID |
	                GIT_REMOTE_CAPABILITY_REACHABLE_OID;
	return 0;
}

static int local_oid_type(git_oid_t *out, git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	*out = t->oid_type;

	return 0;
}

static int local_ls(const git_remote_head ***out, size_t *size, git_transport *transport)
{
	transport_local *t = (transport_local *)transport;
	int error;

	if (!t->have_refs) {
		git_error_set(GIT_ERROR_NET, "the transport has not yet loaded the refs");
		return -1;
	}

	if ((error = renew_refs(t)) < 0)
		return error;

	*out = (const git_remote_head **)t->refs.contents;
	*size = t->refs.length;

	return 0;
}

static int local_negotiate_fetch(
	git_transport *transport,
	git_repository *repo,
	const git_fetch_negotiation *wants)
{
	GIT_UNUSED(transport);
	GIT_UNUSED(repo);

	if (wants->depth) {
		git_error_set(GIT_ERROR_NET, "shallow fetch is not supported by the local transport");
		return GIT_ENOTSUPPORTED;
	}

	/*
	 * Simple Git Desktop: README.md, patch 61. Upstream looked up every
	 * name the remote has in the receiving repository here, for `loid`,
	 * which nothing reads after a fetch (the smart transports leave it
	 * empty).
	 */
	return 0;
}

static int local_shallow_roots(
	git_oidarray *out,
	git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	/* (the caller frees them) */
	git_oidarray__from_array(out, &t->shallow_roots);
	git_array_init(t->shallow_roots);

	return 0;
}

/*
 * Simple Git Desktop: README.md, patch 87. The reference gets its value, or goes,
 * only when it still is what the push was told of (`roid`, zeros: there was none).
 * That is compared under the reference's lock: GIT_EMODIFIED, or GIT_ENOTFOUND
 * when it is gone.
 */
static int local_push_update_remote_ref(
	git_repository *remote_repo,
	const char *lref,
	const char *rref,
	const git_oid *loid,
	const git_oid *roid)
{
	git_reference *ref = NULL, *end = NULL;
	git_refdb *refdb;
	int error;

	/* Create or update: a symbolic reference stays, and the one that it
	 * leads to is written. */
	if (lref[0] != '\0') {
		error = follow(&end, remote_repo, rref);

		if (!error || error == GIT_ENOTFOUND || error == GIT_EINVALIDSPEC)
			error = git_reference_create_matching(NULL, remote_repo,
				end ? git_reference_name(end) : rref, loid, true, roid,
				"push"); /* (README.md, patch 129) */

		git_reference_free(end);
		return error;
	}

	/* Delete */
	if ((error = git_reference_lookup(&ref, remote_repo, rref)) < 0)
		return error == GIT_ENOTFOUND && git_oid_is_zero(roid) ? 0 : error;

	if (git_reference_type(ref) != GIT_REFERENCE_SYMBOLIC) {
		if (!(error = git_repository_refdb__weakptr(&refdb, remote_repo)))
			error = git_refdb_delete(refdb, rref, roid, NULL);
	} else if (!(error = follow(&end, remote_repo, rref))) {
		error = git_oid_equal(git_reference_target(end), roid) ?
			git_reference_delete(ref) : GIT_EMODIFIED;
	}

	git_reference_free(end);
	git_reference_free(ref);
	return error;
}

static int transfer_to_push_transfer(const git_indexer_progress *stats, void *payload)
{
	const git_remote_callbacks *cbs = payload;
	int error;

	/* Simple Git Desktop: a cancel is also noticed after the last object, while deltas are resolved (README.md, patch 31) */
	if ((error = git_server_wait__check(0, 0)) < 0 || !cbs || !cbs->push_transfer_progress)
		return error;

	return cbs->push_transfer_progress(stats->received_objects, stats->total_objects, stats->received_bytes,
					   cbs->payload);
}

/* Simple Git Desktop: README.md, patch 84 */
static git_folder_push_cb folder_push_callback = NULL;

void git_folder_push_set_callback(git_folder_push_cb callback)
{
	folder_push_callback = callback;
}

static int folder_push_ask(int what, git_folder_push *push)
{
	if (!folder_push_callback || folder_push_callback(what, push) == 0)
		return 0;

	git_error_set(GIT_ERROR_REFERENCE, "what was pushed could not be checked");
	return GIT_EUSER;
}

/* What is pushed, while it is not yet the folder's. */
typedef struct {
	git_str objects;  /* the folder's own */
	git_str incoming; /* below it; empty: not made */
	git_pack_outside *outside;
	const char *name; /* of the pack */
	const char **names;
	const char **ids;
	char *hex;
	int *verdicts;
} incoming_push;

#define INCOMING_PUSH_INIT { GIT_STR_INIT, GIT_STR_INIT }

/* Named as Git's own, so that `git gc` takes away what a killed push leaves. */
static int make_incoming(incoming_push *in)
{
	static const char letters[] =
		"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
	git_str path = GIT_STR_INIT;
	uint64_t random;
	int tries, i;

	for (tries = 0; tries < 100; tries++) {
		random = git_rand_next();

		git_str_clear(&path);
		git_str_joinpath(&path, in->objects.ptr, "tmp_objdir-incoming-");
		for (i = 0; i < 6; i++, random /= 62)
			git_str_putc(&path, letters[random % 62]);

		if (git_str_oom(&path))
			return -1;

		if (p_mkdir(path.ptr, 0700) == 0) {
			git_str_swap(&in->incoming, &path);
			git_str_dispose(&path);

			if (git_str_joinpath(&path, in->incoming.ptr, "pack") < 0)
				return -1;
			if (p_mkdir(path.ptr, 0777) == 0) {
				git_str_dispose(&path);
				return 0;
			}
			break;
		}

		if (errno != EEXIST)
			break;
	}

	git_error_set(GIT_ERROR_OS, "failed to make the folder '%s'", path.ptr);
	git_str_dispose(&path);
	return -1;
}

static int store_incoming(incoming_push *in, git_push *push, git_remote_callbacks *cbs)
{
	git_odb *odb = push->pb->odb;
	git_str packs = GIT_STR_INIT;
	int error;

	if ((error = make_incoming(in)) < 0 ||
	    (error = git_str_joinpath(&packs, in->incoming.ptr, "pack")) < 0 ||
	    (error = git_pack_outside_new(&in->outside, odb)) < 0)
		goto done;

	git_odb_set_pack_outside(odb, in->outside);
	error = git_packbuilder_write(push->pb, packs.ptr, 0, transfer_to_push_transfer, (void *) cbs);
	git_odb_set_pack_outside(odb, NULL);

	in->name = push->pb->pack_name;

done:
	git_str_dispose(&packs);
	return error;
}

static bool same_content(const char *one, const char *other)
{
	char ours[4096], theirs[4096];
	git_file a = p_open(one, O_RDONLY), b = p_open(other, O_RDONLY);
	ssize_t read = -1;
	bool same = a >= 0 && b >= 0;

	while (same && (read = p_read(a, ours, sizeof(ours))) > 0) {
		ssize_t got = 0, more = 0;

		while (got < read && (more = p_read(b, theirs + got, read - got)) > 0)
			got += more;
		same = got == read && memcmp(ours, theirs, read) == 0;
	}

	same = same && read == 0 && p_read(b, theirs, 1) == 0;

	if (a >= 0)
		p_close(a);
	if (b >= 0)
		p_close(b);
	return same;
}

/* The pack before its index: others see it with the index. */
static int put_in_place(incoming_push *in, git_repository *repo)
{
	static const char *const ends[] = { "pack", "idx" };
	git_str from = GIT_STR_INIT, to = GIT_STR_INIT, pack = GIT_STR_INIT;
	int error = 0, how, setting = 0;
	size_t i;

	for (i = 0; i < ARRAY_SIZE(ends); i++) {
		bool there;

		git_str_clear(&from);
		git_str_clear(&to);

		if ((error = git_str_printf(&from, "%s/pack/pack-%s.%s", in->incoming.ptr, in->name, ends[i])) < 0 ||
		    (error = git_str_printf(&to, "%s/pack/pack-%s.%s", in->objects.ptr, in->name, ends[i])) < 0)
			goto done;

		/* (the name is made of the content) */
		there = git_fs_path_exists(to.ptr);
		if (there && same_content(from.ptr, to.ptr))
			continue;

		if (p_rename(from.ptr, to.ptr) < 0) {
			git_error_set(GIT_ERROR_OS, "failed to rename the pack to '%s'", to.ptr);
			error = -1;
			goto done;
		}

		if (i == 0 && !there && (error = git_str_puts(&pack, to.ptr)) < 0)
			goto done;
	}

	if (git_repository__configmap_lookup(&setting, repo, GIT_CONFIGMAP_FSYNCOBJECTFILES) < 0) {
		git_error_clear();
		setting = 0;
	}

	how = p_fsync_wanted(P_FSYNC_PACK, setting ? P_FSYNC_HOW_LIBGIT2 : 0);
	if (how & P_FSYNC_HOW_FOLDER)
		error = git_futils_fsync_parent(to.ptr);

	git_str_clear(&pack);

done:
	/* a pack without its index */
	if (error < 0 && pack.size)
		p_unlink(pack.ptr);

	git_str_dispose(&from);
	git_str_dispose(&to);
	git_str_dispose(&pack);
	return error;
}

/* Which new values can be given: all has to be there that they lead to. */
static int check_incoming(incoming_push *in, git_push *push, git_repository *repo)
{
	git_folder_push told = { 0 };
	size_t i, *places, hexsize = git_oid_hexsize(repo->oid_type) + 1;
	size_t count = push->specs.length;
	bool good = false, deletes = false;
	push_spec *spec;
	int error = 0, *verdicts;

	in->verdicts = git__calloc(count + 1, sizeof(int));
	in->names = git__calloc(count + 1, sizeof(char *));
	in->ids = git__calloc(count + 1, sizeof(char *));
	in->hex = git__calloc(count + 1, hexsize);
	places = git__calloc(count + 1, sizeof(size_t));
	verdicts = git__calloc(count + 1, sizeof(int));

	if (!in->verdicts || !in->names || !in->ids || !in->hex || !places || !verdicts) {
		error = -1;
		goto done;
	}

	git_vector_foreach(&push->specs, i, spec) {
		char *hex = in->hex + told.count * hexsize;

		if (spec->refspec.src[0] == '\0') {
			deletes = true;
			continue;
		}

		git_oid_tostr(hex, hexsize, &spec->loid);
		in->names[told.count] = spec->refspec.dst;
		in->ids[told.count] = hex;
		places[told.count++] = i;
	}

	if (told.count) {
		told.folder = git_repository_commondir(repo);
		told.incoming = in->incoming.size ? in->incoming.ptr : NULL;
		told.outside = in->outside;
		told.names = in->names;
		told.ids = in->ids;
		told.verdicts = verdicts;

		if ((error = folder_push_ask(GIT_FOLDER_PUSH_CHECK, &told)) < 0)
			goto done;

		/* Simple Git Desktop: README.md, patch 129 */
		if (told.who_name && told.who_email &&
		    (error = git_repository_set_ident(repo, told.who_name, told.who_email)) < 0)
			goto done;
	}

	for (i = 0; i < told.count; i++) {
		in->verdicts[places[i]] = verdicts[i];
		good = good || verdicts[i] == GIT_FOLDER_PUSH_GOOD;
	}

	if (good && in->incoming.size && (error = put_in_place(in, repo)) < 0)
		goto done;

	if (good || deletes)
		error = folder_push_ask(GIT_FOLDER_PUSH_WRITES, NULL);

done:
	git__free(places);
	git__free(verdicts);
	return error;
}

static void free_incoming(incoming_push *in)
{
	git_error *last;

	if (in->incoming.size) {
		git_error_save(&last);
		git_futils_rmdir_r(in->incoming.ptr, NULL, GIT_RMDIR_REMOVE_FILES);
		git_error_restore(last);
	}

	git_pack_outside_free(in->outside);
	git__free(in->names);
	git__free(in->ids);
	git__free(in->hex);
	git__free(in->verdicts);
	git_str_dispose(&in->incoming);
	git_str_dispose(&in->objects);
}

static int local_push(
	git_transport *transport,
	git_push *push)
{
	transport_local *t = (transport_local *)transport;
	git_remote_callbacks *cbs = &t->connect_opts.callbacks;
	git_repository *remote_repo = NULL;
	push_spec *spec;
	const char *path;
	git_str buf = GIT_STR_INIT;
	incoming_push in = INCOMING_PUSH_INIT;
	int error;
	size_t j;

	/* 'push->remote->url' may be a url or path; convert to a path */
	if ((error = git_fs_path_from_url_or_path(&buf, push->remote->url)) < 0) {
		git_str_dispose(&buf);
		return error;
	}
	path = git_str_cstr(&buf);

	error = git_repository__open_target(&remote_repo, path);

	git_str_dispose(&buf);

	if (error < 0)
		return error;

	/* We don't currently support pushing locally to non-bare repos. Proper
	   non-bare repo push support would require checking configs to see if
	   we should override the default 'don't let this happen' behavior.

	   Note that this is only an issue when pushing to the current branch,
	   but we forbid all pushes just in case */
	if (!remote_repo->is_bare) {
		error = GIT_EBAREREPO;
		git_error_set(GIT_ERROR_INVALID, "local push doesn't (yet) support pushing to non-bare repos.");
		goto on_error;
	}

	/* Simple Git Desktop: README.md, patch 84. The pack becomes the folder's
	 * when a new value was found good; before that no reference changes. */
	if ((error = git_repository__item_path(&in.objects, remote_repo, GIT_REPOSITORY_ITEM_OBJECTS)) < 0 ||
	    (git_packbuilder_object_count(push->pb) > 0 &&
	     (error = store_incoming(&in, push, cbs)) < 0) ||
	    (error = check_incoming(&in, push, remote_repo)) < 0)
		goto on_error;

	push->unpack_ok = 1;

	/* Simple Git Desktop: README.md, patch 115. From here on the list is old. */
	if (push->specs.length && !t->renew_from &&
	    (t->renew_from = git__strdup(t->url)) == NULL) {
		error = -1;
		goto on_error;
	}

	git_vector_foreach(&push->specs, j, spec) {
		push_status *status;
		const git_error *last;
		char *ref = spec->refspec.dst;

		status = git__calloc(1, sizeof(push_status));
		if (!status)
			goto on_error;

		status->ref = git__strdup(ref);
		if (!status->ref) {
			git_push_status_free(status);
			goto on_error;
		}

		/* Simple Git Desktop: README.md, patch 84. In Git's words. */
		if (in.verdicts[j] != GIT_FOLDER_PUSH_GOOD) {
			status->msg = git__strdup(in.verdicts[j] == GIT_FOLDER_PUSH_SHALLOW ?
				"shallow update not allowed" : "missing necessary objects");
			error = status->msg ? 0 : -1;
		} else
			error = local_push_update_remote_ref(remote_repo, spec->refspec.src, spec->refspec.dst,
				&spec->loid, &spec->roid);

		switch (error) {
			case GIT_OK:
				break;
			case GIT_EINVALIDSPEC:
				status->msg = git__strdup("funny refname");
				break;
			case GIT_ENOTFOUND:
				status->msg = git__strdup("reference does not exist");
				break;
			case GIT_EMODIFIED:
				status->msg = git__strdup(git_oid_is_zero(&spec->roid) ?
					"reference already exists" : "incorrect old value provided");
				break;
			default:
				last = git_error_last();

				if (last->klass != GIT_ERROR_NONE)
					status->msg = git__strdup(last->message);
				else
					status->msg = git__strdup("Unspecified error encountered");
				break;
		}

		/* failed to allocate memory for a status message */
		if (error < 0 && !status->msg) {
			git_push_status_free(status);
			goto on_error;
		}

		/* failed to insert the ref update status */
		if ((error = git_vector_insert(&push->status, status)) < 0) {
			git_push_status_free(status);
			goto on_error;
		}
	}

	/* The callbacks were for this push. (They are gone also when a setting
	 * can't be read then, and the references have moved: no error.) */
	if (push->specs.length &&
	    git_remote_connect_options_normalize(&t->connect_opts, t->owner->repo, NULL) < 0)
		git_error_clear();

	error = 0;

on_error:
	free_incoming(&in);
	git_repository_free(remote_repo);

	return error;
}

typedef struct foreach_data {
	git_indexer_progress *stats;
	git_indexer_progress_cb progress_cb;
	void *progress_payload;
	git_odb_writepack *writepack;
} foreach_data;

static int foreach_cb(void *buf, size_t len, void *payload)
{
	foreach_data *data = (foreach_data*)payload;

	data->stats->received_bytes += len;
	return data->writepack->append(data->writepack, buf, len, data->stats);
}

static const char *counting_objects_fmt = "Counting objects %d\r";
static const char *compressing_objects_fmt = "Compressing objects: %.0f%% (%d/%d)";

static int local_counting(int stage, unsigned int current, unsigned int total, void *payload)
{
	git_str progress_info = GIT_STR_INIT;
	transport_local *t = payload;
	int error;

	if (!t->connect_opts.callbacks.sideband_progress)
		return 0;

	if (stage == GIT_PACKBUILDER_ADDING_OBJECTS) {
		git_str_printf(&progress_info, counting_objects_fmt, current);
	} else if (stage == GIT_PACKBUILDER_DELTAFICATION) {
		float perc = (((float) current) / total) * 100;
		git_str_printf(&progress_info, compressing_objects_fmt, perc, current, total);
		if (current == total)
			git_str_printf(&progress_info, ", done\n");
		else
			git_str_putc(&progress_info, '\r');

	}

	if (git_str_oom(&progress_info))
		return -1;

	if (progress_info.size > INT_MAX) {
		git_error_set(GIT_ERROR_NET, "remote sent overly large progress data");
		git_str_dispose(&progress_info);
		return -1;
	}


	error = t->connect_opts.callbacks.sideband_progress(
		progress_info.ptr,
		(int)progress_info.size,
		t->connect_opts.callbacks.payload);

	git_str_dispose(&progress_info);
	return error;
}

static int foreach_reference_cb(git_reference *reference, void *payload)
{
	git_revwalk *walk = (git_revwalk *)payload;
	int error;

	if (git_reference_type(reference) != GIT_REFERENCE_DIRECT) {
		git_reference_free(reference);
		return 0;
	}

	error = git_revwalk_hide(walk, git_reference_target(reference));
	/* The reference is in the local repository, so the target may not
	 * exist on the remote.  It also may not be a commit. */
	/* (Simple Git Desktop: README.md, patch 81) */
	if (error == GIT_ENOTFOUND || error == GIT_EINVALIDSPEC ||
	    error == GIT_EPEEL) {
		git_error_clear();
		error = 0;
	}

	git_reference_free(reference);

	return error;
}

/*
 * A fetch between two repositories of which one or both are shallow. The
 * revision walk knows nothing of that: it takes every ancestor of what the
 * receiver has for there, and does not say where the history begins.
 */

GIT_HASHSET_SETUP(oidset, const git_oid *, git_hashmap_oid_hashcode, git_oid_equal);

typedef struct {
	git_repository *from, *to;
	git_packbuilder *pack;
	git_pool pool;
	/* the commits of the receiver, and the trees and blobs of those that
	 * what is sent goes on from */
	oidset has;
	oidset has_objects;
	oidset sent;
	git_array_oid_t todo;
} shallow_fetch;

/* 1 when it is new in the set */
static int shallow_add(shallow_fetch *f, oidset *set, const git_oid *id)
{
	git_oid *kept;

	if (oidset_contains(set, id))
		return 0;

	kept = git_pool_malloc(&f->pool, 1);
	GIT_ERROR_CHECK_ALLOC(kept);
	git_oid_cpy(kept, id);

	return oidset_add(set, kept) < 0 ? -1 : 1;
}

static int shallow_push(git_array_oid_t *todo, const git_oid *id)
{
	git_oid *next = git_array_alloc(*todo);
	GIT_ERROR_CHECK_ALLOC(next);
	git_oid_cpy(next, id);
	return 0;
}

/* Simple Git Desktop: README.md, patch 105. A tree that is looked through. */
struct shallow_open {
	git_tree *tree;
	size_t next;
};

typedef git_array_t(struct shallow_open) shallow_trees;

/* Puts the tree on the list, unless it was looked through before. */
static int shallow_open(shallow_trees *open, shallow_fetch *f, const git_oid *id, bool send)
{
	struct shallow_open *last;
	git_tree *tree;
	int error;

	if (send && oidset_contains(&f->has_objects, id))
		return 0;
	if ((error = shallow_add(f, send ? &f->sent : &f->has_objects, id)) <= 0)
		return error;
	if ((error = git_tree__check_depth(open->size)) < 0 ||
	    (error = git_tree_lookup(&tree, send ? f->from : f->to, id)) < 0)
		return error;

	if ((last = git_array_alloc(*open)) == NULL) {
		git_tree_free(tree);
		return -1;
	}
	last->tree = tree;
	last->next = 0;

	return send ? git_packbuilder_insert(f->pack, id, NULL) : 0;
}

/* The tree and everything in it: into `has_objects`, or into the pack. */
static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
{
	shallow_trees open = GIT_ARRAY_INIT;
	struct shallow_open *at;
	int error = shallow_open(&open, f, id, send);

	while (error >= 0 && (at = git_array_last(open)) != NULL) {
		const git_tree_entry *entry = git_tree_entry_byindex(at->tree, at->next);
		const git_oid *entry_id;

		if (!entry) {
			git_tree_free(at->tree);
			open.size--;
			continue;
		}
		at->next++;
		entry_id = git_tree_entry_id(entry);

		switch (git_tree_entry_type(entry)) {
		case GIT_OBJECT_TREE:
			error = shallow_open(&open, f, entry_id, send);
			break;
		case GIT_OBJECT_BLOB:
			if (!send)
				error = shallow_add(f, &f->has_objects, entry_id);
			else if (!oidset_contains(&f->has_objects, entry_id) &&
			         (error = shallow_add(f, &f->sent, entry_id)) > 0)
				error = git_packbuilder_insert(f->pack, entry_id,
					git_tree_entry_name(entry));
			break;
		default: /* a submodule's commit is not here */
			break;
		}
	}

	while ((at = git_array_pop(open)) != NULL)
		git_tree_free(at->tree);
	git_array_clear(open);
	return error < 0 ? error : 0;
}

/* The commit `id` leads to; a tag on the way is sent, too. */
static int shallow_want(shallow_fetch *f, const git_oid *id)
{
	git_object *object = NULL, *target = NULL;
	int error;

	if ((error = git_object_lookup(&object, f->from, id, GIT_OBJECT_ANY)) < 0)
		return error;

	while (git_object_type(object) == GIT_OBJECT_TAG) {
		if ((error = git_packbuilder_insert(f->pack, git_object_id(object), NULL)) < 0 ||
		    (error = git_tag_target(&target, (git_tag *)object)) < 0)
			goto done;
		git_object_free(object);
		object = target;
	}

	if (git_object_type(object) == GIT_OBJECT_COMMIT)
		error = shallow_push(&f->todo, git_object_id(object));
	else
		error = git_packbuilder_insert_recur(f->pack, git_object_id(object), NULL);

done:
	git_object_free(object);
	return error;
}

/*
 * Simple Git Desktop: README.md, patch 123. What the receiver has, as far as it
 * can be read: what is not known to be there comes once more. `callback` frees
 * the reference.
 */
static int foreach_readable(
	git_repository *repo, git_reference_foreach_cb callback, void *payload)
{
	git_reference_iterator *iter;
	git_reference *ref;
	int error;

	if ((error = git_reference__iterator_readable(&iter, repo, NULL)) < 0)
		return error;

	while ((error = git_reference_next(&ref, iter)) == 0) {
		if ((error = callback(ref, payload)) != 0)
			break;
	}

	git_reference_iterator_free(iter);
	return error == GIT_ITEROVER ? 0 : error;
}

static int shallow_have(git_reference *reference, void *payload)
{
	shallow_fetch *f = payload;
	git_object *object = NULL;
	int error = 0;

	/* (a reference that leads to no commit has nothing to go on from) */
	if (git_reference_type(reference) == GIT_REFERENCE_DIRECT &&
	    git_reference_peel(&object, reference, GIT_OBJECT_COMMIT) == 0)
		error = shallow_push(&f->todo, git_object_id(object));
	else
		git_error_clear();

	git_object_free(object);
	git_reference_free(reference);
	return error;
}

static int shallow_insert(
	transport_local *t,
	git_repository *repo,
	git_packbuilder *pack,
	const git_oid *from_roots,
	size_t from_roots_len)
{
	shallow_fetch f = { t->repo, repo, pack };
	const git_fetch_negotiation *wants = &t->owner->nego;
	git_commit *commit = NULL;
	git_oid *next, id;
	unsigned int parent;
	size_t i;
	int error;

	if ((error = git_pool_init(&f.pool, sizeof(git_oid))) < 0)
		return error;

	/* what the receiver has, as far as its own list goes */
	if ((error = foreach_readable(repo, shallow_have, &f)) < 0)
		goto done;

	while ((next = git_array_pop(f.todo)) != NULL) {
		git_oid_cpy(&id, next);

		if ((error = shallow_add(&f, &f.has, &id)) < 0)
			goto done;
		if (!error)
			continue;
		/* (a damaged history is not the fetch's to judge) */
		if (git_commit_lookup(&commit, repo, &id) < 0) {
			git_error_clear();
			continue;
		}
		for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
			if ((error = shallow_push(&f.todo, git_commit_parent_id(commit, parent))) < 0)
				goto done;
		}
		git_commit_free(commit);
		commit = NULL;
	}

	/* first the commits to send, so that what they go on from is known */
	for (i = 0; i < wants->refs_len; i++) {
		if (!wants->refs[i]->local &&
		    (error = shallow_want(&f, &wants->refs[i]->oid)) < 0)
			goto done;
	}

	for (i = 0; i < f.todo.size; i++) {
		git_oid_cpy(&id, &f.todo.ptr[i]);

		if (oidset_contains(&f.has, &id)) {
			if ((error = git_commit_lookup(&commit, repo, &id)) < 0 ||
			    (error = shallow_tree(&f, git_commit_tree_id(commit), false)) < 0)
				goto done;
		} else {
			if ((error = shallow_add(&f, &f.sent, &id)) < 0)
				goto done;
			if (!error)
				continue;
			if ((error = git_packbuilder_insert(pack, &id, NULL)) < 0 ||
			    (error = git_commit_lookup(&commit, t->repo, &id)) < 0)
				goto done;
			for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
				if ((error = shallow_push(&f.todo, git_commit_parent_id(commit, parent))) < 0)
					goto done;
			}
		}
		git_commit_free(commit);
		commit = NULL;
	}

	for (i = 0; i < f.todo.size; i++) {
		if (oidset_contains(&f.has, &f.todo.ptr[i]))
			continue;
		if ((error = git_commit_lookup(&commit, t->repo, &f.todo.ptr[i])) < 0 ||
		    (error = shallow_tree(&f, git_commit_tree_id(commit), true)) < 0)
			goto done;
		git_commit_free(commit);
		commit = NULL;
	}

	/*
	 * Where the sender's history begins, the receiver's does now. Git takes
	 * that over for a clone only; a fetch that needs it is rejected.
	 */
	for (i = 0; i < from_roots_len; i++) {
		if (!oidset_contains(&f.sent, &from_roots[i]))
			continue;

		/* Simple Git Desktop: README.md, patch 88. Also when no reference
		 * is here: HEAD can be detached. */
		if (!t->owner->take_cuts) {
			git_error_set(GIT_ERROR_NET,
				"the remote is a shallow repository, and its history "
				"begins after what is here: shallow update not allowed");
			error = GIT_ENOTSUPPORTED;
			goto done;
		}
		git_oid_cpy(&id, &from_roots[i]);
		if ((error = git_oidarray__add(&t->shallow_roots, &id)) < 0)
			goto done;
	}

	error = 0;

done:
	git_commit_free(commit);
	git_array_clear(f.todo);
	oidset_dispose(&f.has);
	oidset_dispose(&f.has_objects);
	oidset_dispose(&f.sent);
	git_pool_clear(&f.pool);
	return error;
}

/*
 * Simple Git Desktop: README.md, patch 61. The fetch sends what is wanted, not
 * all the remote has: the tags on the way, and the history of the commit they
 * lead to. A commit that is here already is walked from, too: what it leads to
 * may be missing here, and where it is not, the receiver's references end the
 * walk.
 */
static int insert_wanted(
		git_packbuilder *pack,
		git_revwalk *walk,
		git_repository *repo,
		const git_remote_head *head)
{
	git_object *object = NULL, *target;
	int error;

	if ((error = git_object_lookup(&object, repo, &head->oid, GIT_OBJECT_ANY)) < 0)
		return error;

	while (git_object_type(object) == GIT_OBJECT_TAG) {
		if ((!head->local &&
		     (error = git_packbuilder_insert(pack, git_object_id(object), head->name)) < 0) ||
		    (error = git_tag_target(&target, (git_tag *)object)) < 0)
			goto done;

		git_object_free(object);
		object = target;
	}

	if (git_object_type(object) == GIT_OBJECT_COMMIT)
		error = git_revwalk_push(walk, git_object_id(object));
	else if (!head->local)
		error = git_packbuilder_insert_recur(pack, git_object_id(object), head->name);

done:
	git_object_free(object);
	return error;
}

/*
 * Simple Git Desktop: README.md, patch 98. What is to be sent goes into a new
 * pack. `unchecked`: nobody looks yet whether the content of a folder is that of
 * its name. Whoever makes the pack does, and the receiver, who names each object
 * by its content. An error can come from such a folder; the caller lists again
 * then, and the error names it.
 */
static int list_wanted(
		git_packbuilder **out,
		transport_local *t,
		git_repository *repo,
		bool unchecked)
{
	const git_fetch_negotiation *wants = &t->owner->nego;
	git_revwalk *walk = NULL;
	size_t i;
	int error;

	git_packbuilder_free(*out);
	*out = NULL;

	if ((error = git_revwalk_new(&walk, t->repo)) < 0)
		goto done;

	git_revwalk_sorting(walk, GIT_SORT_TIME);

	if ((error = git_packbuilder_new(out, t->repo)) < 0)
		goto done;

	git_packbuilder_set_callbacks(*out, local_counting, t);
	(*out)->list_unchecked = unchecked;
	(*out)->list_any_copy = true;

	for (i = 0; i < wants->refs_len; i++) {
		if ((error = insert_wanted(*out, walk, t->repo, wants->refs[i])) < 0)
			goto done;
	}

	if ((error = foreach_readable(repo, foreach_reference_cb, walk)) == 0)
		error = git_packbuilder_insert_walk(*out, walk);

done:
	git_revwalk_free(walk);
	return error;
}

static int local_download_pack(
		git_transport *transport,
		git_repository *repo,
		git_indexer_progress *stats)
{
	transport_local *t = (transport_local*)transport;
	size_t i;
	int error = -1;
	git_packbuilder *pack = NULL;
	git_odb_writepack *writepack = NULL;
	git_odb *odb = NULL;
	git_str progress_info = GIT_STR_INIT;
	foreach_data data = {0};
	git_oid *from_roots = NULL, *to_roots = NULL;
	size_t from_roots_len = 0, to_roots_len = 0;

	/* the list the receiver has stays, whatever comes */
	git_array_clear(t->shallow_roots);
	if ((error = git_repository__shallow_roots(&from_roots, &from_roots_len, t->repo)) < 0 ||
	    (error = git_repository__shallow_roots(&to_roots, &to_roots_len, repo)) < 0)
		goto cleanup;
	for (i = 0; i < to_roots_len; i++) {
		if ((error = git_oidarray__add(&t->shallow_roots, &to_roots[i])) < 0)
			goto cleanup;
	}

	stats->total_objects = 0;
	stats->indexed_objects = 0;
	stats->received_objects = 0;
	stats->received_bytes = 0;

	if (from_roots_len || to_roots_len) {
		if ((error = git_packbuilder_new(&pack, t->repo)) < 0)
			goto cleanup;

		git_packbuilder_set_callbacks(pack, local_counting, t);

		if ((error = shallow_insert(t, repo, pack, from_roots, from_roots_len)) < 0)
			goto cleanup;
		goto counted;
	}

	if ((error = list_wanted(&pack, t, repo, true)) < 0 && error != GIT_EUSER)
		error = list_wanted(&pack, t, repo, false);
	if (error)
		goto cleanup;

counted:
	if (t->connect_opts.callbacks.sideband_progress) {
		if ((error = git_str_printf(
				&progress_info,
				counting_objects_fmt,
				git_packbuilder_object_count(pack))) < 0 ||
		    (error = t->connect_opts.callbacks.sideband_progress(
				progress_info.ptr,
				(int)progress_info.size,
				t->connect_opts.callbacks.payload)) < 0)
			goto cleanup;
	}

	/* Walk the objects, building a packfile */
	if ((error = git_repository_odb__weakptr(&odb, repo)) < 0)
		goto cleanup;

	/* One last one with the newline */
	if (t->connect_opts.callbacks.sideband_progress) {
		git_str_clear(&progress_info);

		if ((error = git_str_printf(
				&progress_info,
				counting_objects_fmt,
				git_packbuilder_object_count(pack))) < 0 ||
		    (error = git_str_putc(&progress_info, '\n')) < 0 ||
		    (error = t->connect_opts.callbacks.sideband_progress(
				progress_info.ptr,
				(int)progress_info.size,
				t->connect_opts.callbacks.payload)) < 0)
			goto cleanup;
	}

	if ((error = git_odb_write_pack(
			&writepack,
			odb,
			t->connect_opts.callbacks.transfer_progress,
			t->connect_opts.callbacks.payload)) < 0)
		goto cleanup;

	/* Write the data to the ODB */
	data.stats = stats;
	data.progress_cb = t->connect_opts.callbacks.transfer_progress;
	data.progress_payload = t->connect_opts.callbacks.payload;
	data.writepack = writepack;

	/* autodetect */
	git_packbuilder_set_threads(pack, 0);

	if ((error = git_packbuilder_foreach(pack, foreach_cb, &data)) != 0)
		goto cleanup;

	error = writepack->commit(writepack, stats);

cleanup:
	if (writepack) writepack->free(writepack);
	git_str_dispose(&progress_info);
	git_packbuilder_free(pack);
	git__free(from_roots);
	git__free(to_roots);
	return error;
}

static int local_is_connected(git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	return t->connected;
}

static void local_cancel(git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	git_atomic32_set(&t->cancelled, 1);
}

static int local_close(git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	t->connected = 0;

	if (t->repo) {
		git_repository_free(t->repo);
		t->repo = NULL;
	}

	if (t->url) {
		git__free(t->url);
		t->url = NULL;
	}

	return 0;
}

static void local_free(git_transport *transport)
{
	transport_local *t = (transport_local *)transport;

	free_heads(&t->refs);
	git__free(t->renew_from);

	/* Close the transport, if it's still open. */
	local_close(transport);

	git_array_clear(t->shallow_roots);

	/* Free the transport */
	git__free(t);
}

/**************
 * Public API *
 **************/

int git_transport_local(git_transport **out, git_remote *owner, void *param)
{
	int error;
	transport_local *t;

	GIT_UNUSED(param);

	t = git__calloc(1, sizeof(transport_local));
	GIT_ERROR_CHECK_ALLOC(t);

	t->parent.version = GIT_TRANSPORT_VERSION;
	t->parent.connect = local_connect;
	t->parent.set_connect_opts = local_set_connect_opts;
	t->parent.capabilities = local_capabilities;
	t->parent.oid_type = local_oid_type;
	t->parent.negotiate_fetch = local_negotiate_fetch;
	t->parent.shallow_roots = local_shallow_roots;
	t->parent.download_pack = local_download_pack;
	t->parent.push = local_push;
	t->parent.close = local_close;
	t->parent.free = local_free;
	t->parent.ls = local_ls;
	t->parent.is_connected = local_is_connected;
	t->parent.cancel = local_cancel;

	if ((error = git_vector_init(&t->refs, 0, NULL)) < 0) {
		git__free(t);
		return error;
	}

	t->owner = owner;

	*out = (git_transport *) t;

	return 0;
}
