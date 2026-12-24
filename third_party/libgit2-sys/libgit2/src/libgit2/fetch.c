/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "fetch.h"

#include "git2/oid.h"
#include "git2/refs.h"
#include "git2/revwalk.h"
#include "git2/transport.h"
#include "git2/sys/remote.h"

#include "oid.h"
#include "remote.h"
#include "commit.h"
#include "odb.h"
#include "refspec.h"
#include "pack.h"
#include "repository.h"
#include "refs.h"
#include "transports/smart.h"

static int maybe_want(git_remote *remote, git_remote_head *head, git_refspec *tagspec, git_remote_autotag_option_t tagopt)
{
	int match = 0, valid;

	if (git_reference_name_is_valid(&valid, head->name) < 0)
		return -1;

	if (!valid)
		return 0;

	if (tagopt == GIT_REMOTE_DOWNLOAD_TAGS_ALL) {
		/*
		 * If tagopt is --tags, always request tags
		 * in addition to the remote's refspecs
		 */
		if (git_refspec_src_matches(tagspec, head->name))
			match = 1;
	}

	if (!match && git_remote__matching_refspec(remote, head->name))
		match = 1;

	if (!match)
		return 0;

	return git_vector_insert(&remote->refs, head);
}

/*
 * Whether a commit the history of a shallow remote begins at is here without
 * its parents, and the history here does not begin there. A fetch that was
 * rejected for that reason leaves its objects (Git's does): the commit of a
 * reference can then be here while what it leads to is not.
 */
static int cut_off(bool *out, git_remote *remote, git_odb *odb)
{
	git_oidarray named = { NULL };
	git_commit *commit;
	unsigned int parent;
	size_t i;
	int error;

	*out = false;

	if ((error = remote->transport->shallow_roots(&named, remote->transport)) < 0)
		return error;

	for (i = 0; !*out && i < named.count; i++) {
		if (!git_odb_exists_ext(odb, &named.ids[i], GIT_ODB_LOOKUP_NO_REFRESH))
			continue;
		/* (where the history begins here, too, it has no parents) */
		if ((error = git_commit_lookup(&commit, remote->repo, &named.ids[i])) < 0)
			break;
		for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
			if (!git_odb_exists_ext(odb, git_commit_parent_id(commit, parent),
				GIT_ODB_LOOKUP_NO_REFRESH))
				*out = true;
		}
		git_commit_free(commit);
	}

	git_oidarray_dispose(&named);
	return error;
}

static int mark_local(git_remote *remote)
{
	git_remote_head *head;
	git_odb *odb;
	size_t i;
	bool refreshed = false, cut = false;

	if (git_repository_odb__weakptr(&odb, remote->repo) < 0 ||
	    cut_off(&cut, remote, odb) < 0)
		return -1;

	git_vector_foreach(&remote->refs, i, head) {
		/* If we have the object, mark it so we don't ask for it.
		   However if we are unshallowing or changing history
		   depth, we need to ask for it even though the head
		   exists locally. The caller says so, too, when an object
		   is here and something that it needs is not. */
		/*
		 * Simple Git Desktop: the first object that is missing makes
		 * the object store look for new packs, as before. The others
		 * do not look again: upstream read the folder of the packs
		 * once for every reference a clone or a fetch is new to.
		 */
		if (remote->nego.depth == GIT_FETCH_DEPTH_FULL && !cut &&
		    !remote->ask_for_all &&
		    git_odb_exists_ext(odb, &head->oid,
			refreshed ? GIT_ODB_LOOKUP_NO_REFRESH : 0)) {
			head->local = 1;
		} else {
			remote->need_pack = 1;
			refreshed = true;
		}
	}

	return 0;
}

static int maybe_want_oid(git_remote *remote, git_refspec *spec)
{
	git_remote_head *oid_head;

	oid_head = git__calloc(1, sizeof(git_remote_head));
	GIT_ERROR_CHECK_ALLOC(oid_head);

	git_oid_from_string(&oid_head->oid, spec->src, remote->repo->oid_type);

	if (spec->dst) {
		oid_head->name = git__strdup(spec->dst);
		GIT_ERROR_CHECK_ALLOC(oid_head->name);
	}

	if (git_vector_insert(&remote->local_heads, oid_head) < 0 ||
	    git_vector_insert(&remote->refs, oid_head) < 0)
		return -1;

	return 0;
}

static int filter_wants(git_remote *remote, const git_fetch_options *opts)
{
	git_remote_head **heads;
	git_refspec tagspec, head, *spec;
	int error = 0;
	size_t i, heads_len;
	unsigned int remote_caps;
	git_remote_autotag_option_t tagopt = remote->download_tags;

	if (opts && opts->download_tags != GIT_REMOTE_DOWNLOAD_TAGS_UNSPECIFIED)
		tagopt = opts->download_tags;

	git_vector_clear(&remote->refs);
	if ((error = git_refspec__parse(&tagspec, GIT_REFSPEC_TAGS, true)) < 0)
		return error;

	/*
	 * The fetch refspec can be NULL, and what this means is that the
	 * user didn't specify one. This is fine, as it means that we're
	 * not interested in any particular branch but just the remote's
	 * HEAD, which will be stored in FETCH_HEAD after the fetch.
	 */
	if (remote->active_refspecs.length == 0) {
		if ((error = git_refspec__parse(&head, "HEAD", true)) < 0)
			goto cleanup;

		error = git_refspec__dwim_one(&remote->active_refspecs, &head, &remote->refs);
		git_refspec__dispose(&head);

		if (error < 0)
			goto cleanup;
	}

	if ((error = git_remote_ls((const git_remote_head ***)&heads, &heads_len, remote)) < 0 ||
	    (error = git_remote_capabilities(&remote_caps, remote)) < 0)
		goto cleanup;

	/* Handle remote heads */
	for (i = 0; i < heads_len; i++) {
		if ((error = maybe_want(remote, heads[i], &tagspec, tagopt)) < 0)
			goto cleanup;
	}

	/* Handle explicitly specified OID specs */
	git_vector_foreach(&remote->active_refspecs, i, spec) {
		if (!git_oid__is_hexstr(spec->src, remote->repo->oid_type))
			continue;


		if ((error = maybe_want_oid(remote, spec)) < 0)
			goto cleanup;
	}

	error = mark_local(remote);

cleanup:
	git_refspec__dispose(&tagspec);

	return error;
}

/*
 * In this first version, we push all our refs in and start sending
 * them out. When we get an ACK we hide that commit and continue
 * traversing until we're done
 */
int git_fetch_negotiate(git_remote *remote, const git_fetch_options *opts)
{
	git_transport *t = remote->transport;
	int error;

	remote->need_pack = 0;

	if (opts) {
		GIT_ASSERT_ARG(opts->depth >= 0);
		remote->nego.depth = opts->depth;
	}

	if ((error = git_remote__ensure_oid_type(remote)) < 0)
		return error;

	if (filter_wants(remote, opts) < 0)
		return -1;

	/* Don't try to negotiate when we don't want anything */
	if (!remote->need_pack)
		return 0;

	/*
	 * Now we have everything set up so we can start tell the
	 * server what we want and what we have.
	 */
	remote->nego.refs = (const git_remote_head * const *)remote->refs.contents;
	remote->nego.refs_len = remote->refs.length;

	if (git_repository__shallow_roots(&remote->nego.shallow_roots,
	                                  &remote->nego.shallow_roots_len,
	                                  remote->repo) < 0)
		return -1;

	error = t->negotiate_fetch(t,
		remote->repo,
		&remote->nego);

	git__free(remote->nego.shallow_roots);

	return error;
}

/*
 * The commits the history begins at now. Without a depth the server was not
 * asked to change them, so what the transport names can only add some (a
 * clone of a shallow repository): the list of the repository stays, and its
 * file is not even written when there is nothing new.
 */
static int write_shallow_roots(git_remote *remote, git_oidarray *named)
{
	git_array_oid_t roots = GIT_ARRAY_INIT;
	git_oidarray all;
	size_t i, before;
	int error;

	if (remote->nego.depth != GIT_FETCH_DEPTH_FULL)
		return git_repository__shallow_roots_write(remote->repo, named);

	if ((error = git_repository__shallow_roots(&roots.ptr, &before, remote->repo)) < 0)
		return error;
	roots.size = roots.asize = before;

	for (i = 0; !error && i < named->count; i++)
		error = git_oidarray__add(&roots, &named->ids[i]);

	if (!error && roots.size > before) {
		git_oidarray__from_array(&all, &roots);
		error = git_repository__shallow_roots_write(remote->repo, &all);
	}

	git_array_clear(roots);
	return error;
}

int git_fetch_download_pack(git_remote *remote)
{
	git_oidarray shallow_roots = { NULL };
	git_transport *t = remote->transport;
	int error;

	if (!remote->need_pack)
		return 0;

	if ((error = t->download_pack(t, remote->repo, &remote->stats)) != 0 ||
	    (error = t->shallow_roots(&shallow_roots, t)) != 0)
		return error;

	error = write_shallow_roots(remote, &shallow_roots);

	git_oidarray_dispose(&shallow_roots);
	return error;
}

int git_fetch_options_init(git_fetch_options *opts, unsigned int version)
{
	GIT_INIT_STRUCTURE_FROM_TEMPLATE(
		opts, version, git_fetch_options, GIT_FETCH_OPTIONS_INIT);
	return 0;
}

#ifndef GIT_DEPRECATE_HARD
int git_fetch_init_options(git_fetch_options *opts, unsigned int version)
{
	return git_fetch_options_init(opts, version);
}
#endif
