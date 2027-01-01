/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */
#ifndef INCLUDE_indexer_h__
#define INCLUDE_indexer_h__

#include "common.h"

#include "git2/indexer.h"

extern void git_indexer__set_fsync(git_indexer *idx, int do_fsync);
extern void git_indexer__set_promisor(git_indexer *idx, int promisor);
extern int git_indexer__set_own_pack(git_indexer *idx);
extern void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside);
extern void git_indexer__set_new_pack(git_indexer *idx, git_odb_new_pack_cb callback, void *payload);
extern void git_indexer__set_threads(git_indexer *idx, unsigned int threads, size_t keep_most);

/* The same, with what `pack.threads` and `core.deltaBaseCacheLimit` of the repository say (odb_pack.c) */
extern void git_indexer__use_settings(git_indexer *idx, git_odb *odb);

#endif
