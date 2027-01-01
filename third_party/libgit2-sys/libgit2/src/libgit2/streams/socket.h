/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */
#ifndef INCLUDE_streams_socket_h__
#define INCLUDE_streams_socket_h__

#include "common.h"

#include "stream.h"

typedef struct {
	git_stream parent;
	char *host;
	char *port;
	GIT_SOCKET s;
} git_socket_stream;

extern int git_socket_stream_new(git_stream **out, const char *host, const char *port);

extern int git_socket_stream_global_init(void);

/*
 * Simple Git Desktop: who waits for a server is asked about it, on the thread
 * that waits (README.md, patches 30 and 32).
 */
enum {
	/* May the wait go on? Not 0: no, it ends with GIT_EUSER. */
	GIT_SERVER_WAIT_STOP = 0,
	/* How long may the server be silent now? `value` (milliseconds) is the
	 * usual limit; the answer is the one that counts, 0 for no limit. */
	GIT_SERVER_WAIT_LIMIT = 1,
	/* News: from here silence is what a dead server or connection does. The
	 * answer is 1 when the server was at work until now (patch 131). */
	GIT_SERVER_WAIT_TALKS = 2,
	/* News: what is waited for now can take the server long, in silence: it
	 * counts the objects of a fetch, or checks a pack it was sent. */
	GIT_SERVER_WAIT_WORKS = 3,
	/* News of a push over http (patch 54): nothing of the request with the
	 * pack is out, or all of it was refused for want of a sign-in; */
	GIT_SERVER_WAIT_PUSH_NOTHING = 4,
	/* its first byte goes out now; */
	GIT_SERVER_WAIT_PUSH_SENDING = 5,
	/* its last byte is out. */
	GIT_SERVER_WAIT_PUSH_SENT = 6,
	/* Asked: how many bytes of a push may be kept in memory, so that they can go
	 * again after a sign-in? `value` is the usual limit. */
	GIT_SERVER_WAIT_PUSH_KEEP = 7,
	/* News of a push (patch 122): it went as one request on a connection that
	 * had been used before, which ended without a byte of an answer. */
	GIT_SERVER_WAIT_PUSH_CLOSED = 8,
	/* Asked: must a push go on a connection of its own? `value` is 0, for no. */
	GIT_SERVER_WAIT_PUSH_ALONE = 9,
	/* Asked (patch 128): the oldest version of TLS that a connection may have,
	 * 10 for 1.0 to 13 for 1.3. `value` is the oldest that is taken anyway. */
	GIT_SERVER_WAIT_LEAST_TLS = 10,
	/* News (patch 128): the server and this computer found no version of TLS
	 * for both, or as far as WinHTTP says, no secure connection. */
	GIT_SERVER_WAIT_NO_TLS = 11
};

typedef int (*git_server_wait_cb)(int what, int value);

/* For the whole process, set once before any connection. */
GIT_EXTERN(void) git_server_wait_set_callback(git_server_wait_cb callback);

/* How long one wait lasts at most (milliseconds) before it is asked again. */
#define GIT_SERVER_WAIT_SLICE 50

extern bool git_server_wait__asks(void);

/*
 * Simple Git Desktop: README.md, patch 157. Which certificate of the server
 * `host` has the person accepted? Asked on the thread of the operation, which
 * is for one port. `sha256` has 32 bytes.
 */
enum {
	/* Before the first request: 1 and its SHA-256, or 0 for none. */
	GIT_SERVER_ACCEPTED_KNOWN = 0,
	/* The server showed another one than `sha256`, and nothing was sent. 1 when
	 * the operation may begin again without it, 0 when it has gone by it
	 * before, and ends. */
	GIT_SERVER_ACCEPTED_ANOTHER = 1
};

typedef int (*git_server_accepted_cb)(int what, const char *host, unsigned char *sha256);

GIT_EXTERN(void) git_server_accepted_set_callback(git_server_accepted_cb callback);

extern bool git_server_accepted__ask(int what, const char *host, unsigned char *sha256);
extern void git_server_wait__tell(int what);
/* For a question whose answer is a number; `value` when nobody answers. */
extern int git_server_wait__ask(int what, int value);

/*
 * After `waited` milliseconds of silence: 0 to go on, GIT_EUSER or GIT_TIMEOUT
 * to stop. (`limit` 0: none.)
 */
extern int git_server_wait__check(uint64_t waited, int limit);

#endif
