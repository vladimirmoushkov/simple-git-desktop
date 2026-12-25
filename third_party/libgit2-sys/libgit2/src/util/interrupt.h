/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */
#ifndef INCLUDE_interrupt_h__
#define INCLUDE_interrupt_h__

#include "git2_util.h"

/*
 * Simple Git Desktop: long work on one large object (unpacking, hashing,
 * compressing, comparing) that can be stopped halfway; see README.md, patch 89.
 *
 * It belongs to the thread that began it, and ends with git_interrupt__end:
 * what other threads do at the same time goes on, and so does everything that
 * was not begun with it.
 */
typedef struct git_interrupt {
	int (*ask)(void *payload); /* less than 0 stops the work; sets the error */
	void *payload;
	size_t done; /* bytes since it was asked */
	int error; /* once stopped it stays so: nobody goes on with half an object */
	struct git_interrupt *outer;
} git_interrupt;

#define GIT_INTERRUPT_EVERY (256 * 1024) /* bytes */

extern void git_interrupt__begin(git_interrupt *interrupt, int (*ask)(void *payload), void *payload);
extern void git_interrupt__end(git_interrupt *interrupt);

/* Can the work of this thread be stopped? */
extern bool git_interrupt__asks(void);

/* After work on so many bytes: 0, or the error that the work ends with. */
extern int git_interrupt__check(size_t bytes);

#endif
