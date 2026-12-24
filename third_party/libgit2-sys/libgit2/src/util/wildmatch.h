/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#ifndef INCLUDE_wildmatch_h__
#define INCLUDE_wildmatch_h__

#include "git2_util.h"

#define WM_CASEFOLD 1
#define WM_PATHNAME 2

#define WM_NOMATCH 1
#define WM_MATCH 0
#define WM_ABORT_ALL -1
#define WM_ABORT_TO_STARSTAR -2
#define WM_GIVEN_UP -3

int wildmatch(const char *pattern, const char *text, unsigned int flags);

/*
 * The same, given up after `*steps` characters looked at (what is left is left there): a pattern with many
 * stars can need more than any computer has. WM_GIVEN_UP then.
 */
int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t *steps);

/*
 * What the matches of one walk, one file or one question may take together
 * beyond what each takes for free (ignore rules, attributes, a status of one
 * path). Zeroed: nothing taken yet, and the usual pool.
 */
typedef struct {
	size_t taken;
	size_t pool;
} git_match_budget;

#define WM_POOL 20000000
#define WM_POOL_SINGLE 2000000

/*
 * WM_MATCH or WM_NOMATCH; GIT_EMATCHLIMIT with the error set when the match
 * takes more than its own allowance and what is left in the pool. An answer
 * that is given up is never "no match".
 */
int wildmatch_pooled(const char *pattern, const char *text, unsigned int flags, git_match_budget *budget);

#endif
