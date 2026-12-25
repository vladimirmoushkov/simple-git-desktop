/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "interrupt.h"

#if defined(_MSC_VER)
static __declspec(thread) git_interrupt *current;
#else
static __thread git_interrupt *current;
#endif

void git_interrupt__begin(git_interrupt *interrupt, int (*ask)(void *payload), void *payload)
{
	interrupt->ask = ask;
	interrupt->payload = payload;
	interrupt->done = 0;
	interrupt->error = 0;
	interrupt->outer = current;
	current = interrupt;
}

void git_interrupt__end(git_interrupt *interrupt)
{
	current = interrupt->outer;
}

bool git_interrupt__asks(void)
{
	return current != NULL;
}

int git_interrupt__check(size_t bytes)
{
	git_interrupt *now = current;

	if (!now)
		return 0;

	/* (asked again when it has stopped, for the error text) */
	if (!now->error && (now->done += bytes) < GIT_INTERRUPT_EVERY)
		return 0;

	now->done = 0;

	if (now->ask(now->payload) < 0)
		now->error = GIT_EUSER;

	return now->error;
}
