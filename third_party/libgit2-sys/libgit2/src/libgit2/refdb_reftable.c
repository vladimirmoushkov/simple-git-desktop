/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "refdb_reftable.h"

#include "array.h"
#include "buf.h"
#include "odb.h"
#include "fs_path.h"
#include "refdb.h"
#include "reflog.h"
#include "signature.h"
#include "wildmatch.h"

#include <git2/object.h>
#include <git2/oid.h>
#include <git2/refdb.h>
#include <git2/refs.h>
#include <git2/sys/refdb_backend.h>
#include <git2/sys/refs.h>

#include <reftable-error.h>
#include <reftable-iterator.h>
#include <reftable-merged.h>
#include <reftable-record.h>
#include <reftable-stack.h>
#include <reftable-table.h>
#include <reftable-writer.h>

typedef enum {
	REFDB_REFTABLE_STACK_MAIN,
	REFDB_REFTABLE_STACK_WORKTREE,
} refdb_reftable_stack_t;

typedef struct {
	struct reftable_stack *stack;
	refdb_reftable_stack_t which;
} refdb_reftable_stack;

typedef struct {
	git_refdb_backend parent;
	git_repository *repo;
	refdb_reftable_stack *stack;
	refdb_reftable_stack *worktree_stack;
	struct reftable_write_options write_opts;
} refdb_reftable;

typedef struct {
	refdb_reftable_stack *stack;
	struct reftable_iterator iter;
	struct reftable_ref_record ref;
	enum {
		STACK_ITER_ADVANCE,
		STACK_ITER_READY,
		STACK_ITER_EXHAUSTED,
	} state;
} refdb_reftable_stack_iterator;

typedef struct {
	git_reference_iterator parent;
	refdb_reftable *backend;
	refdb_reftable_stack_iterator main;
	refdb_reftable_stack_iterator worktree;
	const char *glob;
} refdb_reftable_iterator;

static int refdb_reftable_error(int error, const char *msg)
{
	int class;

	switch ((enum reftable_error) error) {
	case REFTABLE_NOT_EXIST_ERROR:
		class = GIT_ENOTFOUND;
		break;
	case REFTABLE_LOCK_ERROR:
		class = GIT_ELOCKED;
		break;
	case REFTABLE_API_ERROR:
		class = GIT_EINVALID;
		break;
	case REFTABLE_REFNAME_ERROR:
		class = GIT_EINVALIDSPEC;
		break;
	case REFTABLE_OUTDATED_ERROR:
		class = GIT_EMODIFIED;
		break;
	default:
		class = GIT_ERROR;
		break;
	}

	git_error_set(GIT_ERROR_REFERENCE, "%s: %s",
		      msg, reftable_error_str(error));
	return class;
}

static void refdb_reftable_stack_free(void *_stack)
{
	refdb_reftable_stack *stack = _stack;
	if (stack) {
		reftable_stack_destroy(stack->stack);
		git__free(stack);
	}
}

static void refdb_reftable_return_stack(refdb_reftable *backend,
					refdb_reftable_stack *stack)
{
	if (!stack)
		return;

	switch (stack->which) {
	case REFDB_REFTABLE_STACK_WORKTREE:
		if (git_atomic_compare_and_swap(&backend->worktree_stack, NULL, stack) != NULL)
			refdb_reftable_stack_free(stack);
		break;
	case REFDB_REFTABLE_STACK_MAIN:
		if (git_atomic_compare_and_swap(&backend->stack, NULL, stack) != NULL)
			refdb_reftable_stack_free(stack);
		break;
	}
}

/* Simple Git Desktop: whether a file is a table, for refdb_reftable_stack_check. */
static int refdb_reftable_is_table(void *payload, git_str *path)
{
	GIT_UNUSED(payload);
	return git__suffixcmp(path->ptr, ".ref") == 0;
}

/*
 * Simple Git Desktop: whether the list of a store that was read before is gone;
 * then the error says so, as for one that is read first. See
 * third_party/libgit2-sys/README.md, patch 133.
 */
static int refdb_reftable_list_is_gone(const char *parent_directory)
{
	git_str list = GIT_STR_INIT;
	int gone;

	gone = git_str_joinpath(&list, parent_directory, "reftable/tables.list") == 0 &&
		!git_fs_path_exists(list.ptr);
	if (gone) {
		git_str_rtruncate_at_char(&list, '/');
		git_error_set(GIT_ERROR_REFERENCE, "failed loading the reference tables: "
			"'%s/' has tables, but no list of them", list.ptr);
	}
	git_str_dispose(&list);
	return gone;
}

/*
 * Simple Git Desktop: a store that cannot be read is an error, never an empty
 * store and never "this reference does not exist": the caller would go on as if
 * there were no references, and a write would replace the list of tables. See
 * third_party/libgit2-sys/README.md, patch 11.
 */
static int refdb_reftable_stack_check(struct reftable_stack *stack,
				      const char *parent_directory, int error)
{
	git_str path = GIT_STR_INIT;
	struct stat st;

	if (error < 0) {
		/* README.md, patch 133: in words that a person can act on */
		if (error == REFTABLE_LOCK_ERROR) {
			git_error_set(GIT_ERROR_REFERENCE, "failed loading the reference tables: "
				"another program is changing them; try again in a moment");
			return GIT_ELOCKED;
		}
		if (error == REFTABLE_FORMAT_ERROR && refdb_reftable_list_is_gone(parent_directory))
			return GIT_ERROR;
		error = refdb_reftable_error(error, "failed loading the reference tables");
		return error == GIT_ENOTFOUND ? GIT_ERROR : error;
	}

	/* 1 is the first update index there is: no table was loaded */
	if (reftable_stack_next_update_index(stack) > 1)
		return 0;

	if ((error = git_str_joinpath(&path, parent_directory, "reftable/tables.list")) < 0)
		goto out;

	if (p_stat(path.ptr, &st) == 0 && st.st_size > 0) {
		git_error_set(GIT_ERROR_REFERENCE,
			"failed loading the reference tables: '%s' is not empty, but no table was read", path.ptr);
		error = GIT_ERROR;
		goto out;
	}

	/* a list that is gone or empty next to tables was lost */
	if ((error = git_str_joinpath(&path, parent_directory, "reftable")) < 0)
		goto out;
	if (git_fs_path_isdir(path.ptr) &&
	    (error = git_fs_path_direach(&path, 0, refdb_reftable_is_table, NULL)) > 0) {
		git_error_set(GIT_ERROR_REFERENCE,
			"failed loading the reference tables: '%s' has tables, but no list of them", path.ptr);
		error = GIT_ERROR;
	}

out:
	git_str_dispose(&path);
	return error;
}

static int refdb_reftable_stack_for(refdb_reftable_stack **out,
				    refdb_reftable *backend, refdb_reftable_stack_t which)
{
	struct reftable_stack_options options = { 0 };
	refdb_reftable_stack **stack_ptr, *stack;
	const char *parent_directory;
	git_str path = GIT_STR_INIT;
	int error;

	*out = NULL;

	switch (backend->repo->oid_type) {
	case GIT_OID_SHA1:
		options.hash_id = REFTABLE_HASH_SHA1;
		break;
	case GIT_OID_SHA256:
		options.hash_id = REFTABLE_HASH_SHA256;
		break;
	default:
		error = GIT_EINVALID;
		goto out;
	}

	options.suppress_deletions = 1;

	switch (which) {
	case REFDB_REFTABLE_STACK_WORKTREE:
		if (git_repository_is_worktree(backend->repo)) {
			stack_ptr = &backend->worktree_stack;
			parent_directory = backend->repo->gitdir;
			break;
		}

		/*
		 * The worktree stack was requested, but we're not
		 * in a worktree.
		 */

		/* fallthru */
	case REFDB_REFTABLE_STACK_MAIN:
		/*
		 * Simple Git Desktop: the handle goes back to where it was
		 * taken from. Kept as the worktree's, it was never found
		 * again: each look at HEAD opened the store anew. See
		 * third_party/libgit2-sys/README.md, patch 13.
		 */
		which = REFDB_REFTABLE_STACK_MAIN;
		stack_ptr = &backend->stack;
		parent_directory = backend->repo->commondir;
		break;
	default:
		error = -1;
		goto out;
	}

	stack = git_atomic_swap(*stack_ptr, NULL);
	if (stack) {
		error = reftable_stack_reload(stack->stack);
	} else {
		stack = git__calloc(1, sizeof(*stack));
		GIT_ERROR_CHECK_ALLOC(stack);
		stack->which = which;

		if ((error = git_str_joinpath(&path, parent_directory, "reftable")) < 0) {
			refdb_reftable_stack_free(stack);
			goto out;
		}
		error = reftable_new_stack(&stack->stack, path.ptr, &options);
	}

	/*
	 * Simple Git Desktop: a stack that could not be reloaded is freed too
	 * (it leaked, with its tables mapped). See
	 * third_party/libgit2-sys/README.md, patch 11.
	 */
	if ((error = refdb_reftable_stack_check(stack->stack, parent_directory, error)) < 0) {
		refdb_reftable_stack_free(stack);
		goto out;
	}

	*out = stack;
	error = 0;

out:
	git_str_dispose(&path);
	return error;
}

static int refdb_reftable_stack_for_refname(refdb_reftable_stack **out,
					    refdb_reftable *backend,
					    const char *refname)
{
	refdb_reftable_stack_t type = REFDB_REFTABLE_STACK_MAIN;
	if (git_reference__is_per_worktree_ref(refname))
		type = REFDB_REFTABLE_STACK_WORKTREE;
	return refdb_reftable_stack_for(out, backend, type);
}

static int refdb_reftable_reference_from_record(git_reference **out,
						struct reftable_ref_record *record,
						git_oid_t type)
{
	git_reference *ref;
	int error = 0;

	switch (record->value_type) {
	case REFTABLE_REF_SYMREF:
		ref = git_reference__alloc_symbolic(record->refname, record->value.symref);
		break;
	case REFTABLE_REF_VAL1: {
		git_oid oid;
		if ((error = git_oid_from_raw(&oid, record->value.val1, type)) < 0)
			goto out;
		ref = git_reference__alloc(record->refname, &oid, NULL);
		break;
	}
	case REFTABLE_REF_VAL2: {
		git_oid oid, peeled;
		if ((error = git_oid_from_raw(&oid, record->value.val2.value, type)) < 0 ||
		    (error = git_oid_from_raw(&peeled, record->value.val2.target_value, type)) < 0)
			goto out;
		ref = git_reference__alloc(record->refname, &oid, &peeled);
		break;
	}
	default:
		error = -1;
		goto out;
	}

	GIT_ERROR_CHECK_ALLOC(ref);
	*out = ref;
out:
	return error;
}

static int refdb_reftable_check_refname_available(refdb_reftable_stack *stack,
						  const char *old_name,
						  const char *new_name,
						  int force)
{
	struct reftable_ref_record ref = { 0 };
	struct reftable_iterator iter = { 0 };
	struct reftable_merged_table *table;
	git_str buf = GIT_STR_INIT;
	int error;

	/*
	 * Check if the reference itself exists. If so, we only allow the
	 * update when forcing it.
	 */
	if ((error = reftable_stack_read_ref(stack->stack, new_name, &ref)) < 0) {
		error = refdb_reftable_error(error, "could not read ref for collision checks");
		goto out;
	} else if (error == 0) {
		if (!force) {
			git_error_set(GIT_ERROR_REFERENCE,
				      "failed to write reference '%s': a reference with "
				      "that name already exists.", new_name);
			error = GIT_EEXISTS;
		} else {
			error = 0;
		}

		goto out;
	}

	/*
	 * Otherwise, we need to check whether there are any references nested
	 * below the new name. E.g., there must not be two refs refs/heads/foo
	 * and refs/heads/foo/bar.
	 */
	table = reftable_stack_merged_table(stack->stack);
	GIT_ERROR_CHECK_ALLOC(table);

	if ((error = git_str_printf(&buf, "%s/", new_name)) < 0 ||
	    (error = reftable_merged_table_init_ref_iterator(table, &iter)) < 0 ||
	    (error = reftable_iterator_seek_ref(&iter, buf.ptr)) < 0) {
		error = refdb_reftable_error(error, "could not check for nested conflicts");
		goto out;
	}

	while (1) {
		if ((error = reftable_iterator_next_ref(&iter, &ref)) < 0) {
			error = refdb_reftable_error(error, "could not check for nested conflicts");
			goto out;
		} else if (error > 0) {
			/* The iterator didn't yield any more refs, so we're good. */
			break;
		} else if (old_name && !git__strcmp(ref.refname, old_name)) {
			/*
			 * This is the ref we're about to rename, so this is
			 * fine. We need to check subsequent refs though in
			 * case those might conflict. We do have to check
			 * subsequent refs though, as there might be other
			 * nested refs that conflict.
			 */
			continue;
		} else if (git__strncmp(ref.refname, buf.ptr, buf.size)) {
			/*
			 * This reference does not match our prefix. We have
			 * thus exhausted the new refs' prefix and can stop
			 * searching for conflicts.
			 */
			break;
		} else {
			git_error_set(GIT_ERROR_REFERENCE,
				      "cannot lock ref '%s', there are refs beneath that folder", new_name);
			error = GIT_EDIRECTORY;
			goto out;
		}
	}

	/*
	 * And last we need to check that there are no prefixes. E.g., there
	 * must be no ref "refs/heads" when we create "refs/heads/branch".
	 */
	if ((error = git_str_sets(&buf, new_name)) < 0)
		goto out;
	while (strchr(buf.ptr, '/')) {
		git_str_rtruncate_at_char(&buf, '/');

		/*
		 * If this is the reference we're about to rename we can abort
		 * searching. We know that there cannot be any conflicting ref
		 * any further up the hierarchy, as otherwise the old ref could
		 * not have existed, either.
		 */
		if (old_name && !git__strcmp(buf.ptr, old_name))
			break;

		if ((error = reftable_stack_read_ref(stack->stack, buf.ptr, &ref)) < 0) {
			error = refdb_reftable_error(error, "could not read ref for collision checks");
			goto out;
		} else if (error == 0) {
			git_error_set(GIT_ERROR_REFERENCE,
				      "path to reference '%s' collides with existing one", new_name);
			error = -1;
			goto out;
		}
	}

	error = 0;
out:
	reftable_ref_record_release(&ref);
	reftable_iterator_destroy(&iter);
	git_str_dispose(&buf);
	return error;
}

static int refdb_reftable_check_ref(refdb_reftable_stack *stack,
				    const char *refname,
				    const git_oid *expected_oid,
				    const char *expected_target)
{
	struct reftable_ref_record ref = { 0 };
	int error;

	if (!expected_oid && !expected_target)
		return 0;

	if ((error = reftable_stack_read_ref(stack->stack, refname, &ref)) < 0) {
		error = refdb_reftable_error(error, "failed reading reference");
		goto out;
	} else if (error > 0 && expected_oid && git_oid_is_zero(expected_oid)) {
		error = 0;
		goto out;
	} else if (error > 0) {
		error = GIT_ENOTFOUND;
		goto out;
	}

	if (expected_oid && reftable_ref_record_val1(&ref) == NULL) {
		error = GIT_EMODIFIED;
		goto out;
	}

	if (expected_target && ref.value_type != REFTABLE_REF_SYMREF) {
		error = GIT_EMODIFIED;
		goto out;
	}

	if (expected_oid && reftable_ref_record_val1(&ref) != NULL) {
		git_oid_t oid_type = expected_oid->type;
		git_oid oid;

		if ((error = git_oid_from_raw(&oid, reftable_ref_record_val1(&ref), oid_type)) < 0)
			goto out;
		if (!git_oid_equal(&oid, expected_oid)) {
			error = GIT_EMODIFIED;
			goto out;
		}
	}

	if (expected_target && ref.value_type == REFTABLE_REF_SYMREF) {
		if (git__strcmp(expected_target, ref.value.symref)) {
			error = GIT_EMODIFIED;
			goto out;
		}
	}

	error = 0;
out:
	reftable_ref_record_release(&ref);
	return error;
}

/*
 * Simple Git Desktop: the records hold a time zone as Git writes it, "+0530" as
 * the number 530; a signature holds minutes. See
 * third_party/libgit2-sys/README.md, patch 12.
 */
static int16_t refdb_reftable_zone_from_minutes(int minutes)
{
	return (int16_t) (minutes / 60 * 100 + minutes % 60);
}

static int refdb_reftable_zone_to_minutes(int16_t zone)
{
	return zone / 100 * 60 + zone % 100;
}

static int refdb_reftable_log_fill(struct reftable_log_record *out,
				   const git_signature *who,
				   const git_oid *old_id,
				   const git_oid *new_id,
				   const char *reference,
				   const char *message,
				   uint64_t update_index)
{
	memset(out, 0, sizeof(*out));
	out->refname = reference ? git__strdup(reference) : NULL;
	out->update_index = update_index;
	out->value_type = REFTABLE_LOG_UPDATE;
	if (who) {
		out->value.update.name = who->name ? git__strdup(who->name) : NULL;
		out->value.update.email = who->email ? git__strdup(who->email) : NULL;
		out->value.update.time = who->when.time;
		out->value.update.tz_offset = refdb_reftable_zone_from_minutes(who->when.offset);
	}
	if (old_id)
		memcpy(out->value.update.old_hash, old_id->id, GIT_OID_MAX_SIZE);
	if (new_id)
		memcpy(out->value.update.new_hash, new_id->id, GIT_OID_MAX_SIZE);
	out->value.update.message = message ? git__strdup(message) : NULL;
	return 0;
}

typedef struct {
	const char *initial_head;
	int error;
} refdb_reftable_write_head_data;

static int refdb_reftable_write_head_table(struct reftable_writer *wr, void *cb_data)
{
	refdb_reftable_write_head_data *data = cb_data;
	struct reftable_ref_record head = { 0 };
	int error;

	head.refname = (char *) GIT_HEAD_REF;
	head.update_index = 1;
	head.value_type = REFTABLE_REF_SYMREF;
	head.value.symref = (char *) data->initial_head;

	if ((error = reftable_writer_set_limits(wr, 1, 1)) < 0 ||
	    (error = reftable_writer_add_refs(wr, &head, 1)) < 0) {
		data->error = refdb_reftable_error(error, "failed queueing initial head ref");
		goto out;
	}

out:
	return error;
}

static int refdb_reftable_init(git_refdb_backend *_backend,
			       const char *initial_head,
			       mode_t mode,
			       uint32_t flags)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_stack *stack = NULL;
	git_str path = GIT_STR_INIT;
	mode_t dmode;
	int error;

	if (mode == GIT_REPOSITORY_INIT_SHARED_UMASK)
		dmode = 0777;
	else if (mode == GIT_REPOSITORY_INIT_SHARED_GROUP)
		dmode = (0775 | S_ISGID);
	else if (mode == GIT_REPOSITORY_INIT_SHARED_ALL)
		dmode = (0777 | S_ISGID);
	else
		dmode = mode;

	if ((error = git_str_joinpath(&path, backend->repo->gitdir, "reftable")) < 0 ||
	    (error = git_futils_mkdir(path.ptr, dmode, 0) < 0))
		goto out;

	if (initial_head) {
		int write_head = 1;

		if ((error = refdb_reftable_stack_for_refname(&stack, backend, GIT_HEAD_REF)) < 0)
			goto out;

		if ((flags & GIT_REFDB_BACKEND_INIT_FORCE_HEAD) == 0) {
			struct reftable_ref_record existing_ref = { 0 };

			if ((error = reftable_stack_read_ref(stack->stack, GIT_HEAD_REF, &existing_ref)) < 0) {
				error = refdb_reftable_error(error, "failed reference lookup");
				goto out;
			}

			write_head = (error > 0);
		}

		if (write_head) {
			refdb_reftable_write_head_data data;

			data.initial_head = initial_head;
			data.error = 0;

			if ((error = reftable_stack_add(stack->stack, refdb_reftable_write_head_table,
							&data, &backend->write_opts)) < 0) {
				if (data.error)
					error = data.error;
				else
					error = refdb_reftable_error(error, "failed stack update");
				goto out;
			}
		}
	}

out:
	refdb_reftable_return_stack(backend, stack);
	git_str_dispose(&path);
	return error;
}

static int refdb_reftable_exists(int *exists,
				 git_refdb_backend *_backend,
				 const char *refname)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_stack *stack;
	struct reftable_ref_record ref = { 0 };
	int error;

	if ((error = refdb_reftable_stack_for_refname(&stack, backend, refname)) < 0)
		goto out;

	if ((error = reftable_stack_read_ref(stack->stack, refname, &ref)) < 0) {
		error = refdb_reftable_error(error, "failed reading reference");
		goto out;
	}

	*exists = (error == 0);

out:
	refdb_reftable_return_stack(backend, stack);
	reftable_ref_record_release(&ref);
	return error;
}

static int refdb_reftable_lookup(git_reference **out_ref,
				 git_refdb_backend *_backend,
				 const char *refname)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_stack *stack;
	struct reftable_ref_record ref = { 0 };
	int error;

	if ((error = refdb_reftable_stack_for_refname(&stack, backend, refname)) < 0)
		goto out;

	if ((error = reftable_stack_read_ref(stack->stack, refname, &ref)) < 0) {
		error = refdb_reftable_error(error, "failed reference lookup");
		goto out;
	} else if (error > 0) {
		git_error_set(GIT_ERROR_REFERENCE, "reference '%s' not found", refname);
		error = GIT_ENOTFOUND;
		goto out;
	}

	if ((error = refdb_reftable_reference_from_record(out_ref, &ref, backend->repo->oid_type)) < 0)
		goto out;

out:
	refdb_reftable_return_stack(backend, stack);
	reftable_ref_record_release(&ref);
	return error;
}

static int refdb_reftable_stack_iter_maybe_advance(refdb_reftable_stack_iterator *it,
				    refdb_reftable_stack_t which,
				    const char *glob, bool is_worktree)
{
	if (it->state == STACK_ITER_READY ||
	    it->state == STACK_ITER_EXHAUSTED)
		return 0;

	while (1) {
		int error;

		if ((error = reftable_iterator_next_ref(&it->iter, &it->ref)) != 0) {
			if (error > 0) {
				it->state = STACK_ITER_EXHAUSTED;
				return 0;
			}
			return refdb_reftable_error(error, "failed retrieving next record");
		}

		switch (which) {
		case REFDB_REFTABLE_STACK_MAIN:
			if (is_worktree && git_reference__is_per_worktree_ref(it->ref.refname))
				continue;
			break;
		case REFDB_REFTABLE_STACK_WORKTREE:
			if (!git_reference__is_per_worktree_ref(it->ref.refname))
				continue;
			break;
		}

		if (glob && wildmatch(glob, it->ref.refname, 0) != 0)
			continue;

		it->state = STACK_ITER_READY;
		return 0;
	}
}

static int refdb_reftable_merged_iter_next(struct reftable_ref_record **out,
					   refdb_reftable_iterator *it)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(it->parent.db->backend, refdb_reftable, parent);
	bool is_worktree = git_repository_is_worktree(backend->repo);
	int error;

	if ((error = refdb_reftable_stack_iter_maybe_advance(&it->main, REFDB_REFTABLE_STACK_MAIN,
							     it->glob, is_worktree)) < 0)
		return error;

	if (git_repository_is_worktree(backend->repo)) {
		if ((error = refdb_reftable_stack_iter_maybe_advance(&it->worktree, REFDB_REFTABLE_STACK_WORKTREE,
								     it->glob, is_worktree)) < 0)
			return error;

		if (it->main.state == STACK_ITER_READY &&
		    it->worktree.state == STACK_ITER_READY) {
			int cmp = git__strcmp(it->main.ref.refname, it->worktree.ref.refname);
			if (cmp < 0)
				goto yield_main;
			else
				goto yield_worktree;
		} else if (it->main.state == STACK_ITER_READY) {
			goto yield_main;
		} else if (it->worktree.state == STACK_ITER_READY) {
			goto yield_worktree;
		} else {
			return GIT_ITEROVER;
		}
	} else {
		if (it->main.state == STACK_ITER_EXHAUSTED)
			return GIT_ITEROVER;
		goto yield_main;
	}

yield_main:
	it->main.state = STACK_ITER_ADVANCE;
	*out = &it->main.ref;
	return 0;

yield_worktree:
	it->worktree.state = STACK_ITER_ADVANCE;
	*out = &it->worktree.ref;
	return 0;
}

static int refdb_reftable_iterator_next(git_reference **out, git_reference_iterator *_it)
{
	refdb_reftable_iterator *it = GIT_CONTAINER_OF(_it, refdb_reftable_iterator, parent);
	refdb_reftable *backend = GIT_CONTAINER_OF(it->parent.db->backend, refdb_reftable, parent);
	struct reftable_ref_record *ref;
	int error;

	if ((error = refdb_reftable_merged_iter_next(&ref, it)) < 0 ||
	    (error = refdb_reftable_reference_from_record(out, ref, backend->repo->oid_type)) < 0)
		return error;

	return 0;
}

static int refdb_reftable_iterator_next_name(const char **out, git_reference_iterator *_it)
{
	refdb_reftable_iterator *it = GIT_CONTAINER_OF(_it, refdb_reftable_iterator, parent);
	struct reftable_ref_record *ref;
	int error;

	if ((error = refdb_reftable_merged_iter_next(&ref, it)) < 0)
		return error;
	*out = ref->refname;

	return 0;
}

static void refdb_reftable_iterator_free(git_reference_iterator *_it)
{
	if (_it) {
		refdb_reftable_iterator *it = GIT_CONTAINER_OF(_it, refdb_reftable_iterator, parent);
		reftable_iterator_destroy(&it->main.iter);
		reftable_iterator_destroy(&it->worktree.iter);
		reftable_ref_record_release(&it->main.ref);
		reftable_ref_record_release(&it->worktree.ref);
		refdb_reftable_return_stack(it->backend, it->main.stack);
		refdb_reftable_return_stack(it->backend, it->worktree.stack);
		git__free((char *) it->glob);
		git__free(it);
	}
}

static int refdb_reftable_iterator_new(git_reference_iterator **out,
				       git_refdb_backend *_backend,
				       const char *glob)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_iterator *it = NULL;
	char *needle = NULL;
	int error;

	/*
	 * Simple Git Desktop: the search starts at the pattern's literal start,
	 * and an error is returned instead of 0 without an iterator. See
	 * third_party/libgit2-sys/README.md, patch 12.
	 */
	it = git__calloc(1, sizeof(*it));
	GIT_ERROR_CHECK_ALLOC(it);
	it->backend = backend;
	it->parent.next = refdb_reftable_iterator_next;
	it->parent.next_name = refdb_reftable_iterator_next_name;
	it->parent.free = refdb_reftable_iterator_free;

	if ((error = refdb_reftable_stack_for(&it->main.stack, backend, REFDB_REFTABLE_STACK_MAIN)) < 0)
		goto out;
	if ((error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->main.stack->stack),
							     &it->main.iter)) < 0) {
		error = refdb_reftable_error(error, "failed starting to list references");
		goto out;
	}

	if (git_repository_is_worktree(backend->repo)) {
		if ((error = refdb_reftable_stack_for(&it->worktree.stack, backend, REFDB_REFTABLE_STACK_WORKTREE)) < 0)
			goto out;
		if ((error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->worktree.stack->stack),
								     &it->worktree.iter)) < 0) {
			error = refdb_reftable_error(error, "failed starting to list references");
			goto out;
		}
	}

	if (glob) {
		const char *separator = NULL;
		const char *pos;

		for (pos = glob; *pos; pos++) {
			switch (*pos) {
			case '?':
			case '*':
			case '[':
			case '\\':
				break;
			case '/':
				separator = pos;
				/* FALLTHROUGH */
			default:
				continue;
			}
			break;
		}

		if (separator) {
			it->glob = git__strdup(glob);
		} else {
			git_str pattern = GIT_STR_INIT;
			if ((error = git_str_printf(&pattern, "refs/%s", glob)) < 0)
				goto out;
			it->glob = git_str_detach(&pattern);
		}

		GIT_ERROR_CHECK_ALLOC(it->glob);
		/* what comes before the first wildcard, with the "refs/" that may have been added */
		needle = git__strndup(it->glob, strlen(it->glob) - strlen(pos));
	} else {
		it->glob = git__strdup("refs/*");
		needle = git__strdup("refs/");
	}
	GIT_ERROR_CHECK_ALLOC(it->glob);
	GIT_ERROR_CHECK_ALLOC(needle);

	if ((error = reftable_iterator_seek_ref(&it->main.iter, needle)) < 0) {
		error = refdb_reftable_error(error, "failed updating reftable for update");
		goto out;
	}

	if (git_repository_is_worktree(backend->repo)) {
		if ((error = reftable_iterator_seek_ref(&it->worktree.iter, needle)) < 0) {
			error = refdb_reftable_error(error, "failed updating reftable for update");
			goto out;
		}
	}

	*out = &it->parent;
out:
	if (error < 0 && it)
		refdb_reftable_iterator_free(&it->parent);
	git__free(needle);
	return error;
}

typedef struct {
	refdb_reftable *backend;
	refdb_reftable_stack *stack;
	const git_reference *ref;
	int force;
	const git_signature *who;
	const char *message;
	const git_oid *expected_oid;
	const char *expected_target;
	int error;
} refdb_reftable_write_table_data;

static int refdb_reftable_write_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_write_table_data *data = cb_data;
	struct reftable_log_record log_records[2] = {{ 0 }};
	struct reftable_ref_record ref_record = { 0 };
	const char *new_target = NULL;
	const git_oid *new_id = NULL;
	int error, write_reflog, write_head_reflog;
	uint64_t update_index;
	size_t logs_nr = 0, i;
	git_refdb *refdb;

	if (data->ref->type == GIT_REFERENCE_SYMBOLIC)
		new_target = data->ref->target.symbolic;
	else
		new_id = &data->ref->target.oid;

	/*
	 * Verify that the current state of the refname matches the expected
	 * state for non-racy updates.
	 */
	if ((error = refdb_reftable_check_ref(data->stack, data->ref->name, data->expected_oid, data->expected_target)) < 0) {
		data->error = error;
		git_error_set(GIT_ERROR_REFERENCE, "old reference value does not match");
		goto out;
	}

	if ((error = refdb_reftable_check_refname_available(data->stack, NULL, data->ref->name, data->force)) < 0) {
		data->error = error;
		goto out;
	}

	/*
	 * Check whether the update is a no-op. If so, we want to skip the
	 * update completely, most importantly so that we don't write a reflog
	 * entry.
	 */
	if ((error = refdb_reftable_check_ref(data->stack, data->ref->name, new_id, new_target)) < 0) {
		if (error == GIT_EMODIFIED) {
			/*
			 * The reference is different than what we expected.
			 * Good, proceed with updating it.
			 */
		} else if (error == GIT_ENOTFOUND && new_id && git_oid_is_zero(new_id)) {
			/*
			 * The reference does not exist, and we are about to
			 * delete it. As the current state already matches the
			 * desired state we don't have to do anything.
			 */
			error = 0;
			goto out;
		} else if (error == GIT_ENOTFOUND) {
			/*
			 * The reference does not exist, but we want it to.
			 * Good, continue with the write.
			 */
		} else {
			data->error = error;
			goto out;
		}
	} else {
		/*
		 * The reference already matches our desired value, so we do
		 * not need to write anything.
		 */
		error = 0;
		goto out;
	}

	update_index = reftable_stack_next_update_index(data->stack->stack);

	ref_record.refname = (char *) data->ref->name;
	ref_record.update_index = update_index;
	switch (git_reference_type(data->ref)) {
	case GIT_REFERENCE_SYMBOLIC:
		ref_record.value_type = REFTABLE_REF_SYMREF;
		ref_record.value.symref = (char *) git_reference_symbolic_target(data->ref);
		break;
	case GIT_REFERENCE_DIRECT: {
		git_object *peeled = NULL;

		if ((error = git_reference_peel(&peeled, data->ref, GIT_OBJECT_COMMIT)) == 0 &&
		    !git_oid_equal(git_reference_target(data->ref), git_object_id(peeled))) {
			ref_record.value_type = REFTABLE_REF_VAL2;
			memcpy(ref_record.value.val2.value, git_reference_target(data->ref)->id, GIT_OID_MAX_SIZE);
			memcpy(ref_record.value.val2.target_value, git_object_id(peeled)->id, GIT_OID_MAX_SIZE);
		} else {
			ref_record.value_type = REFTABLE_REF_VAL1;
			memcpy(ref_record.value.val1, git_reference_target(data->ref)->id, GIT_OID_MAX_SIZE);
		}

		git_object_free(peeled);
		break;
	}
	default:
		data->error = error = -1;
		goto out;
	}

	if ((error = git_repository_refdb__weakptr(&refdb, data->backend->repo)) < 0 ||
	    (error = git_refdb_should_write_reflog(&write_reflog, refdb, data->ref)) < 0) {
		data->error = error;
		goto out;
	}

	/* Simple Git Desktop: HEAD's line does not depend on the branch's (README.md, patch 19) */
	if ((error = git_refdb_should_write_head_reflog(&write_head_reflog, refdb, data->ref)) < 0) {
		data->error = error;
		goto out;
	}

	if (write_reflog || write_head_reflog) {
		git_oid old_id, new_id;

		git_oid_clear(&old_id, data->backend->repo->oid_type);
		git_oid_clear(&new_id, data->backend->repo->oid_type);

		error = git_reference_name_to_id(&old_id, data->backend->repo, data->ref->name);
		if (error < 0 && error != GIT_ENOTFOUND) {
			data->error = error;
			goto out;
		}

		if (data->ref->type == GIT_REFERENCE_SYMBOLIC) {
			error = git_reference_name_to_id(&new_id, data->backend->repo,
							 git_reference_symbolic_target(data->ref));
			if (error < 0 && error != GIT_ENOTFOUND) {
				data->error = error;
				goto out;
			}

			/* Detaching HEAD does not create an entry. */
			if (!strcmp(data->ref->name, GIT_HEAD_REF) && error == GIT_ENOTFOUND)
				write_reflog = 0;
			/* Symbolic refs other than HEAD do not create an entry, either. */
			else if (strcmp(data->ref->name, GIT_HEAD_REF))
				write_reflog = 0;
		} else {
			git_oid_cpy(&new_id, git_reference_target(data->ref));
		}

		if (write_reflog &&
		    (error = refdb_reftable_log_fill(&log_records[logs_nr++], data->who, &old_id, &new_id,
						     data->ref->name, data->message, update_index)) < 0) {
			data->error = error;
			goto out;
		}

		if (write_head_reflog &&
		    (error = refdb_reftable_log_fill(&log_records[logs_nr++], data->who, &old_id, &new_id,
						     GIT_HEAD_REF, data->message, update_index)) < 0) {
			data->error = error;
			goto out;
		}
	}

	if ((error = reftable_writer_set_limits(writer, update_index, update_index)) < 0 ||
	    (error = reftable_writer_add_refs(writer, &ref_record, 1)) < 0 ||
	    (error = reftable_writer_add_logs(writer, log_records, logs_nr)) < 0) {
		data->error = refdb_reftable_error(error, "failed writing update table");
		goto out;
	}

out:
	for (i = 0; i < logs_nr; i++)
		reftable_log_record_release(&log_records[i]);
	return error;
}

static int refdb_reftable_write(git_refdb_backend *_backend,
				const git_reference *ref,
				int force,
				const git_signature *who,
				const char *message,
				const git_oid *expected_oid,
				const char *expected_target)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_write_table_data data;
	int error;

	data.backend = backend;
	data.ref = ref;
	data.force = force;
	data.who = who;
	data.message = message;
	data.expected_oid = expected_oid;
	data.expected_target = expected_target;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, ref->name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_write_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

static int refdb_reftable_updates_for_reflog_delete_or_rename(refdb_reftable_stack *stack,
							      const char *old_name,
							      const char *new_name,
							      struct reftable_log_record **out,
							      size_t *out_nr)
{
	struct reftable_log_record *updates = NULL;
	struct reftable_log_record old_log = { 0 };
	struct reftable_iterator iter = { 0 };
	struct reftable_merged_table *table;
	size_t updates_nr = 0;
	int error;

	if (new_name) {
		int valid;

		if ((error = git_reference_name_is_valid(&valid, new_name)) < 0)
			goto out;
		if (!valid) {
			error = GIT_EINVALIDSPEC;
			goto out;
		}
	}

	table = reftable_stack_merged_table(stack->stack);
	GIT_ERROR_CHECK_ALLOC(table);

	if ((error = reftable_merged_table_init_log_iterator(table, &iter)) < 0 ||
	    (error = reftable_iterator_seek_log(&iter, old_name)) < 0) {
		error = refdb_reftable_error(error, "could not get old reflog entries");
		goto out;
	}

	/*
	 * Deletion of reflogs means that we have to delete each reflog entry
	 * individually. If we want to rename, we have to also create the new
	 * entry at the same point in time.
	 */
	while (1) {
		struct reftable_log_record deletion = { 0 }, creation = { 0 };

		if ((error = reftable_iterator_next_log(&iter, &old_log)) < 0) {
			error = refdb_reftable_error(error, "could not get old reflog entry");
			goto out;
		}
		if (error > 0 || strcmp(old_log.refname, old_name))
			break;

		deletion.refname = git__strdup(old_name);
		deletion.value_type = REFTABLE_LOG_DELETION;
		deletion.update_index = old_log.update_index;

		updates = git__reallocarray(updates, updates_nr + 1 + !!new_name, sizeof(*updates));
		updates[updates_nr++] = deletion;

		if (new_name) {
			creation = old_log;
			git__free(creation.refname);
			creation.refname = git__strdup(new_name);

			/* Pass ownership of the record to `updates`. */
			memset(&old_log, 0, sizeof(old_log));
			updates[updates_nr++] = creation;
		}
	}

	*out = updates;
	*out_nr = updates_nr;
	updates = NULL;
	error = 0;

out:
	reftable_log_record_release(&old_log);
	reftable_iterator_destroy(&iter);
	git__free(updates);
	return error;
}

typedef struct {
	refdb_reftable_stack *stack;
	const char *refname;
	const git_oid *old_id;
	const char *old_target;
	int error;
} refdb_reftable_delete_data;

static int refdb_reftable_write_delete_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_delete_data *data = cb_data;
	struct reftable_log_record *log_deletions = NULL;
	struct reftable_ref_record ref = { 0 };
	size_t log_deletions_nr = 0, i;
	int error;

	if ((error = refdb_reftable_check_ref(data->stack, data->refname,
					      data->old_id, data->old_target)) < 0) {
		data->error = error;
		goto out;
	}

	ref.refname = (char *) data->refname;
	ref.update_index = reftable_stack_next_update_index(data->stack->stack);
	ref.value_type = REFTABLE_REF_DELETION;

	if ((error = refdb_reftable_updates_for_reflog_delete_or_rename(data->stack, data->refname, NULL,
									&log_deletions, &log_deletions_nr)) < 0) {
		data->error = error;
		goto out;
	}

	if ((error = reftable_writer_set_limits(writer, ref.update_index, ref.update_index)) < 0 ||
	    (error = reftable_writer_add_refs(writer, &ref, 1)) < 0 ||
	    (error = reftable_writer_add_logs(writer, log_deletions, log_deletions_nr)) < 0) {
		data->error = refdb_reftable_error(error, "failed writing ref deletions");
		goto out;
	}

out:
	for (i = 0; i < log_deletions_nr; i++)
		reftable_log_record_release(&log_deletions[i]);
	git__free(log_deletions);
	return error;
}

static int refdb_reftable_delete(git_refdb_backend *_backend,
				 const char *refname,
				 const git_oid *old_id,
				 const char *old_target)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_delete_data data;
	int error;

	data.refname = refname;
	data.old_id = old_id;
	data.old_target = old_target;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, refname)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_write_delete_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

typedef struct {
	refdb_reftable *backend;
	refdb_reftable_stack *stack;
	const char *old_name;
	const char *new_name;
	int force;
	const git_signature *who;
	const char *message;
	git_reference **out;
	int error;
} refdb_reftable_rename_data;

static int refdb_reftable_write_rename_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_rename_data *data = cb_data;
	struct reftable_ref_record refs[2] = {{ 0 }}, existing = { 0 }, renamed = { 0 };
	struct reftable_log_record *logs = NULL;
	uint64_t update_index;
	size_t logs_nr = 0, i;
	int error;

	if ((error = reftable_stack_read_ref(data->stack->stack, data->old_name, &existing)) < 0) {
		data->error = refdb_reftable_error(error, "failed reading reference to be renamed");
		goto out;
	} else if (error > 0) {
		data->error = GIT_ENOTFOUND;
		goto out;
	}

	if ((error = refdb_reftable_check_refname_available(data->stack, data->old_name,
							    data->new_name, data->force)) < 0) {
		data->error = error;
		goto out;
	}

	update_index = reftable_stack_next_update_index(data->stack->stack);

	if ((error = refdb_reftable_updates_for_reflog_delete_or_rename(data->stack, data->old_name,
									data->new_name, &logs, &logs_nr)) < 0) {
		data->error = error;
		goto out;
	}

	if (logs_nr) {
		git_oid oid;

		switch (existing.value_type) {
		case REFTABLE_REF_SYMREF:
			if ((error = git_reference_name_to_id(&oid, data->backend->repo,
							      existing.value.symref)) < 0) {
				if (error != GIT_ENOTFOUND) {
					data->error = error;
					goto out;
				}
				goto skip_log;
			}
			break;
		case REFTABLE_REF_VAL1:
		case REFTABLE_REF_VAL2:
			if ((error = git_oid_from_raw(&oid, reftable_ref_record_val1(&existing),
						      data->backend->repo->oid_type)) < 0) {
				data->error = error;
				goto out;
			}
			break;
		default:
			data->error = error = -1;
			goto out;
		}

		logs = git__reallocarray(logs, logs_nr + 1, sizeof(*logs));
		if ((error = refdb_reftable_log_fill(&logs[logs_nr], data->who, &oid,
						     &oid, data->new_name, data->message,
						     update_index)) < 0) {
			data->error = error;
			goto out;
		}
		logs_nr++;
	}

skip_log:
	refs[0].refname = (char *) data->old_name;
	refs[0].update_index = update_index;
	refs[0].value_type = REFTABLE_REF_DELETION;
	refs[1].refname = (char *) data->new_name;
	refs[1].update_index = update_index;
	refs[1].value = existing.value;
	refs[1].value_type = existing.value_type;

	/* Copy new record as the reftable library may sort it away under our feet. */
	renamed = refs[1];

	if ((error = reftable_writer_set_limits(writer, update_index, update_index)) < 0 ||
	    (error = reftable_writer_add_refs(writer, refs, 2)) < 0 ||
	    (error = reftable_writer_add_logs(writer, logs, logs_nr)) < 0) {
		data->error = refdb_reftable_error(error, "failed writing rename");
		goto out;
	}

	if ((error = refdb_reftable_reference_from_record(data->out, &renamed, data->backend->repo->oid_type)) < 0) {
		data->error = error;
		goto out;
	}

out:
	reftable_ref_record_release(&existing);
	for (i = 0; i < logs_nr; i++)
		reftable_log_record_release(&logs[i]);
	git__free(logs);
	return error;
}

static int refdb_reftable_rename(git_reference **out,
				 git_refdb_backend *_backend,
				 const char *old_name,
				 const char *new_name,
				 int force,
				 const git_signature *who,
				 const char *message)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_rename_data data;
	int error;

	data.backend = backend;
	data.old_name = old_name;
	data.new_name = new_name;
	data.force = force;
	data.who = who;
	data.message = message;
	data.out = out;
	data.error = 0;

	/*
	 * Are we in a worktree, but the references aren't both per-worktree
	 * refs? In that case they cannot be part of the same worktree, but we
	 * don't support cross-worktree renames yet.
	 */
	if (git_repository_is_worktree(backend->repo) &&
	    git_reference__is_per_worktree_ref(old_name) != git_reference__is_per_worktree_ref(new_name)) {
		error = GIT_EINVALID;
		goto out;
	}

	/*
	 * Otherwise, are both refs named worktree refs, but for different
	 * worktrees? If so, we need to bail out, as well.
	 */
	if (!git__prefixcmp(old_name, "refs/worktree/") &&
	    !git__prefixcmp(new_name, "refs/worktree/")) {
		const char *old_wtname_end = strchr(old_name + strlen("refs/worktree/"), '/');
		const char *new_wtname_end = strchr(new_name + strlen("refs/worktree/"), '/');
		size_t old_prefix_len, new_prefix_len;

		if (!old_wtname_end || !new_wtname_end) {
			error = GIT_EINVALID;
			goto out;
		}

		old_prefix_len = p_strnlen(old_name, old_wtname_end - old_name);
		new_prefix_len = p_strnlen(new_name, new_wtname_end - new_name);

		if (old_prefix_len != new_prefix_len) {
			error = GIT_EINVALID;
			goto out;
		}

		if (git__strncmp(old_name, new_name, old_prefix_len)) {
			error = GIT_EINVALID;
			goto out;
		}
	}

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, old_name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_write_rename_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

static void refdb_reftable_free(git_refdb_backend *_backend)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_stack_free(backend->worktree_stack);
	refdb_reftable_stack_free(backend->stack);
	git__free(backend);
}

static int refdb_reftable_has_log(git_refdb_backend *_backend, const char *refname)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	struct reftable_log_record record = { 0 };
	refdb_reftable_stack *stack;
	int error;

	if ((error = refdb_reftable_stack_for_refname(&stack, backend, refname)) < 0)
		goto out;

	if ((error = reftable_stack_read_log(stack->stack, refname, &record)) < 0) {
		error = refdb_reftable_error(error, "failed reading log record");
		goto out;
	}

	error = (error == 0);

out:
	reftable_log_record_release(&record);
	refdb_reftable_return_stack(backend, stack);
	return error;
}

typedef struct {
	refdb_reftable_stack *stack;
	const char *name;
	int error;
} refdb_reftable_ensure_log_data;

static int refdb_reftable_write_log_existence_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_ensure_log_data *data = cb_data;
	struct reftable_log_record log = { 0 };
	int error;

	if ((error = reftable_stack_read_log(data->stack->stack, data->name, &log)) < 0) {
		data->error = refdb_reftable_error(error, "failed reading log record");
		goto out;
	} else if (error > 0) {
		/* The log exists already, there's no need to write a new marker. */
		error = 0;
		goto out;
	}

	log.refname = (char *)data->name;
	log.update_index = reftable_stack_next_update_index(data->stack->stack);
	log.value_type = REFTABLE_LOG_UPDATE;

	/*
	 * The reftable format encodes an empty reflog by setting both old and
	 * new object ID to the null object ID. These entries will not be
	 * yielded by our reader, but can be used to verify that the reflog
	 * exists.
	 */
	if ((error = reftable_writer_set_limits(writer, log.update_index, log.update_index)) < 0 ||
	    (error = reftable_writer_add_logs(writer, &log, 1)) < 0) {
		data->error = refdb_reftable_error(error, "writing reflog ensistence marker");
		goto out;
	}

out:
	return error;
}

static int refdb_reftable_ensure_log(git_refdb_backend *_backend,
				     const char *name)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_ensure_log_data data;
	int error;

	data.name = name;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_write_log_existence_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

static int refdb_reftable_reflog_read(git_reflog **out,
				      git_refdb_backend *_backend,
				      const char *name)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	struct reftable_merged_table *table = NULL;
	struct reftable_log_record record = { 0 };
	struct reftable_iterator iter = { 0 };
	refdb_reftable_stack *stack;
	git_reflog *reflog = NULL;
	int error;

	if ((error = refdb_reftable_stack_for_refname(&stack, backend, name)) < 0)
		goto out;

	reflog = git__calloc(1, sizeof(git_reflog));
	GIT_ERROR_CHECK_ALLOC(reflog);
	reflog->ref_name = git__strdup(name);
	GIT_ERROR_CHECK_ALLOC(reflog->ref_name);
	reflog->oid_type = backend->repo->oid_type;

	if ((error = git_vector_init(&reflog->entries, 0, NULL)) < 0)
		goto out;

	table = reftable_stack_merged_table(stack->stack);
	GIT_ERROR_CHECK_ALLOC(table);

	if ((error = reftable_merged_table_init_log_iterator(table, &iter) < 0) ||
	    (error = reftable_iterator_seek_log(&iter, name)) < 0) {
		error = refdb_reftable_error(error, "could not get reflog entries");
		goto out;
	}

	while (1) {
		git_signature *signature;
		git_reflog_entry *entry;

		if ((error = reftable_iterator_next_log(&iter, &record)) < 0) {
			error = refdb_reftable_error(error, "could not get next reflog entry");
			goto out;
		}
		if (error > 0 || git__strcmp(record.refname, name))
			break;

		if ((error = git_signature_new(&signature,
					       record.value.update.name,
					       record.value.update.email,
					       record.value.update.time,
					       refdb_reftable_zone_to_minutes(record.value.update.tz_offset))) < 0)
			continue;

		entry = git__calloc(1, sizeof(*entry));
		GIT_ERROR_CHECK_ALLOC(entry);
		entry->committer = signature;

		/*
		 * Compatibility hacks with the file-based reflog
		 * implementation. The message buffer belongs to the record,
		 * which the iterator reuses and then releases, so we must not
		 * free it here. An empty message trims down to nothing and
		 * thus leaves `entry->msg` unset, as before.
		 */
		if (record.value.update.message) {
			size_t len = strlen(record.value.update.message);
			while (len) {
				if (!git__isspace(record.value.update.message[len - 1]))
					break;
				len--;
			}
			if (len)
				entry->msg = git__strndup(record.value.update.message, len);
		}

		if ((error = git_oid_from_raw(&entry->oid_old, record.value.update.old_hash,
					      backend->repo->oid_type)) < 0 ||
		    (error = git_oid_from_raw(&entry->oid_cur, record.value.update.new_hash,
					      backend->repo->oid_type)) < 0) {
			git_reflog_entry__free(entry);
			goto out;
		}

		if (git_oid_is_zero(&entry->oid_old) && git_oid_is_zero(&entry->oid_cur)) {
			git_reflog_entry__free(entry);
			continue;
		}

		if ((error = git_vector_insert(&reflog->entries, entry)) < 0) {
			git_reflog_entry__free(entry);
			goto out;
		}
	}
	error = 0;

	/* Logs are expected in recency-order. */
	git_vector_reverse(&reflog->entries);

	*out = reflog;
	reflog = NULL;
out:
	reftable_log_record_release(&record);
	reftable_iterator_destroy(&iter);
	refdb_reftable_return_stack(backend, stack);
	git_reflog_free(reflog);
	return error;
}

typedef struct {
	refdb_reftable_stack *stack;
	git_reflog *reflog;
	int error;
} refdb_reftable_write_reflog_data;

static int refdb_reftable_write_reflog_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_write_reflog_data *data = cb_data;
	struct reftable_log_record *updates = NULL;
	size_t reflog_entries, updates_nr = 0, i;
	uint64_t min_update_index, update_index;
	int error;

	/*
	 * We perform this operation by first deleting all existing reflog
	 * entries and then recreating the new ones. This may be highly
	 * suboptimal in the case where the reflog only has a couple of new
	 * entries. But right now the data structure doesn't provide enough
	 * information to tell which reflog entries need to be appended.
	 */
	if ((error = refdb_reftable_updates_for_reflog_delete_or_rename(data->stack, data->reflog->ref_name,
									NULL, &updates, &updates_nr)) < 0) {
		data->error = error;
		goto out;
	}

	/*
	 * Simple Git Desktop: the new entries are numbered from the stack's next
	 * index, never from this log's highest one, which made the indices of the
	 * store go backwards. See third_party/libgit2-sys/README.md, patch 10.
	 */
	min_update_index = update_index = reftable_stack_next_update_index(data->stack->stack);

	reflog_entries = git_reflog_entrycount(data->reflog);
	updates = git__reallocarray(updates, updates_nr + reflog_entries, sizeof(*updates));

	for (i = 0; i < reflog_entries; i++) {
		const git_reflog_entry *entry;

		if ((entry = git_reflog_entry_byindex(data->reflog, reflog_entries - i - 1)) == NULL) {
			data->error = error = -1;
			goto out;
		}

		if ((error = refdb_reftable_log_fill(&updates[updates_nr++],
						     entry->committer, &entry->oid_old,
						     &entry->oid_cur, data->reflog->ref_name,
						     entry->msg, update_index++)) < 0) {
			data->error = error;
			goto out;
		}
	}

	if ((error = reftable_writer_set_limits(writer, min_update_index, update_index)) < 0 ||
	    (error = reftable_writer_add_logs(writer, updates, updates_nr)) < 0) {
		data->error = refdb_reftable_error(error, "failed writing reflog records");
		goto out;
	}

out:
	for (i = 0; i < updates_nr; i++)
		reftable_log_record_release(&updates[i]);
	git__free(updates);
	return error;
}

static int refdb_reftable_reflog_write(git_refdb_backend *_backend, git_reflog *reflog)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_write_reflog_data data;
	int error;

	data.reflog = reflog;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, reflog->ref_name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_write_reflog_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

typedef struct {
	refdb_reftable_stack *stack;
	const char *old_name;
	const char *new_name;
	int error;
} refdb_reftable_reflog_rename_data;

static int refdb_reftable_reflog_write_rename_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_reflog_rename_data *data = cb_data;
	struct reftable_log_record *updates = NULL;
	size_t updates_nr = 0, i;
	int error;

	if ((error = refdb_reftable_updates_for_reflog_delete_or_rename(data->stack, data->old_name,
									data->new_name, &updates, &updates_nr)) < 0) {
		data->error = error;
		goto out;
	}

	if ((error = reftable_writer_set_limits(writer, updates[0].update_index, updates[0].update_index)) < 0 ||
	    (error = reftable_writer_add_logs(writer, updates, updates_nr)) < 0) {
		data->error = refdb_reftable_error(error, "writing rename log records");
		goto out;
	}

out:
	for (i = 0; i < updates_nr; i++)
		reftable_log_record_release(&updates[i]);
	git__free(updates);
	return error;
}

static int refdb_reftable_reflog_rename(git_refdb_backend *_backend, const char *old_name, const char *new_name)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_reflog_rename_data data;
	int error;

	/* We do not (yet?) support renames across different worktree stacks. */
	if (git_repository_is_worktree(backend->repo) &&
	    git_reference__is_per_worktree_ref(old_name) != git_reference__is_per_worktree_ref(new_name)) {
		error = GIT_EINVALID;
		goto out;
	}

	data.old_name = old_name;
	data.new_name = new_name;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, old_name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_reflog_write_rename_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

typedef struct {
	refdb_reftable_stack *stack;
	const char *name;
	int error;
} refdb_reftable_reflog_delete_data;

static int refdb_reftable_reflog_write_delete_table(struct reftable_writer *writer, void *cb_data)
{
	refdb_reftable_reflog_delete_data *data = cb_data;
	struct reftable_log_record *deletions = NULL;
	size_t deletions_nr;
	int error;

	if ((error = refdb_reftable_updates_for_reflog_delete_or_rename(data->stack, data->name, NULL,
									&deletions, &deletions_nr)) < 0) {
		data->error = error;
		goto out;
	}

	if ((error = reftable_writer_set_limits(writer, deletions[0].update_index, deletions[0].update_index)) < 0 ||
	    (error = reftable_writer_add_logs(writer, deletions, deletions_nr)) < 0) {
		data->error = refdb_reftable_error(error, "writing reflog deletion records");
		goto out;
	}

out:
	git__free(deletions);
	return error;
}

static int refdb_reftable_reflog_delete(git_refdb_backend *_backend, const char *name)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_reflog_delete_data data;
	int error;

	data.name = name;
	data.error = 0;

	if ((error = refdb_reftable_stack_for_refname(&data.stack, backend, name)) < 0)
		goto out;

	if ((error = reftable_stack_add(data.stack->stack, refdb_reftable_reflog_write_delete_table, &data,
					&backend->write_opts)) < 0) {
		if (data.error)
			error = data.error;
		else
			error = refdb_reftable_error(error, "failed stack update");
		goto out;
	}

out:
	refdb_reftable_return_stack(backend, data.stack);
	return error;
}

static int refdb_reftable_compress(git_refdb_backend *_backend)
{
	refdb_reftable *backend = GIT_CONTAINER_OF(_backend, refdb_reftable, parent);
	refdb_reftable_stack *stack = NULL, *wt_stack = NULL;
	int error;

	if ((error = refdb_reftable_stack_for(&stack, backend, REFDB_REFTABLE_STACK_MAIN)) < 0)
		goto out;

	if ((error = reftable_stack_compact_all(stack->stack, &backend->write_opts, NULL)) < 0) {
		error = refdb_reftable_error(error, "could not compact stack");
		goto out;
	}

	if (git_repository_is_worktree(backend->repo)) {
		if ((error = refdb_reftable_stack_for(&wt_stack, backend,
						      REFDB_REFTABLE_STACK_WORKTREE)) < 0)
			goto out;

		if ((error = reftable_stack_compact_all(wt_stack->stack, &backend->write_opts, NULL)) < 0) {
			error = refdb_reftable_error(error, "could not compact worktree stack");
			goto out;
		}
	}

out:
	refdb_reftable_return_stack(backend, wt_stack);
	refdb_reftable_return_stack(backend, stack);
	return error;
}

int git_refdb_backend_reftable(git_refdb_backend **out,
			       git_repository *repository)
{
	git_str dir = GIT_STR_INIT;
	refdb_reftable *backend = NULL;
	int error;

	/*
	 * TODO: this backend does not yet have support for namespaces. So if
	 * we see a repository with a namespace enabled we error out.
	 */
	if (repository->namespace) {
		git_error_set(GIT_ERROR_REFERENCE,
			      "reftable backend does not support namespaces");
		error = GIT_ENOTSUPPORTED;
		goto out;
	}

	backend = git__calloc(1, sizeof(refdb_reftable));
	GIT_ERROR_CHECK_ALLOC(backend);

	if ((error = git_refdb_init_backend(&backend->parent, GIT_REFDB_BACKEND_VERSION)) < 0) {
		goto out;
	}

	backend->repo = repository;
	backend->parent.init = refdb_reftable_init;
	backend->parent.exists = refdb_reftable_exists;
	backend->parent.lookup = refdb_reftable_lookup;
	backend->parent.iterator = refdb_reftable_iterator_new;
	backend->parent.write = refdb_reftable_write;
	backend->parent.rename = refdb_reftable_rename;
	backend->parent.del = refdb_reftable_delete;
	backend->parent.has_log = refdb_reftable_has_log;
	backend->parent.ensure_log = refdb_reftable_ensure_log;
	backend->parent.free = refdb_reftable_free;
	backend->parent.reflog_read = refdb_reftable_reflog_read;
	backend->parent.reflog_write = refdb_reftable_reflog_write;
	backend->parent.reflog_rename = refdb_reftable_reflog_rename;
	backend->parent.reflog_delete = refdb_reftable_reflog_delete;
	backend->parent.compress = refdb_reftable_compress;
	/* TODO: transaction API */

	backend->write_opts.lock_timeout_ms = 100;

	*out = (git_refdb_backend *)backend;
	backend = NULL;

out:
	if (backend)
		git__free(backend);
	git_str_dispose(&dir);
	return error;
}

/*
 * Simple Git Desktop: several references and their logs in one table for each
 * store. See third_party/libgit2-sys/README.md, patch 9.
 */

typedef struct {
	git_repository *repo;
	refdb_reftable_stack *stack;
	const git_reftable_edit *edits;
	size_t edits_len;
	git_vector changes;
	/* the store that this table goes to */
	bool worktree;
	size_t failed;
	/* libgit2's error, where the library's would say less */
	int error;
} refdb_reftable_apply_data;

static bool refdb_reftable_apply_is_here(const refdb_reftable_apply_data *data, const char *refname)
{
	return !git_repository_is_worktree(data->repo) ||
		git_reference__is_per_worktree_ref(refname) == data->worktree;
}

/* What the caller got wrong; everything else depends on the store. */
static int refdb_reftable_apply_check(git_repository *repo, const git_reftable_edit *edit)
{
	git_oid_t type = repo->oid_type;
	bool good = edit->refname != NULL;
	size_t i;
	int valid, error;

	if (edit->expect == GIT_REFTABLE_EXPECT_ID)
		good = good && edit->expect_id.type == type;
	else if (edit->expect == GIT_REFTABLE_EXPECT_SYMBOLIC)
		good = good && edit->expect_target != NULL;

	/* a log moves within its store only */
	if (good && edit->log_from && git_repository_is_worktree(repo))
		good = !git_reference__is_per_worktree_ref(edit->log_from) ==
			!git_reference__is_per_worktree_ref(edit->refname);

	if (edit->change == GIT_REFTABLE_SET_ID)
		good = good && edit->id.type == type && !git_oid_is_zero(&edit->id);
	else if (edit->change == GIT_REFTABLE_SET_SYMBOLIC)
		good = good && edit->target != NULL;

	for (i = 0; good && i < edit->lines_len; i++)
		good = edit->lines[i].old_id.type == type && edit->lines[i].new_id.type == type;

	if (!good) {
		git_error_set(GIT_ERROR_REFERENCE, "invalid change of the reference '%s'",
			edit->refname ? edit->refname : "");
		return GIT_EINVALID;
	}

	if (edit->change != GIT_REFTABLE_SET_ID && edit->change != GIT_REFTABLE_SET_SYMBOLIC)
		return 0;

	if ((error = git_reference_name_is_valid(&valid, edit->refname)) < 0)
		return error;
	if (valid && edit->change == GIT_REFTABLE_SET_SYMBOLIC &&
	    (error = git_reference_name_is_valid(&valid, edit->target)) < 0)
		return error;
	if (!valid) {
		git_error_set(GIT_ERROR_REFERENCE, "'%s' is not a valid reference name", edit->refname);
		return GIT_EINVALIDSPEC;
	}
	return 0;
}

static int refdb_reftable_apply_expect(refdb_reftable_apply_data *data,
				       const git_reftable_edit *edit, bool *exists)
{
	struct reftable_ref_record ref = { 0 };
	const unsigned char *id;
	bool holds = true;
	int error;

	if ((error = reftable_stack_read_ref(data->stack->stack, edit->refname, &ref)) < 0) {
		error = refdb_reftable_error(error, "failed reading reference");
		goto out;
	}
	*exists = (error == 0);
	error = 0;

	switch (edit->expect) {
	case GIT_REFTABLE_EXPECT_ANY:
		break;
	case GIT_REFTABLE_EXPECT_ABSENT:
		holds = !*exists;
		break;
	case GIT_REFTABLE_EXPECT_ID:
		id = *exists ? reftable_ref_record_val1(&ref) : NULL;
		holds = id && !memcmp(id, edit->expect_id.id, git_oid_size(data->repo->oid_type));
		break;
	case GIT_REFTABLE_EXPECT_SYMBOLIC:
		holds = *exists && ref.value_type == REFTABLE_REF_SYMREF &&
			!strcmp(ref.value.symref, edit->expect_target);
		break;
	}

	if (!holds) {
		git_error_set(GIT_ERROR_REFERENCE,
			"old value of reference '%s' does not match", edit->refname);
		error = GIT_EMODIFIED;
	}

out:
	reftable_ref_record_release(&ref);
	return error;
}

/* The edits that change a reference, by name, for `data->changes`. */
static int refdb_reftable_apply_cmp(const void *a, const void *b)
{
	return strcmp(((const git_reftable_edit *) a)->refname, ((const git_reftable_edit *) b)->refname);
}

static int refdb_reftable_apply_key_cmp(const void *name, const void *edit)
{
	return strcmp(name, ((const git_reftable_edit *) edit)->refname);
}

static bool refdb_reftable_apply_deletes(refdb_reftable_apply_data *data, const char *refname)
{
	size_t pos;

	if (git_vector_bsearch2(&pos, &data->changes, refdb_reftable_apply_key_cmp, refname) < 0)
		return false;
	return ((const git_reftable_edit *) git_vector_get(&data->changes, pos))->change == GIT_REFTABLE_DELETE;
}

/*
 * A new reference `a/b` is refused when there is a reference `a` or `a/b/c`
 * that this batch does not delete, or when the batch makes one.
 */
static int refdb_reftable_apply_available(refdb_reftable_apply_data *data, const char *refname)
{
	struct reftable_ref_record ref = { 0 };
	struct reftable_iterator iter = { 0 };
	const git_reftable_edit *other;
	git_str buf = GIT_STR_INIT;
	int error;
	size_t i;

	if ((error = git_str_printf(&buf, "%s/", refname)) < 0)
		goto out;

	/* the first one that this batch makes below it, if any */
	git_vector_bsearch2(&i, &data->changes, refdb_reftable_apply_key_cmp, buf.ptr);
	for (; (other = git_vector_get(&data->changes, i)) != NULL &&
	       !git__prefixcmp(other->refname, buf.ptr); i++) {
		if (other->change == GIT_REFTABLE_DELETE)
			continue;
		git_error_set(GIT_ERROR_REFERENCE,
			"cannot create '%s' and '%s' together", refname, other->refname);
		error = GIT_EDIRECTORY;
		goto out;
	}

	if ((error = reftable_stack_init_ref_iterator(data->stack->stack, &iter)) < 0 ||
	    (error = reftable_iterator_seek_ref(&iter, buf.ptr)) < 0) {
		error = refdb_reftable_error(error, "could not check for nested references");
		goto out;
	}

	while (1) {
		if ((error = reftable_iterator_next_ref(&iter, &ref)) < 0) {
			error = refdb_reftable_error(error, "could not check for nested references");
			goto out;
		}
		if (error > 0 || git__prefixcmp(ref.refname, buf.ptr))
			break;
		if (refdb_reftable_apply_deletes(data, ref.refname))
			continue;

		git_error_set(GIT_ERROR_REFERENCE,
			"cannot create '%s': '%s' exists", refname, ref.refname);
		error = GIT_EDIRECTORY;
		goto out;
	}

	if ((error = git_str_sets(&buf, refname)) < 0)
		goto out;
	while (strchr(buf.ptr, '/')) {
		git_str_rtruncate_at_char(&buf, '/');

		if ((error = reftable_stack_read_ref(data->stack->stack, buf.ptr, &ref)) < 0) {
			error = refdb_reftable_error(error, "could not check for nested references");
			goto out;
		}
		if (error == 0 && !refdb_reftable_apply_deletes(data, buf.ptr)) {
			git_error_set(GIT_ERROR_REFERENCE,
				"cannot create '%s': '%s' exists", refname, buf.ptr);
			error = GIT_EDIRECTORY;
			goto out;
		}
	}
	error = 0;

out:
	reftable_ref_record_release(&ref);
	reftable_iterator_destroy(&iter);
	git_str_dispose(&buf);
	return error;
}

static int refdb_reftable_apply_ref(struct reftable_ref_record *out,
				    refdb_reftable_apply_data *data,
				    const git_reftable_edit *edit, uint64_t update_index)
{
	git_object *object = NULL, *peeled = NULL;
	size_t id_size = git_oid_size(data->repo->oid_type), len;
	git_object_t type;
	git_odb *odb;
	int error = 0;

	/* the name and the target stay the caller's: the record is not released */
	out->refname = (char *) edit->refname;
	out->update_index = update_index;

	switch (edit->change) {
	case GIT_REFTABLE_DELETE:
		out->value_type = REFTABLE_REF_DELETION;
		break;
	case GIT_REFTABLE_SET_SYMBOLIC:
		out->value_type = REFTABLE_REF_SYMREF;
		out->value.symref = (char *) edit->target;
		break;
	default:
		if ((error = git_repository_odb__weakptr(&odb, data->repo)) < 0 ||
		    (error = git_odb_read_header(&len, &type, odb, &edit->id)) < 0)
			break;
		if (type != GIT_OBJECT_TAG) {
			out->value_type = REFTABLE_REF_VAL1;
			memcpy(out->value.val1, edit->id.id, id_size);
			break;
		}
		/* a tag's record holds what it points at, too */
		if ((error = git_object_lookup(&object, data->repo, &edit->id, GIT_OBJECT_TAG)) < 0 ||
		    (error = git_object_peel(&peeled, object, GIT_OBJECT_ANY)) < 0)
			break;
		out->value_type = REFTABLE_REF_VAL2;
		memcpy(out->value.val2.value, edit->id.id, id_size);
		memcpy(out->value.val2.target_value, git_object_id(peeled)->id, id_size);
		break;
	}

	git_object_free(peeled);
	git_object_free(object);
	return error;
}

typedef git_array_t(struct reftable_log_record) refdb_reftable_logs;

static int refdb_reftable_apply_line(refdb_reftable_logs *logs,
				     refdb_reftable_apply_data *data,
				     const char *refname,
				     const git_reftable_log_line *line, uint64_t key)
{
	struct reftable_log_record *record = git_array_alloc(*logs);
	size_t id_size = git_oid_size(data->repo->oid_type);

	GIT_ERROR_CHECK_ALLOC(record);
	memset(record, 0, sizeof(*record));
	record->value_type = REFTABLE_LOG_UPDATE;
	record->update_index = key;
	memcpy(record->value.update.old_hash, line->old_id.id, id_size);
	memcpy(record->value.update.new_hash, line->new_id.id, id_size);
	record->value.update.time = (uint64_t) line->time;
	record->value.update.tz_offset = refdb_reftable_zone_from_minutes(line->offset);
	record->refname = git__strdup(refname);
	record->value.update.name = git__strdup(line->name ? line->name : "");
	record->value.update.email = git__strdup(line->email ? line->email : "");
	record->value.update.message = git__strdup(line->message ? line->message : "");

	if (!record->refname || !record->value.update.name ||
	    !record->value.update.email || !record->value.update.message)
		return -1;
	return 0;
}

static int refdb_reftable_apply_drop(refdb_reftable_logs *logs, const char *refname, uint64_t key)
{
	struct reftable_log_record *record = git_array_alloc(*logs);

	GIT_ERROR_CHECK_ALLOC(record);
	memset(record, 0, sizeof(*record));
	record->value_type = REFTABLE_LOG_DELETION;
	record->update_index = key;
	record->refname = git__strdup(refname);
	GIT_ERROR_CHECK_ALLOC(record->refname);
	return 0;
}

/* Delete the log of `refname`; with `new_name`, that reference gets it. */
static int refdb_reftable_apply_whole_log(refdb_reftable_logs *logs,
					  refdb_reftable_apply_data *data,
					  const char *refname, const char *new_name)
{
	struct reftable_log_record record = { 0 }, *moved;
	struct reftable_iterator iter = { 0 };
	int error;

	if ((error = reftable_stack_init_log_iterator(data->stack->stack, &iter)) < 0 ||
	    (error = reftable_iterator_seek_log(&iter, refname)) < 0) {
		error = refdb_reftable_error(error, "could not read the reflog");
		goto out;
	}

	while (1) {
		if ((error = reftable_iterator_next_log(&iter, &record)) < 0) {
			error = refdb_reftable_error(error, "could not read the reflog");
			goto out;
		}
		if (error > 0 || strcmp(record.refname, refname))
			break;
		if ((error = refdb_reftable_apply_drop(logs, refname, record.update_index)) < 0)
			goto out;
		if (!new_name)
			continue;

		/* the copy takes the record's strings over */
		if ((moved = git_array_alloc(*logs)) == NULL) {
			error = -1;
			goto out;
		}
		*moved = record;
		memset(&record, 0, sizeof(record));
		git__free(moved->refname);
		moved->refname_cap = 0;
		if ((moved->refname = git__strdup(new_name)) == NULL) {
			error = -1;
			goto out;
		}
	}
	error = 0;

out:
	reftable_log_record_release(&record);
	reftable_iterator_destroy(&iter);
	return error;
}

static int refdb_reftable_apply_logs(refdb_reftable_logs *logs, uint64_t *max_index,
				     refdb_reftable_apply_data *data,
				     const git_reftable_edit *edit, uint64_t update_index)
{
	uint64_t next = update_index;
	size_t i;
	int error;

	if (edit->drop_log &&
	    (error = refdb_reftable_apply_whole_log(logs, data, edit->refname, NULL)) < 0)
		return error;
	if (edit->log_from &&
	    (error = refdb_reftable_apply_whole_log(logs, data, edit->log_from, edit->refname)) < 0)
		return error;

	for (i = 0; i < edit->drop_keys_len; i++)
		if ((error = refdb_reftable_apply_drop(logs, edit->refname, edit->drop_keys[i])) < 0)
			return error;

	for (i = 0; i < edit->lines_len; i++) {
		uint64_t key = edit->lines[i].key ? edit->lines[i].key : next++;

		if (edit->lines[i].key >= update_index) {
			git_error_set(GIT_ERROR_REFERENCE,
				"'%s' has no log line to replace with that key", edit->refname);
			return GIT_EINVALID;
		}
		if ((error = refdb_reftable_apply_line(logs, data, edit->refname, &edit->lines[i], key)) < 0)
			return error;
		if (key > *max_index)
			*max_index = key;
	}
	return 0;
}

static int refdb_reftable_apply_table(struct reftable_writer *writer, void *payload)
{
	refdb_reftable_apply_data *data = payload;
	uint64_t update_index = reftable_stack_next_update_index(data->stack->stack);
	uint64_t max_index = update_index;
	refdb_reftable_logs logs = GIT_ARRAY_INIT;
	struct reftable_ref_record *refs = NULL;
	size_t refs_len = 0, i;
	int error = 0;

	refs = git__calloc(data->edits_len, sizeof(*refs));
	if (!refs) {
		error = -1;
		goto out;
	}

	for (i = 0; i < data->edits_len; i++) {
		const git_reftable_edit *edit = &data->edits[i];
		bool exists;

		if (!refdb_reftable_apply_is_here(data, edit->refname))
			continue;
		data->failed = i;

		if ((error = refdb_reftable_apply_expect(data, edit, &exists)) < 0)
			goto out;
		if (!exists && (edit->change == GIT_REFTABLE_SET_ID ||
				edit->change == GIT_REFTABLE_SET_SYMBOLIC) &&
		    (error = refdb_reftable_apply_available(data, edit->refname)) < 0)
			goto out;
		if (edit->change != GIT_REFTABLE_KEEP &&
		    (exists || edit->change != GIT_REFTABLE_DELETE) &&
		    (error = refdb_reftable_apply_ref(&refs[refs_len++], data, edit, update_index)) < 0)
			goto out;
		if ((error = refdb_reftable_apply_logs(&logs, &max_index, data, edit, update_index)) < 0)
			goto out;
	}
	data->failed = SIZE_MAX;

	if ((error = reftable_writer_set_limits(writer, update_index, max_index)) < 0 ||
	    (error = reftable_writer_add_refs(writer, refs, refs_len)) < 0 ||
	    (error = reftable_writer_add_logs(writer, logs.ptr, logs.size)) < 0)
		error = refdb_reftable_error(error, "failed writing the table");

out:
	data->error = error;
	for (i = 0; i < logs.size; i++)
		reftable_log_record_release(&logs.ptr[i]);
	git_array_clear(logs);
	git__free(refs);
	return error;
}

int git_reftable_apply(size_t *failed, git_repository *repo,
		       const git_reftable_edit *edits, size_t edits_len,
		       const git_reftable_options *options)
{
	struct reftable_write_options write_opts = { 0 };
	struct reftable_addition *additions[2] = { NULL, NULL };
	refdb_reftable_apply_data data[2];
	refdb_reftable *backend = NULL;
	git_refdb *refdb;
	size_t i, stores = 0, done = 0;
	int error;

	GIT_ASSERT_ARG(failed);
	GIT_ASSERT_ARG(repo);
	GIT_ASSERT_ARG(edits || !edits_len);

	*failed = SIZE_MAX;
	memset(data, 0, sizeof(data));

	if ((error = git_repository_refdb__weakptr(&refdb, repo)) < 0)
		return error;
	if (!refdb->backend || refdb->backend->init != refdb_reftable_init) {
		git_error_set(GIT_ERROR_REFERENCE, "the repository does not keep its references in reftables");
		return GIT_ENOTSUPPORTED;
	}
	backend = GIT_CONTAINER_OF(refdb->backend, refdb_reftable, parent);

	write_opts.lock_timeout_ms = 100;
	if (options) {
		if (options->lock_timeout_ms)
			write_opts.lock_timeout_ms = options->lock_timeout_ms;
		write_opts.default_permissions = options->permissions;
		write_opts.block_size = options->block_size;
		write_opts.restart_interval = options->restart_interval;
		write_opts.auto_compaction_factor = options->compaction_factor;
		write_opts.skip_index_objects = !!options->skip_index_objects;
	}

	for (i = 0; i < edits_len; i++) {
		if ((error = refdb_reftable_apply_check(repo, &edits[i])) < 0) {
			*failed = i;
			return error;
		}
	}

	/* Lock every store before anything is compared: the shared one first. */
	for (i = 0; i < 2; i++) {
		refdb_reftable_apply_data *d = &data[stores];
		size_t j;

		d->repo = repo;
		d->edits = edits;
		d->edits_len = edits_len;
		d->worktree = (i == 1);
		d->failed = SIZE_MAX;

		if (i == 1 && !git_repository_is_worktree(repo))
			break;
		for (j = 0; j < edits_len && !refdb_reftable_apply_is_here(d, edits[j].refname); j++)
			/* nothing */;
		if (j == edits_len)
			continue;

		stores++;
		if ((error = git_vector_init(&d->changes, 0, refdb_reftable_apply_cmp)) < 0)
			goto out;
		for (j = 0; j < edits_len; j++)
			if (edits[j].change != GIT_REFTABLE_KEEP &&
			    refdb_reftable_apply_is_here(d, edits[j].refname) &&
			    (error = git_vector_insert(&d->changes, (void *) &edits[j])) < 0)
				goto out;
		git_vector_sort(&d->changes);
		for (j = 1; j < d->changes.length; j++) {
			const git_reftable_edit *edit = d->changes.contents[j];

			if (!refdb_reftable_apply_cmp(d->changes.contents[j - 1], edit)) {
				git_error_set(GIT_ERROR_REFERENCE,
					"several changes of the reference '%s'", edit->refname);
				*failed = (size_t) (edit - edits);
				error = GIT_EINVALID;
				goto out;
			}
		}

		if ((error = refdb_reftable_stack_for(&d->stack, backend,
				i ? REFDB_REFTABLE_STACK_WORKTREE : REFDB_REFTABLE_STACK_MAIN)) < 0)
			goto out;
		if ((error = reftable_stack_addition_new(&additions[stores - 1], d->stack->stack, &write_opts)) < 0) {
			error = refdb_reftable_error(error, "failed locking the references");
			goto out;
		}
	}

	for (i = 0; i < stores; i++) {
		if ((error = reftable_addition_add(additions[i], refdb_reftable_apply_table, &data[i])) < 0) {
			*failed = data[i].failed;
			error = data[i].error ? data[i].error :
				refdb_reftable_error(error, "failed writing the table");
			goto out;
		}
	}

	for (i = 0; i < stores; i++) {
		/*
		 * A table that is in the list is written, whatever becomes of
		 * the reload and the merging of tables after it.
		 */
		error = reftable_addition_commit(additions[i]);
		if (error < 0 && !reftable_addition_is_committed(additions[i])) {
			error = refdb_reftable_error(error, "failed writing the list of tables");
			if (done)
				error = GIT_REFTABLE_PARTLY;
			goto out;
		}
		done++;
	}
	error = 0;

out:
	for (i = 0; i < 2; i++) {
		reftable_addition_destroy(additions[i]);
		refdb_reftable_return_stack(backend, data[i].stack);
		git_vector_dispose(&data[i].changes);
	}
	return error;
}

/* A store that no open repository needs to belong to. */
static int refdb_reftable_open_folder(struct reftable_stack **out, const char *folder, git_oid_t oid_type)
{
	struct reftable_stack_options options = { 0 };
	git_str path = GIT_STR_INIT;
	int error;

	*out = NULL;
	options.hash_id = (oid_type == GIT_OID_SHA256) ? REFTABLE_HASH_SHA256 : REFTABLE_HASH_SHA1;
	options.suppress_deletions = 1;

	if ((error = git_str_joinpath(&path, folder, "reftable")) < 0)
		return error;
	error = reftable_new_stack(out, path.ptr, &options);
	git_str_dispose(&path);

	return refdb_reftable_stack_check(*out, folder, error);
}

int git_reftable_read(git_oid *id, git_buf *target, const char *folder,
		      git_oid_t oid_type, const char *refname)
{
	struct reftable_stack *stack = NULL;
	struct reftable_ref_record ref = { 0 };
	int error;

	GIT_ASSERT_ARG(id);
	GIT_ASSERT_ARG(target);
	GIT_ASSERT_ARG(folder);
	GIT_ASSERT_ARG(refname);

	memset(id, 0, sizeof(*id));
	id->type = (unsigned char) oid_type;

	if ((error = refdb_reftable_open_folder(&stack, folder, oid_type)) < 0)
		goto out;

	if ((error = reftable_stack_read_ref(stack, refname, &ref)) < 0) {
		error = refdb_reftable_error(error, "failed reading reference");
	} else if (error > 0) {
		git_error_set(GIT_ERROR_REFERENCE, "reference '%s' not found", refname);
		error = GIT_ENOTFOUND;
	} else if (ref.value_type == REFTABLE_REF_SYMREF) {
		git_str name = GIT_STR_INIT;

		if ((error = git_str_sets(&name, ref.value.symref)) == 0)
			error = git_buf_fromstr(target, &name);
		git_str_dispose(&name);
	} else {
		error = git_oid_from_raw(id, reftable_ref_record_val1(&ref), oid_type);
	}

out:
	reftable_ref_record_release(&ref);
	if (stack)
		reftable_stack_destroy(stack);
	return error;
}

int git_reftable_read_log(const char *folder, git_oid_t oid_type, const char *refname,
			  git_reftable_log_cb callback, void *payload)
{
	struct reftable_stack *stack = NULL;
	struct reftable_log_record record = { 0 };
	struct reftable_iterator iter = { 0 };
	int error;

	GIT_ASSERT_ARG(folder);
	GIT_ASSERT_ARG(refname);
	GIT_ASSERT_ARG(callback);

	if ((error = refdb_reftable_open_folder(&stack, folder, oid_type)) < 0)
		goto out;
	if ((error = reftable_stack_init_log_iterator(stack, &iter)) < 0 ||
	    (error = reftable_iterator_seek_log(&iter, refname)) < 0) {
		error = refdb_reftable_error(error, "could not read the reflog");
		goto out;
	}

	while (1) {
		git_reftable_log_line line = { 0 };

		if ((error = reftable_iterator_next_log(&iter, &record)) < 0) {
			error = refdb_reftable_error(error, "could not read the reflog");
			goto out;
		}
		if (error > 0 || strcmp(record.refname, refname))
			break;

		line.key = record.update_index;
		line.name = record.value.update.name;
		line.email = record.value.update.email;
		line.message = record.value.update.message;
		line.time = (int64_t) record.value.update.time;
		line.offset = refdb_reftable_zone_to_minutes(record.value.update.tz_offset);
		if ((error = git_oid_from_raw(&line.old_id, record.value.update.old_hash, oid_type)) < 0 ||
		    (error = git_oid_from_raw(&line.new_id, record.value.update.new_hash, oid_type)) < 0)
			goto out;
		if ((error = callback(&line, payload)) != 0) {
			git_error_set_after_callback_function(error, "git_reftable_read_log");
			goto out;
		}
	}
	error = 0;

out:
	reftable_log_record_release(&record);
	reftable_iterator_destroy(&iter);
	if (stack)
		reftable_stack_destroy(stack);
	return error;
}

static void *reftable_git_malloc(size_t size)
{
	return git__allocator.gmalloc(size, __FILE__, __LINE__);
}

static void *reftable_git_realloc(void *ptr, size_t new_size)
{
	return git__allocator.grealloc(ptr, new_size, __FILE__, __LINE__);
}

static void reftable_git_free(void *ptr)
{
	git__allocator.gfree(ptr);
}

int git_reftable_global_init(void)
{
	reftable_set_alloc(reftable_git_malloc,
			   reftable_git_realloc,
			   reftable_git_free);
	return 0;
}
