/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "streams/socket.h"

#include "posix.h"
#include "registry.h"
#include "runtime.h"
#include "stream.h"

#ifndef _WIN32
# include <sys/types.h>
# include <sys/socket.h>
# include <sys/select.h>
# include <sys/time.h>
# include <netdb.h>
# include <netinet/in.h>
# include <arpa/inet.h>
# include <netinet/tcp.h>
# ifdef __APPLE__
#  include <sys/socket.h>
# endif
#else
# include <winsock2.h>
# include <ws2tcpip.h>
# ifdef _MSC_VER
#  pragma comment(lib, "ws2_32")
# endif
#endif

int git_socket_stream__connect_timeout = 0;
int git_socket_stream__timeout = 0;

/* Simple Git Desktop: see socket.h, and README.md, patch 30 */
static git_server_wait_cb server_wait_callback;

void git_server_wait_set_callback(git_server_wait_cb callback)
{
	server_wait_callback = callback;
}

bool git_server_wait__asks(void)
{
	return server_wait_callback != NULL;
}

void git_server_wait__tell(int what)
{
	if (server_wait_callback)
		(void)server_wait_callback(what, 0);
}

int git_server_wait__ask(int what, int value)
{
	return server_wait_callback ? server_wait_callback(what, value) : value;
}

/* Simple Git Desktop: README.md, patch 157 */
static git_server_accepted_cb server_accepted_callback;

void git_server_accepted_set_callback(git_server_accepted_cb callback)
{
	server_accepted_callback = callback;
}

bool git_server_accepted__ask(int what, const char *host, unsigned char *sha256)
{
	return server_accepted_callback && host && server_accepted_callback(what, host, sha256) == 1;
}

int git_server_wait__check(uint64_t waited, int limit)
{
	if (server_wait_callback &&
	    server_wait_callback(GIT_SERVER_WAIT_STOP, 0)) {
		git_error_set(GIT_ERROR_NET, "the wait for the server was cancelled");
		return GIT_EUSER;
	}

	/* (0 has no limit of its own: nothing is asked) */
	if (limit > 0 && server_wait_callback)
		limit = server_wait_callback(GIT_SERVER_WAIT_LIMIT, limit);

	return (limit > 0 && waited >= (uint64_t)limit) ? GIT_TIMEOUT : 0;
}

#ifdef GIT_WIN32
static void net_set_error(const char *str)
{
	int error = WSAGetLastError();
	char * win32_error = git_win32_get_error_message(error);

	if (win32_error) {
		git_error_set(GIT_ERROR_NET, "%s: %s", str, win32_error);
		git__free(win32_error);
	} else {
		git_error_set(GIT_ERROR_NET, "%s", str);
	}
}
#else
static void net_set_error(const char *str)
{
	git_error_set(GIT_ERROR_NET, "%s: %s", str, strerror(errno));
}
#endif

static int close_socket(GIT_SOCKET s)
{
	if (s == INVALID_SOCKET)
		return 0;

#ifdef GIT_WIN32
	if (closesocket(s) != 0) {
		net_set_error("could not close socket");
		return -1;
	}

	return 0;
#else
	return close(s);
#endif

}

static int set_nonblocking(GIT_SOCKET s, bool on)
{
#ifdef GIT_WIN32
	unsigned long nonblocking = on;

	if (ioctlsocket(s, FIONBIO, &nonblocking) != 0) {
		net_set_error("could not set socket non-blocking");
		return -1;
	}
#else
	int flags;

	if ((flags = fcntl(s, F_GETFL, 0)) == -1) {
		net_set_error("could not query socket flags");
		return -1;
	}

	flags = on ? (flags | O_NONBLOCK) : (flags & ~O_NONBLOCK);

	if (fcntl(s, F_SETFL, flags) != 0) {
		net_set_error("could not set socket non-blocking");
		return -1;
	}
#endif

	return 0;
}

/* Promote a sockerr to an errno for our error handling routines */
static int handle_sockerr(GIT_SOCKET socket)
{
	int sockerr;
	socklen_t errlen = sizeof(sockerr);

	if (getsockopt(socket, SOL_SOCKET, SO_ERROR,
			(void *)&sockerr, &errlen) < 0)
		return -1;

	if (sockerr == ETIMEDOUT)
		return GIT_TIMEOUT;

	errno = sockerr;
	return -1;
}

GIT_INLINE(bool) connect_would_block(int error)
{
#ifdef GIT_WIN32
	if (error == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK)
		return true;
#endif

	if (error == -1 && errno == EINPROGRESS)
		return true;

	return false;
}

/*
 * Simple Git Desktop: how long an address of the server is tried alone
 * (milliseconds), before the next one is tried as well. curl, which Git uses,
 * waits as long.
 */
#define ADDRESS_ALONE 200

/* The connections that are being made, since `start`, and how the last one that failed did. */
typedef struct {
	struct pollfd *fds;
	unsigned int count;
	uint64_t start;
	int failed;
} connect_tries;

/* How the connection ended whose socket has something to say. */
static int connect_result(const struct pollfd *fd)
{
	if ((fd->revents & (POLLPRI | POLLHUP | POLLERR)))
		return handle_sockerr(fd->fd);

	if ((fd->revents & POLLOUT) != POLLOUT) {
		git_error_set(GIT_ERROR_NET,
			"unknown error while polling for connect: %d",
			fd->revents);
		return -1;
	}

	return 0;
}

/*
 * Simple Git Desktop: tries `address` with the socket `s`, beside those that
 * are being tried; without an address it waits for those (README.md, patch
 * 146). 0: `s` is the first socket that is connected. GIT_RETRY: it is time
 * for the next address. GIT_EUSER or GIT_TIMEOUT: the wait for all of them is
 * over. Otherwise they have all failed.
 */
static int connect_next(
	GIT_SOCKET *s,
	connect_tries *tries,
	const struct addrinfo *address,
	int timeout)
{
	uint64_t begun = git_time_monotonic(), now;
	struct pollfd *fd;
	int error;

	if (address) {
		if ((error = set_nonblocking(*s, true)) == 0 &&
		    (error = connect(*s, address->ai_addr, (socklen_t)address->ai_addrlen)) == 0)
			return 0;

		if (!connect_would_block(error)) {
			close_socket(*s);
			*s = INVALID_SOCKET;
			tries->failed = -1;
			return GIT_RETRY;
		}

		fd = &tries->fds[tries->count++];
		fd->fd = *s;
		fd->events = POLLOUT;
		*s = INVALID_SOCKET;
	}

	while (tries->count > 0) {
		/* in slices, as in `wait_for_socket` */
		if ((error = p_poll(tries->fds, tries->count, GIT_SERVER_WAIT_SLICE)) < 0)
			return -1;

		if (error > 0) {
			for (fd = tries->fds; !fd->revents; fd++)
				/* the first one that is ready */;

			tries->failed = connect_result(fd);
			*s = fd->fd;
			*fd = tries->fds[--tries->count];

			if (!tries->failed)
				return 0;

			close_socket(*s);
			*s = INVALID_SOCKET;

			if (address)
				return GIT_RETRY;

			continue;
		}

		now = git_time_monotonic();

		if ((error = git_server_wait__check(now - tries->start, timeout)) < 0)
			return error;

		if (address && now - begun >= ADDRESS_ALONE)
			return GIT_RETRY;
	}

	return tries->failed;
}

/*
 * Simple Git Desktop: a name lookup can take the system many seconds, and
 * nothing ends it. It gets a thread of its own, which is left to itself when
 * the wait is cancelled; whoever of the two is done last frees what they share.
 */
typedef struct {
	git_thread thread;
	git_atomic32 done, owners;
	char *host, *port;
	struct addrinfo hints, *info;
	int error;
} name_lookup;

static void name_lookup_release(name_lookup *lookup)
{
	if (git_atomic32_dec(&lookup->owners) > 0)
		return;

	if (lookup->info)
		p_freeaddrinfo(lookup->info);

	git__free(lookup->host);
	git__free(lookup->port);
	git__free(lookup);
}

static void *name_lookup_run(void *payload)
{
	name_lookup *lookup = payload;

	lookup->error = p_getaddrinfo(lookup->host, lookup->port,
		&lookup->hints, &lookup->info);

	git_atomic32_set(&lookup->done, 1);
	name_lookup_release(lookup);
	return NULL;
}

static void name_lookup_pause(int milliseconds)
{
#ifdef GIT_WIN32
	Sleep(milliseconds);
#else
	struct timeval pause = { 0, milliseconds * 1000 };
	select(0, NULL, NULL, NULL, &pause);
#endif
}

/* As p_getaddrinfo; or GIT_EUSER in `stop`. */
static int look_up(
	struct addrinfo **info,
	int *stop,
	const char *host,
	const char *port,
	struct addrinfo *hints)
{
	struct addrinfo numeric = *hints;
	uint64_t start = git_time_monotonic();
	name_lookup *lookup;
	int error;

	*stop = 0;

	/* An address in numbers needs no lookup. */
	numeric.ai_flags |= AI_NUMERICHOST;

	if (!git_server_wait__asks() ||
	    p_getaddrinfo(host, port, &numeric, info) == 0 ||
	    (lookup = git__calloc(1, sizeof(name_lookup))) == NULL)
		return *info ? 0 : p_getaddrinfo(host, port, hints, info);

	lookup->hints = *hints;
	lookup->host = git__strdup(host);
	lookup->port = git__strdup(port);
	git_atomic32_set(&lookup->owners, 2);

	if (!lookup->host || !lookup->port ||
	    git_thread_create(&lookup->thread, name_lookup_run, lookup) != 0) {
		git_atomic32_set(&lookup->owners, 1);
		name_lookup_release(lookup);
		return p_getaddrinfo(host, port, hints, info);
	}

	/* nobody waits for its end */
#ifdef GIT_WIN32
	CloseHandle(lookup->thread.thread);
#else
	pthread_detach(lookup->thread.thread);
#endif

	while (!git_atomic32_get(&lookup->done)) {
		uint64_t waited = git_time_monotonic() - start;

		if ((*stop = git_server_wait__check(waited, 0)) != 0) {
			name_lookup_release(lookup);
			return 0;
		}

		name_lookup_pause(waited < 50 ? 1 : 10);
	}

	error = lookup->error;
	*info = lookup->info;
	lookup->info = NULL;
	name_lookup_release(lookup);
	return error;
}

static int socket_connect(git_stream *stream)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	GIT_SOCKET s = INVALID_SOCKET;
	struct addrinfo *info = NULL, *p;
	struct addrinfo hints;
	connect_tries tries = { NULL, 0, 0, -1 };
	int error, stop;

	memset(&hints, 0x0, sizeof(struct addrinfo));
	hints.ai_socktype = SOCK_STREAM;
	hints.ai_family = AF_UNSPEC;

	error = look_up(&info, &stop, st->host, st->port, &hints);

	if (stop)
		return stop;

	if (error != 0) {
		git_error_set(GIT_ERROR_NET,
			   "failed to resolve address for %s: %s",
			   st->host, p_gai_strerror(error));
		return -1;
	}

	for (p = info; p != NULL; p = p->ai_next)
		tries.count++;

	tries.fds = git__calloc(tries.count, sizeof(struct pollfd));
	tries.count = 0;
	tries.start = git_time_monotonic();
	error = tries.fds ? GIT_RETRY : -1;

	for (p = info; p != NULL && error == GIT_RETRY; p = p->ai_next) {
		s = socket(p->ai_family, p->ai_socktype | SOCK_CLOEXEC, p->ai_protocol);

		/* Enable TCP keepalive to detect dead connections */
		if (s != INVALID_SOCKET &&
		    (p->ai_family == AF_INET || p->ai_family == AF_INET6)) {
			int keepalive = 1;
			if (setsockopt(s, SOL_SOCKET, SO_KEEPALIVE,
			               (const char *)&keepalive, sizeof(keepalive)) == 0) {
#ifdef __APPLE__
				/* macOS: Set idle time to 60 seconds */
				int keepidle = 60;
				setsockopt(s, IPPROTO_TCP, TCP_KEEPALIVE,
				          &keepidle, sizeof(keepidle));
				/* Note: TCP_CONNECTIONTIMEOUT (0x20) could also be set */
#if defined(TCP_KEEPINTVL) && defined(TCP_KEEPCNT)
				/* as on Linux (the system's own are 75 seconds and 8 probes) */
				int keepintvl = 10;
				int keepcnt = 3;
				setsockopt(s, IPPROTO_TCP, TCP_KEEPINTVL,
				          &keepintvl, sizeof(keepintvl));
				setsockopt(s, IPPROTO_TCP, TCP_KEEPCNT,
				          &keepcnt, sizeof(keepcnt));
#endif
#elif defined(__linux__)
				/* Linux: Set idle, interval, and count */
				int keepidle = 60;   /* Start probes after 60 seconds */
				int keepintvl = 10;  /* 10 seconds between probes */
				int keepcnt = 3;     /* 3 probes before giving up */
				setsockopt(s, IPPROTO_TCP, TCP_KEEPIDLE,
				          &keepidle, sizeof(keepidle));
				setsockopt(s, IPPROTO_TCP, TCP_KEEPINTVL,
				          &keepintvl, sizeof(keepintvl));
				setsockopt(s, IPPROTO_TCP, TCP_KEEPCNT,
				          &keepcnt, sizeof(keepcnt));
#elif defined(GIT_WIN32)
				/* (two hours without this; ten probes, which is fixed) */
				struct { u_long on, idle, interval; } probes = { 1, 60000, 3000 };
				DWORD got = 0;
				WSAIoctl(s, _WSAIOW(IOC_VENDOR, 4) /* SIO_KEEPALIVE_VALS */,
				         &probes, sizeof(probes), NULL, 0, &got, NULL, NULL);
#endif
			}
		}

		if (s == INVALID_SOCKET)
			continue;

		/*
		 * Simple Git Desktop: a request goes out in several small
		 * writes (its head, then its body). Without this the second
		 * one waits until the server has acknowledged the first,
		 * which a server may put off for 40 ms and more. (curl sets
		 * it for Git, too. A failure only costs time.)
		 * See third_party/libgit2-sys/README.md, patch 23.
		 */
		{
			int nodelay = 1;
			(void)setsockopt(s, IPPROTO_TCP, TCP_NODELAY,
			                 (const char *)&nodelay, sizeof(nodelay));
		}

		error = connect_next(&s, &tries, p, st->parent.connect_timeout);
	}

	if (error == GIT_RETRY)
		error = connect_next(&s, &tries, NULL, st->parent.connect_timeout);

	/* Oops, we couldn't connect to any address */
	if (s == INVALID_SOCKET) {
		if (error == GIT_EUSER)
			goto done;

		if (error == GIT_TIMEOUT)
			git_error_set(GIT_ERROR_NET, "failed to connect to %s: Operation timed out", st->host);
		else
			git_error_set(GIT_ERROR_OS, "failed to connect to %s", st->host);
		error = -1;
		goto done;
	}

	/* (without limits it is a socket that waits, as before) */
	if (!st->parent.timeout && !st->parent.connect_timeout &&
	    (error = set_nonblocking(s, false)) < 0) {
		close_socket(s);
		goto done;
	}

	st->s = s;
	error = 0;

done:
	while (tries.count > 0)
		close_socket(tries.fds[--tries.count].fd);

	git__free(tries.fds);
	p_freeaddrinfo(info);
	return error;
}

/*
 * Simple Git Desktop: waits until the socket is ready for `events`: 1 when it
 * is, GIT_TIMEOUT or GIT_EUSER when the wait is over, -1 for a failure. The
 * wait is cut in slices, so that whoever waits can stop it.
 */
static int wait_for_socket(git_socket_stream *st, short events)
{
	uint64_t start = git_time_monotonic();
	int limit = st->parent.timeout, slice, error;
	struct pollfd fd;

	while (true) {
		slice = git_server_wait__asks() ? GIT_SERVER_WAIT_SLICE : limit;

		if (limit > 0 && slice > limit)
			slice = limit;

		fd.fd = st->s;
		fd.events = events;
		fd.revents = 0;

		if ((error = p_poll(&fd, 1, slice)) != 0)
			return error;

		if ((error = git_server_wait__check(
				git_time_monotonic() - start, limit)) < 0)
			return error;
	}
}

static ssize_t socket_write(
	git_stream *stream,
	const char *data,
	size_t len,
	int flags)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	ssize_t ret;

	GIT_ASSERT(flags == 0);
	GIT_UNUSED(flags);

	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
	if (git_server_wait__check(0, 0) < 0)
		return GIT_EUSER;

	ret = p_send(st->s, data, len, 0);

	if (st->parent.timeout && ret < 0 &&
	    (errno == EAGAIN || errno != EWOULDBLOCK)) {
		ret = wait_for_socket(st, POLLOUT);

		if (ret == 1) {
			ret = p_send(st->s, data, len, 0);
		} else if (ret == GIT_TIMEOUT) {
			git_error_set(GIT_ERROR_NET,
				"could not write to socket: timed out");
			return GIT_TIMEOUT;
		} else if (ret == GIT_EUSER) {
			return GIT_EUSER;
		}
	}

	if (ret < 0) {
		net_set_error("error receiving data from socket");
		return -1;
	}

	return ret;
}

static ssize_t socket_read(
	git_stream *stream,
	void *data,
	size_t len)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	ssize_t ret;

	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
	if (git_server_wait__check(0, 0) < 0)
		return GIT_EUSER;

	ret = p_recv(st->s, data, len, 0);

	if (st->parent.timeout && ret < 0 &&
	    (errno == EAGAIN || errno != EWOULDBLOCK)) {
		ret = wait_for_socket(st, POLLIN);

		if (ret == 1) {
			ret = p_recv(st->s, data, len, 0);
		} else if (ret == GIT_TIMEOUT) {
			git_error_set(GIT_ERROR_NET,
				"could not read from socket: timed out");
			return GIT_TIMEOUT;
		} else if (ret == GIT_EUSER) {
			return GIT_EUSER;
		}
	}

	if (ret < 0) {
		net_set_error("error receiving data from socket");
		return -1;
	}

	return ret;
}

static int socket_close(git_stream *stream)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	int error;

	error = close_socket(st->s);
	st->s = INVALID_SOCKET;

	return error;
}

/*
 * Simple Git Desktop: the end of a connection makes its socket readable, as
 * bytes do.
 */
static int socket_is_quiet(git_stream *stream)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	struct pollfd fd;

	if (st->s == INVALID_SOCKET)
		return 0;

	fd.fd = st->s;
	fd.events = POLLIN;
	fd.revents = 0;

	return p_poll(&fd, 1, 0) == 0;
}

static int socket_has_answer(git_stream *stream)
{
	git_socket_stream *st = (git_socket_stream *) stream;
	char byte;

	return st->s != INVALID_SOCKET && !socket_is_quiet(stream) &&
	       p_recv(st->s, &byte, 1, MSG_PEEK) > 0;
}

static void socket_free(git_stream *stream)
{
	git_socket_stream *st = (git_socket_stream *) stream;

	git__free(st->host);
	git__free(st->port);
	git__free(st);
}

static int default_socket_stream_new(
	git_stream **out,
	const char *host,
	const char *port)
{
	git_socket_stream *st;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(host);
	GIT_ASSERT_ARG(port);

	st = git__calloc(1, sizeof(git_socket_stream));
	GIT_ERROR_CHECK_ALLOC(st);

	st->host = git__strdup(host);
	GIT_ERROR_CHECK_ALLOC(st->host);

	if (port) {
		st->port = git__strdup(port);
		GIT_ERROR_CHECK_ALLOC(st->port);
	}

	st->parent.version = GIT_STREAM_VERSION;
	st->parent.timeout = git_socket_stream__timeout;
	st->parent.connect_timeout = git_socket_stream__connect_timeout;
	st->parent.connect = socket_connect;
	st->parent.write = socket_write;
	st->parent.read = socket_read;
	st->parent.close = socket_close;
	st->parent.free = socket_free;
	st->parent.is_quiet = socket_is_quiet;
	st->parent.has_answer = socket_has_answer;
	st->s = INVALID_SOCKET;

	*out = (git_stream *) st;
	return 0;
}

int git_socket_stream_new(
	git_stream **out,
	const char *host,
	const char *port)
{
	int (*init)(git_stream **, const char *, const char *) = NULL;
	git_stream_registration custom = {0};
	int error;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(host);
	GIT_ASSERT_ARG(port);

	if ((error = git_stream_registry_lookup(&custom, GIT_STREAM_STANDARD)) == 0)
		init = custom.init;
	else if (error == GIT_ENOTFOUND)
		init = default_socket_stream_new;
	else
		return error;

	if (!init) {
		git_error_set(GIT_ERROR_NET, "there is no socket stream available");
		return -1;
	}

	return init(out, host, port);
}

#ifdef GIT_WIN32

static void socket_stream_global_shutdown(void)
{
	WSACleanup();
}

int git_socket_stream_global_init(void)
{
	WORD winsock_version;
	WSADATA wsa_data;

	winsock_version = MAKEWORD(2, 2);

	if (WSAStartup(winsock_version, &wsa_data) != 0) {
		git_error_set(GIT_ERROR_OS, "could not initialize Windows Socket Library");
		return -1;
	}

	if (LOBYTE(wsa_data.wVersion) != 2 ||
	    HIBYTE(wsa_data.wVersion) != 2) {
		git_error_set(GIT_ERROR_SSL, "Windows Socket Library does not support Winsock 2.2");
		return -1;
	}

	return git_runtime_shutdown_register(socket_stream_global_shutdown);
}

#else

#include "stream.h"

int git_socket_stream_global_init(void)
{
	return 0;
}

 #endif
