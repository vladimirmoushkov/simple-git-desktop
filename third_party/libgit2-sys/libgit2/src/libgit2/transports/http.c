/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "common.h"
#include "http.h"

bool git_http__expect_continue = false;

#if defined(GIT_HTTP) && !defined(GIT_HTTPS_WINHTTP)

#include "net.h"
#include "remote.h"
#include "smart.h"
#include "auth.h"
#include "auth_negotiate.h"
#include "auth_ntlm.h"
#include "trace.h"
#include "streams/tls.h"
#include "streams/socket.h"
#include "httpclient.h"
#include "git2/sys/credential.h"

/* Simple Git Desktop: of a push (patch 54) */
#define PUSH_KEEP     (1024 * 1024)      /* what may be sent again, usually */
#define PUSH_KEEP_MAX (16 * 1024 * 1024) /* ... and at most */
#define PUSH_PART     (64 * 1024)        /* between two looks for an answer */

typedef enum {
	HTTP_STATE_NONE = 0,
	HTTP_STATE_SENDING_REQUEST,
	HTTP_STATE_RECEIVING_RESPONSE,
	HTTP_STATE_DONE
} http_state;

typedef struct {
	git_http_method method;
	const char *url;
	const char *request_type;
	const char *response_type;
	unsigned int initial : 1,
	             chunked : 1;
} http_service;

typedef struct {
	git_smart_subtransport_stream parent;
	const http_service *service;
	http_state state;
	unsigned replay_count;
	git_str body; /* Simple Git Desktop: of a POST that can be sent again */
	size_t keep; /* Simple Git Desktop: how much of a push `body` may hold */
} http_stream;

typedef struct {
	git_net_url url;

	git_credential *cred;
	unsigned auth_schemetypes;
	unsigned url_cred_presented : 1;
} http_server;

typedef struct {
	git_smart_subtransport parent;
	transport_smart *owner;

	http_server server;
	http_server proxy;

	git_http_client *http_client;

	/* Simple Git Desktop: what the last request was for */
	const http_service *last_service;
} http_subtransport;

static const http_service upload_pack_ls_service = {
	GIT_HTTP_METHOD_GET, "/info/refs?service=git-upload-pack",
	NULL,
	"application/x-git-upload-pack-advertisement",
	1,
	0
};
static const http_service upload_pack_service = {
	GIT_HTTP_METHOD_POST, "/git-upload-pack",
	"application/x-git-upload-pack-request",
	"application/x-git-upload-pack-result",
	0,
	0
};
static const http_service receive_pack_ls_service = {
	GIT_HTTP_METHOD_GET, "/info/refs?service=git-receive-pack",
	NULL,
	"application/x-git-receive-pack-advertisement",
	1,
	0
};
static const http_service receive_pack_service = {
	GIT_HTTP_METHOD_POST, "/git-receive-pack",
	"application/x-git-receive-pack-request",
	"application/x-git-receive-pack-result",
	0,
	1
};

#define SERVER_TYPE_REMOTE "remote"
#define SERVER_TYPE_PROXY  "proxy"

#define OWNING_SUBTRANSPORT(s) ((http_subtransport *)(s)->parent.subtransport)

static int apply_url_credentials(
	git_credential **cred,
	unsigned int allowed_types,
	const char *username,
	const char *password)
{
	GIT_ASSERT_ARG(username);

	/*
	 * Simple Git Desktop: an address that has a user name and no password is not a sign-in (upstream sent an empty
	 * password first, once per attempt, which counts as a failed sign-in for accounts that lock), and neither is an
	 * empty user name with an empty password. The credentials callback is asked instead.
	 */
	if (!password || (*username == '\0' && *password == '\0'))
		return GIT_PASSTHROUGH;

	if (allowed_types & GIT_CREDENTIAL_USERPASS_PLAINTEXT)
		return git_credential_userpass_plaintext_new(cred, username, password);

	return GIT_PASSTHROUGH;
}

GIT_INLINE(void) free_cred(git_credential **cred)
{
	if (*cred) {
		git_credential_free(*cred);
		(*cred) = NULL;
	}
}

static int handle_auth(
	http_server *server,
	const char *server_type,
	unsigned int allowed_schemetypes,
	unsigned int allowed_credtypes,
	git_credential_acquire_cb callback,
	void *callback_payload)
{
	git_str server_url = GIT_STR_INIT;
	int error = 1;

	if (server->cred)
		free_cred(&server->cred);

	/* Start with URL-specified credentials, if there were any. */
	if ((allowed_credtypes & GIT_CREDENTIAL_USERPASS_PLAINTEXT) &&
	    !server->url_cred_presented &&
	    server->url.username) {
		error = apply_url_credentials(&server->cred, allowed_credtypes, server->url.username, server->url.password);
		server->url_cred_presented = 1;

		/* treat GIT_PASSTHROUGH as if callback isn't set */
		if (error == GIT_PASSTHROUGH)
			error = 1;
	}

	if (error > 0 && callback) {
		if ((error = git_net_url_fmt(&server_url, &server->url)) == 0)
			error = callback(&server->cred, server_url.ptr, server->url.username, allowed_credtypes, callback_payload);

		/* treat GIT_PASSTHROUGH as if callback isn't set */
		if (error == GIT_PASSTHROUGH)
			error = 1;
	}

	if (error > 0) {
		git_error_set(GIT_ERROR_HTTP, "%s authentication required but no callback set", server_type);
		error = GIT_EAUTH;
	}

	if (!error)
		server->auth_schemetypes = allowed_schemetypes;

	git_str_dispose(&server_url);
	return error;
}

/*
 * Simple Git Desktop: none of the challenges is one that this libgit2 can
 * answer. The caller tells these messages apart.
 */
static int unsupported_auth(const char *server_type, unsigned int schemetypes)
{
	if (schemetypes & (GIT_HTTP_AUTH_NTLM | GIT_HTTP_AUTH_NEGOTIATE))
		git_error_set(GIT_ERROR_HTTP, "%s requires a Windows or Kerberos sign-in that we do not support", server_type);
	else if (schemetypes & GIT_HTTP_AUTH_DIGEST)
		git_error_set(GIT_ERROR_HTTP, "%s requires a sign-in with Digest that we do not support", server_type);
	else
		git_error_set(GIT_ERROR_HTTP, "%s requires authentication that we do not support", server_type);

	return GIT_EAUTH;
}

GIT_INLINE(int) handle_remote_auth(
	http_stream *stream,
	git_http_response *response)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;

	if (response->server_auth_credtypes == 0)
		return unsupported_auth("server", response->server_auth_schemetypes);

	/* Otherwise, prompt for credentials. */
	return handle_auth(
		&transport->server,
		SERVER_TYPE_REMOTE,
		response->server_auth_schemetypes,
		response->server_auth_credtypes,
		connect_opts->callbacks.credentials,
		connect_opts->callbacks.payload);
}

GIT_INLINE(int) handle_proxy_auth(
	http_stream *stream,
	git_http_response *response)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;

	if (response->proxy_auth_credtypes == 0)
		return unsupported_auth("proxy", response->proxy_auth_schemetypes);

	/* Otherwise, prompt for credentials. */
	return handle_auth(
		&transport->proxy,
		SERVER_TYPE_PROXY,
		response->proxy_auth_schemetypes, /* Simple Git Desktop: upstream passed the server's */
		response->proxy_auth_credtypes,
		connect_opts->proxy_opts.credentials,
		connect_opts->proxy_opts.payload);
}

static bool allow_redirect(http_stream *stream)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);

	switch (transport->owner->connect_opts.follow_redirects) {
	case GIT_REMOTE_REDIRECT_INITIAL:
		return (stream->service->initial == 1);
	case GIT_REMOTE_REDIRECT_ALL:
		return true;
	default:
		return false;
	}
}

static int handle_response(
	bool *complete,
	http_stream *stream,
	git_http_response *response,
	bool allow_replay)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	int error;

	*complete = false;

	if (allow_replay && git_http_response_is_redirect(response)) {
		if (!response->location) {
			git_error_set(GIT_ERROR_HTTP, "redirect without location");
			return -1;
		}

		if (git_net_url_apply_redirect(&transport->server.url, response->location, allow_redirect(stream), stream->service->url) < 0) {
			return -1;
		}

		return 0;
	} else if (git_http_response_is_redirect(response)) {
		/*
		 * Simple Git Desktop: an answer to the request that carries the body is never followed. When it leads to
		 * another server it is refused by its address, as the first request's redirect is and as WinHTTP's client does.
		 */
		git_net_url moved = GIT_NET_URL_INIT;

		error = response->location ? git_net_url_dup(&moved, &transport->server.url) : 0;

		if (!error && response->location)
			error = git_net_url_apply_redirect(&moved, response->location, true, NULL);

		git_net_url_dispose(&moved);

		if (!error)
			git_error_set(GIT_ERROR_HTTP, "unexpected redirect");

		return -1;
	}

	/* If we're in the middle of challenge/response auth, continue. */
	if (allow_replay && response->resend_credentials) {
		return 0;
	} else if (allow_replay && response->status == GIT_HTTP_STATUS_UNAUTHORIZED) {
		if ((error = handle_remote_auth(stream, response)) < 0)
			return error;

		return git_http_client_skip_body(transport->http_client);
	} else if (allow_replay && response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED) {
		if ((error = handle_proxy_auth(stream, response)) < 0)
			return error;

		return git_http_client_skip_body(transport->http_client);
	} else if (response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED) {
		/* Simple Git Desktop: told apart from the server's question */
		git_error_set(GIT_ERROR_HTTP, "proxy authentication required again");
		return GIT_EAUTH;
	} else if (response->status == GIT_HTTP_STATUS_UNAUTHORIZED) {
		git_error_set(GIT_ERROR_HTTP, "unexpected authentication failure");
		return GIT_EAUTH;
	}

	/*
	 * Simple Git Desktop: a server that limits requests says when it takes the first question, which changes nothing there,
	 * again. The caller reads the part in brackets and cuts it off. No other request gets it.
	 */
	if (response->status == GIT_HTTP_STATUS_TOO_MANY_REQUESTS && stream->service->initial) {
		git_error_set(GIT_ERROR_HTTP, "unexpected http status code: %d [first question; Retry-After: %s]",
			response->status, response->retry_after);
		return -1;
	}

	if (response->status != GIT_HTTP_STATUS_OK) {
		git_error_set(GIT_ERROR_HTTP, "unexpected http status code: %d", response->status);
		return -1;
	}

	/* The response must contain a Content-Type header. */
	if (!response->content_type) {
		git_error_set(GIT_ERROR_HTTP, "no content-type header in response");
		return -1;
	}

	/* The Content-Type header must match our expectation. */
	if (strcmp(response->content_type, stream->service->response_type) != 0) {
		git_error_set(GIT_ERROR_HTTP, "invalid content-type: '%s'", response->content_type);
		return -1;
	}

	*complete = true;
	stream->state = HTTP_STATE_RECEIVING_RESPONSE;
	return 0;
}

static int lookup_proxy(
	bool *out_use,
	http_subtransport *transport)
{
	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;
	const char *proxy;
	git_remote *remote;
	char *config = NULL;
	int error = 0;

	*out_use = false;
	git_net_url_dispose(&transport->proxy.url);

	switch (connect_opts->proxy_opts.type) {
	case GIT_PROXY_SPECIFIED:
		proxy = connect_opts->proxy_opts.url;
		break;

	case GIT_PROXY_AUTO:
		remote = transport->owner->owner;

		error = git_remote__http_proxy(&config, remote, &transport->server.url);

		if (error || !config)
			goto done;

		proxy = config;
		break;

	default:
		return 0;
	}

	if (!proxy || !*proxy ||
	    (error = git_net_url_parse_http(&transport->proxy.url, proxy)) < 0)
		goto done;

	if (!git_net_url_valid(&transport->proxy.url)) {
		git_error_set(GIT_ERROR_HTTP, "invalid URL: '%s'", proxy);
		error = -1;
		goto done;
	}

	*out_use = true;

done:
	git__free(config);
	return error;
}

static bool needs_probe(http_stream *stream)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);

	return (transport->server.auth_schemetypes == GIT_HTTP_AUTH_NTLM ||
	        transport->server.auth_schemetypes == GIT_HTTP_AUTH_NEGOTIATE);
}

static int generate_request(
	git_net_url *url,
	git_http_request *request,
	http_stream *stream,
	size_t len)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	bool use_proxy = false;
	int error;

	if ((error = git_net_url_joinpath(url,
		&transport->server.url, stream->service->url)) < 0 ||
	    (error = lookup_proxy(&use_proxy, transport)) < 0)
		return error;

	request->method = stream->service->method;
	request->url = url;
	request->credentials = transport->server.cred;
	request->proxy = use_proxy ? &transport->proxy.url : NULL;
	request->proxy_credentials = transport->proxy.cred;
	request->custom_headers = &transport->owner->connect_opts.custom_headers;

	if (stream->service->method == GIT_HTTP_METHOD_POST) {
		request->chunked = stream->service->chunked;
		request->content_length = stream->service->chunked ? 0 : len;
		request->content_type = stream->service->request_type;
		request->accept = stream->service->response_type;
		request->expect_continue = git_http__expect_continue;

		/*
		 * Simple Git Desktop: what is pushed is sent once only. A
		 * connection that was idle may be closed already, which shows
		 * only after the request is on its way, so it gets a new one
		 * (unless the sign-in belongs to the connection, or the list
		 * of references has only just come on it).
		 */
		request->new_connection = stream->service->chunked && !needs_probe(stream);
		request->after_the_list = transport->last_service == &receive_pack_ls_service &&
		                          !git_server_wait__ask(GIT_SERVER_WAIT_PUSH_ALONE, 0);
		request->after_a_question = transport->last_service == &receive_pack_service;
	}

	transport->last_service = stream->service;

	return 0;
}

/*
 * Read from an HTTP transport - for the first invocation of this function
 * (ie, when stream->state == HTTP_STATE_NONE), we'll send a GET request
 * to the remote host.  We will stream that data back on all subsequent
 * calls.
 */
static int http_stream_read(
	git_smart_subtransport_stream *s,
	char *buffer,
	size_t buffer_size,
	size_t *out_len)
{
	http_stream *stream = (http_stream *)s;
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_net_url url = GIT_NET_URL_INIT;
	git_net_url proxy_url = GIT_NET_URL_INIT;
	git_http_request request = {0};
	git_http_response response = {0};
	bool complete;
	int error;

	*out_len = 0;

	if (stream->state == HTTP_STATE_NONE) {
		stream->state = HTTP_STATE_SENDING_REQUEST;
		stream->replay_count = 0;
	}

	/*
	 * Formulate the URL, send the request and read the response
	 * headers.  Some of the request body may also be read.
	 */
	while (stream->state == HTTP_STATE_SENDING_REQUEST &&
	       stream->replay_count < GIT_HTTP_REPLAY_MAX) {
		git_net_url_dispose(&url);
		git_net_url_dispose(&proxy_url);
		git_http_response_dispose(&response);

		if ((error = generate_request(&url, &request, stream, 0)) < 0 ||
		    (error = git_http_client_send_request(
			transport->http_client, &request)) < 0 ||
		    (error = git_http_client_read_response(
			    &response, transport->http_client)) < 0 ||
		    (error = handle_response(&complete, stream, &response, true)) < 0) {
			/* Simple Git Desktop: once more, on a new connection */
			if (git_http_client_was_closed(transport->http_client)) {
				git_error_clear();
				continue;
			}

			goto done;
		}

		if (complete)
			break;

		stream->replay_count++;
	}

	if (stream->state == HTTP_STATE_SENDING_REQUEST) {
		git_error_set(GIT_ERROR_HTTP, "too many redirects or authentication replays");
		error = GIT_ERROR; /* not GIT_EAUTH, because the exact cause is unclear */
		goto done;
	}

	GIT_ASSERT(stream->state == HTTP_STATE_RECEIVING_RESPONSE);

	error = git_http_client_read_body(transport->http_client, buffer, buffer_size);

	if (error > 0) {
		*out_len = error;
		error = 0;
	}

done:
	git_net_url_dispose(&url);
	git_net_url_dispose(&proxy_url);
	git_http_response_dispose(&response);

	return error;
}

static int send_probe(http_stream *stream)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_http_client *client = transport->http_client;
	const char *probe = "0000";
	size_t len = 4;
	git_net_url url = GIT_NET_URL_INIT;
	git_http_request request = {0};
	git_http_response response = {0};
	bool complete = false;
	size_t step, steps = 1;
	int error;

	/* NTLM requires a full challenge/response */
	if (transport->server.auth_schemetypes == GIT_HTTP_AUTH_NTLM)
		steps = GIT_AUTH_STEPS_NTLM;

	/*
	 * Send at most two requests: one without any authentication to see
	 * if we get prompted to authenticate.  If we do, send a second one
	 * with the first authentication message.  The final authentication
	 * message with the response will occur with the *actual* POST data.
	 */
	for (step = 0; step < steps && !complete; step++) {
		git_net_url_dispose(&url);
		git_http_response_dispose(&response);

		if ((error = generate_request(&url, &request, stream, len)) < 0 ||
		    (error = git_http_client_send_request(client, &request)) < 0 ||
		    (error = git_http_client_send_body(client, probe, len)) < 0 ||
		    (error = git_http_client_read_response(&response, client)) < 0 ||
		    (error = git_http_client_skip_body(client)) < 0 ||
		    (error = handle_response(&complete, stream, &response, true)) < 0)
			goto done;
	}

done:
	git_http_response_dispose(&response);
	git_net_url_dispose(&url);
	return error;
}

/*
* Write to an HTTP transport - for the first invocation of this function
* (ie, when stream->state == HTTP_STATE_NONE), we'll send a POST request
* to the remote host.  If we're sending chunked data, then subsequent calls
* will write the additional data given in the buffer.  If we're not chunking,
* then the caller should have given us all the data in the original call.
* The caller should call http_stream_read_response to get the result.
*/
static int http_stream_write(
	git_smart_subtransport_stream *s,
	const char *buffer,
	size_t len)
{
	http_stream *stream = GIT_CONTAINER_OF(s, http_stream, parent);
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_net_url url = GIT_NET_URL_INIT;
	git_http_request request = {0};
	git_http_response response = {0};
	bool works;
	int error;

	if (!stream->service->chunked && buffer != stream->body.ptr &&
	    (error = git_str_set(&stream->body, buffer, len)) < 0)
		return error;

	/*
	 * Simple Git Desktop: README.md, patch 131. A server that has no request
	 * can't be at work on it. This may run while an answer is awaited, when
	 * the request goes once more; the wait for the answer goes on after it.
	 */
	works = git_server_wait__ask(GIT_SERVER_WAIT_TALKS, 0) != 0;

again:
	while (stream->state == HTTP_STATE_NONE &&
	       stream->replay_count < GIT_HTTP_REPLAY_MAX) {

		git_net_url_dispose(&url);
		git_http_response_dispose(&response);

		/*
		 * If we're authenticating with a connection-based mechanism
		 * (NTLM, Kerberos), send a "probe" packet.  Servers SHOULD
		 * authenticate an entire keep-alive connection, so ideally
		 * we should not need to authenticate but some servers do
		 * not support this.  By sending a probe packet, we'll be
		 * able to follow up with a second POST using the actual
		 * data (and, in the degenerate case, the authentication
		 * header as well).
		 */
		if (needs_probe(stream) && (error = send_probe(stream)) < 0)
			goto done;

		/* Send the regular POST request. */
		if ((error = generate_request(&url, &request, stream, len)) < 0 ||
		    (error = git_http_client_send_request(
			transport->http_client, &request)) < 0) {
			/*
			 * Simple Git Desktop: once more, on a new connection
			 * (never what is pushed)
			 */
			if (!stream->service->chunked &&
			    git_http_client_was_closed(transport->http_client)) {
				git_error_clear();
				continue;
			}

			goto done;
		}

		if (request.expect_continue &&
		    git_http_client_has_response(transport->http_client)) {
			bool complete;

			/*
			 * If we got a response to an expect/continue, then
			 * it's something other than a 100 and we should
			 * deal with the response somehow.
			 */
			if ((error = git_http_client_read_response(&response, transport->http_client)) < 0 ||
			    (error = handle_response(&complete, stream, &response, true)) < 0)
			    goto done;
		} else {
			stream->state = HTTP_STATE_SENDING_REQUEST;
		}

		stream->replay_count++;
	}

	if (stream->state == HTTP_STATE_NONE) {
		git_error_set(GIT_ERROR_HTTP,
		              "too many redirects or authentication replays");
		error = GIT_ERROR; /* not GIT_EAUTH because the exact cause is unclear */
		goto done;
	}

	GIT_ASSERT(stream->state == HTTP_STATE_SENDING_REQUEST);

	error = git_http_client_send_body(transport->http_client, buffer, len);

	if (error < 0 && !stream->service->chunked &&
	    git_http_client_was_closed(transport->http_client)) {
		git_error_clear();
		stream->state = HTTP_STATE_NONE;
		goto again;
	}

done:
	if (works)
		git_server_wait__tell(GIT_SERVER_WAIT_WORKS);

	git_http_response_dispose(&response);
	git_net_url_dispose(&url);
	return error;
}

/* Simple Git Desktop: does the answer ask for a sign-in? */
static bool is_auth_question(git_http_response *response)
{
	return response->status == GIT_HTTP_STATUS_UNAUTHORIZED ||
	       response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED;
}

/* The sign-in for the request that goes again. With NTLM and Negotiate the next step is there already. */
static int answer_auth_question(http_stream *stream, git_http_response *response)
{
	if (response->resend_credentials)
		return 0;

	return response->status == GIT_HTTP_STATUS_UNAUTHORIZED ?
		handle_remote_auth(stream, response) :
		handle_proxy_auth(stream, response);
}

/* An answer whose rest nobody needs is read to its end, or its connection given up. */
static int leave_answer(git_http_client *client)
{
	int error = git_http_client_skip_body(client);

	if (error < 0 && error != GIT_EUSER) {
		git_error_clear();
		git_http_client_drop_connection(client);
		error = 0;
	}

	return error;
}

/*
 * Simple Git Desktop: README.md, patch 134. A server may show its list to
 * everybody and ask for a sign-in only when objects are asked for. The same
 * question goes again with it. (http_stream_write counts how often.)
 */
static int ask_signed_in(http_stream *stream, git_http_response *response)
{
	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
	bool works = git_server_wait__ask(GIT_SERVER_WAIT_TALKS, 0) != 0;
	int error;

	/* (a server that has answered is not at work: the rest of its answer has the usual limit) */
	if ((error = answer_auth_question(stream, response)) == 0)
		error = leave_answer(client);

	if (works)
		git_server_wait__tell(GIT_SERVER_WAIT_WORKS);

	if (error < 0)
		return error;

	stream->state = HTTP_STATE_NONE;
	return http_stream_write(&stream->parent, stream->body.ptr, stream->body.size);
}

/*
* Read from an HTTP transport after it has been written to.  This is the
* response from a POST request made by http_stream_write.
*/
static int http_stream_read_response(
	git_smart_subtransport_stream *s,
	char *buffer,
	size_t buffer_size,
	size_t *out_len)
{
	http_stream *stream = (http_stream *)s;
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_http_client *client = transport->http_client;
	git_http_response response = {0};
	bool complete;
	int error;

	*out_len = 0;

	while (stream->state == HTTP_STATE_SENDING_REQUEST) {
		git_http_response_dispose(&response);
		error = git_http_client_read_response(&response, client);

		/*
		 * Simple Git Desktop: once more, on a new connection. The
		 * request asks for objects: sending it again changes nothing.
		 */
		if (error < 0 && !stream->service->chunked &&
		    git_http_client_was_closed(client)) {
			git_error_clear();
			stream->state = HTTP_STATE_NONE;

			if ((error = http_stream_write(s, stream->body.ptr, stream->body.size)) < 0)
				goto done;

			error = git_http_client_read_response(&response, client);
		}

		if (!error && !stream->service->chunked && is_auth_question(&response)) {
			if ((error = ask_signed_in(stream, &response)) < 0)
				goto done;

			continue;
		}

		if (error < 0 ||
		    (error = handle_response(&complete, stream, &response, false)) < 0)
		    goto done;

		GIT_ASSERT(complete);
		stream->state = HTTP_STATE_RECEIVING_RESPONSE;
	}

	error = git_http_client_read_body(client, buffer, buffer_size);

	if (error > 0) {
		*out_len = error;
		error = 0;
	}

done:
	git_http_response_dispose(&response);
	return error;
}

/*
 * Simple Git Desktop: what is pushed (README.md, patch 54). A server can be
 * open for reading and ask for a sign-in only here. So a push is collected up
 * to `keep` bytes; when that is all of it, it goes as one request, and the
 * same bytes go again when the answer asks for a sign-in. For a larger one a
 * request of 4 bytes settles the sign-in first, and the push goes out once.
 */

/*
 * The answer to the push, or to the small request. A server that waited too long
 * for the request has not taken it. (Every other status speaks for itself.)
 */
static int push_result(http_stream *stream, git_http_response *response)
{
	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
	bool complete;

	if (response->status == GIT_HTTP_STATUS_REQUEST_TIMEOUT &&
	    !git_http_client_may_be_unasked(client))
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);

	return handle_response(&complete, stream, response, false);
}

/* A question for a sign-in is answered (`again`); the rest is the result. */
static int push_answer(
	bool *again,
	http_stream *stream,
	git_http_response *response)
{
	*again = true;

	if (is_auth_question(response)) {
		/* Whoever asks has taken nothing. */
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
		return answer_auth_question(stream, response);
	}

	*again = false;

	return push_result(stream, response);
}

static int push_too_many(void)
{
	git_error_set(GIT_ERROR_HTTP, "too many redirects or authentication replays");
	return GIT_ERROR; /* not GIT_EAUTH, because the exact cause is unclear */
}

/* The small request. It changes nothing, so it may go more than once. */
static int push_ask(http_stream *stream)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_http_client *client = transport->http_client;
	git_net_url url = GIT_NET_URL_INIT;
	git_http_request request = {0};
	git_http_response response = {0};
	bool again = true;
	int error = 0, tries;

	git_server_wait__tell(GIT_SERVER_WAIT_TALKS);

	for (tries = 0; again && tries < GIT_HTTP_REPLAY_MAX; tries++) {
		git_net_url_dispose(&url);
		git_http_response_dispose(&response);

		if ((error = generate_request(&url, &request, stream, 4)) < 0)
			goto done;

		request.chunked = 0;
		request.content_length = 4;

		/*
		 * It may go on a connection that was idle for longer (patch 122):
		 * where that is closed, it goes once more.
		 */
		request.new_connection = 0;
		request.is_question = 1;

		if ((error = git_http_client_send_request(client, &request)) < 0 ||
		    (error = git_http_client_send_body(client, "0000", 4)) < 0 ||
		    (error = git_http_client_read_response(&response, client)) < 0) {
			/* once more, on a new connection */
			if (git_http_client_was_closed(client)) {
				git_error_clear();
				continue;
			}

			goto done;
		}

		if ((error = leave_answer(client)) < 0)
			goto done;

		if (response.status == GIT_HTTP_STATUS_OK)
			goto done;

		if ((error = push_answer(&again, stream, &response)) < 0)
			goto done;
	}

	error = push_too_many();

done:
	git_http_response_dispose(&response);
	git_net_url_dispose(&url);
	return error;
}

/* Sends a part, until an answer comes that ends the sending. */
static int push_part(
	bool *answered,
	http_stream *stream,
	const char *buffer,
	size_t len)
{
	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
	int error;

	*answered = false;

	while (len) {
		size_t part = min(len, PUSH_PART);

		if ((*answered = git_http_client_was_answered(client, false)))
			return 0;

		if ((error = git_http_client_send_body(client, buffer, part)) < 0) {
			/* why the server closed the connection may be there to read */
			if (error == GIT_EUSER ||
			    !(*answered = git_http_client_was_answered(client, true)))
				return error;

			git_error_clear();
			return 0;
		}

		buffer += part;
		len -= part;
	}

	return 0;
}

/*
 * The request with the push, and what was collected of it: the `whole`, whose
 * answer is read too, or the beginning. As long as `body` has everything that
 * went out, it can go again when a sign-in is asked for.
 */
static int push_start(http_stream *stream, bool whole)
{
	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
	git_http_client *client = transport->http_client;
	git_net_url url = GIT_NET_URL_INIT;
	git_http_request request = {0};
	git_http_response response = {0};
	bool again = true, answered;
	int error = 0, tries;

	for (tries = 0; again && tries < GIT_HTTP_REPLAY_MAX; tries++) {
		git_net_url_dispose(&url);
		git_http_response_dispose(&response);
		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);

		/* (a cancel while the push was collected: nothing of it is out) */
		if ((error = git_server_wait__check(0, 0)) < 0)
			goto done;

		if ((error = generate_request(&url, &request, stream, stream->body.size)) < 0)
			goto done;

		request.chunked = !whole;
		request.content_length = whole ? stream->body.size : 0;
		request.is_push = 1;

		if ((error = git_http_client_send_request(client, &request)) < 0)
			goto done;

		/* (the proxy may have a question before there is a tunnel) */
		answered = git_http_client_has_response(client);

		if (!answered) {
			stream->state = HTTP_STATE_SENDING_REQUEST;

			if ((error = push_part(&answered, stream, stream->body.ptr, stream->body.size)) < 0 ||
			    (!whole && !answered))
				goto done;
		}

		if ((error = git_http_client_read_response(&response, client)) < 0 ||
		    (error = push_answer(&again, stream, &response)) < 0 ||
		    !again)
			goto done;

		/*
		 * A server that refuses a push may close the connection without
		 * a word, and this must not be sent into that: a new one.
		 */
		git_http_client_drop_connection(client);
		stream->state = HTTP_STATE_NONE;
	}

	error = push_too_many();

done:
	/* (whoever pushes can look at the server's list, and send it again) */
	if (error < 0 && whole && git_http_client_was_closed(client))
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_CLOSED);

	git_http_response_dispose(&response);
	git_net_url_dispose(&url);
	return error;
}

/* The answer to a request that can't go again. */
static int push_end(http_stream *stream)
{
	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
	git_http_response response = {0};
	int error;

	if ((error = git_http_client_read_response(&response, client)) == 0)
		error = push_result(stream, &response);

	git_http_response_dispose(&response);
	return error;
}

static int push_stream_write(
	git_smart_subtransport_stream *s,
	const char *buffer,
	size_t len)
{
	http_stream *stream = GIT_CONTAINER_OF(s, http_stream, parent);
	bool answered;
	int error;

	if (stream->state == HTTP_STATE_NONE) {
		if (len <= stream->keep && stream->body.size <= stream->keep - len)
			return git_str_put(&stream->body, buffer, len);

		if ((error = push_ask(stream)) < 0 ||
		    (error = push_start(stream, false)) < 0)
			return error;

		git_str_dispose(&stream->body);
	}

	/* The server is done with it already: its report says how. */
	if (stream->state == HTTP_STATE_RECEIVING_RESPONSE)
		return 0;

	if ((error = push_part(&answered, stream, buffer, len)) < 0)
		return error;

	return answered ? push_end(stream) : 0;
}

static int push_stream_read(
	git_smart_subtransport_stream *s,
	char *buffer,
	size_t buffer_size,
	size_t *out_len)
{
	http_stream *stream = GIT_CONTAINER_OF(s, http_stream, parent);
	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
	int error = 0;

	*out_len = 0;

	if (stream->state == HTTP_STATE_NONE) {
		if ((needs_probe(stream) && (error = push_ask(stream)) < 0) ||
		    (error = push_start(stream, true)) < 0)
			return error;
	} else if (stream->state == HTTP_STATE_SENDING_REQUEST) {
		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);

		if ((error = push_end(stream)) < 0)
			return error;
	}

	if ((error = git_http_client_read_body(client, buffer, buffer_size)) < 0)
		return error;

	*out_len = error;
	return 0;
}

static void http_stream_free(git_smart_subtransport_stream *stream)
{
	http_stream *s = GIT_CONTAINER_OF(stream, http_stream, parent);
	git_str_dispose(&s->body);
	git__free(s);
}

static const http_service *select_service(git_smart_service_t action)
{
	switch (action) {
	case GIT_SERVICE_UPLOADPACK_LS:
		return &upload_pack_ls_service;
	case GIT_SERVICE_UPLOADPACK:
		return &upload_pack_service;
	case GIT_SERVICE_RECEIVEPACK_LS:
		return &receive_pack_ls_service;
	case GIT_SERVICE_RECEIVEPACK:
		return &receive_pack_service;
	}

	return NULL;
}

static int http_action(
	git_smart_subtransport_stream **out,
	git_smart_subtransport *t,
	const char *url,
	git_smart_service_t action)
{
	http_subtransport *transport = GIT_CONTAINER_OF(t, http_subtransport, parent);
	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;
	git_http_client_options opts = {0};
	http_stream *stream;
	const http_service *service;
	int error;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(t);

	*out = NULL;

	/*
	 * If we've seen a redirect then preserve the location that we've
	 * been given.  This is important to continue authorization against
	 * the redirect target, not the user-given source; the endpoint may
	 * have redirected us from HTTP->HTTPS and is using an auth mechanism
	 * that would be insecure in plaintext (eg, HTTP Basic).
	 */
	if (!git_net_url_valid(&transport->server.url) &&
	    (error = git_net_url_parse(&transport->server.url, url)) < 0)
		return error;

	if ((service = select_service(action)) == NULL) {
		git_error_set(GIT_ERROR_HTTP, "invalid action");
		return -1;
	}

	stream = git__calloc(sizeof(http_stream), 1);
	GIT_ERROR_CHECK_ALLOC(stream);

	opts.server_certificate_check_cb = connect_opts->callbacks.certificate_check;
	opts.server_certificate_check_payload = connect_opts->callbacks.payload;
	opts.proxy_certificate_check_cb = connect_opts->proxy_opts.certificate_check;
	opts.proxy_certificate_check_payload = connect_opts->proxy_opts.payload;

	if (transport->http_client) {
		git_http_client_set_options(transport->http_client, &opts);
	} else {
		if (git_http_client_new(&transport->http_client, &opts) < 0)
			return -1;
	}

	stream->service = service;
	stream->parent.subtransport = &transport->parent;

	if (service->method == GIT_HTTP_METHOD_GET) {
		stream->parent.read = http_stream_read;
	} else if (service == &receive_pack_service) {
		stream->parent.write = push_stream_write;
		stream->parent.read = push_stream_read;
		stream->keep = min(max(git_server_wait__ask(GIT_SERVER_WAIT_PUSH_KEEP, PUSH_KEEP), 0), PUSH_KEEP_MAX);
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
	} else {
		stream->parent.write = http_stream_write;
		stream->parent.read = http_stream_read_response;
	}

	stream->parent.free = http_stream_free;

	*out = (git_smart_subtransport_stream *)stream;
	return 0;
}

static int http_close(git_smart_subtransport *t)
{
	http_subtransport *transport = GIT_CONTAINER_OF(t, http_subtransport, parent);

	free_cred(&transport->server.cred);
	free_cred(&transport->proxy.cred);

	transport->server.url_cred_presented = false;
	transport->proxy.url_cred_presented = false;

	git_net_url_dispose(&transport->server.url);
	git_net_url_dispose(&transport->proxy.url);

	/* The call below closes associated file descriptors.  */
	git_http_client_free(transport->http_client);
	transport->http_client = NULL;

	return 0;
}

static void http_free(git_smart_subtransport *t)
{
	http_subtransport *transport = GIT_CONTAINER_OF(t, http_subtransport, parent);

	http_close(t);
	git__free(transport);
}

int git_smart_subtransport_http(git_smart_subtransport **out, git_transport *owner, void *param)
{
	http_subtransport *transport;

	GIT_UNUSED(param);

	GIT_ASSERT_ARG(out);

	transport = git__calloc(sizeof(http_subtransport), 1);
	GIT_ERROR_CHECK_ALLOC(transport);

	transport->owner = (transport_smart *)owner;
	transport->parent.action = http_action;
	transport->parent.close = http_close;
	transport->parent.free = http_free;

	*out = (git_smart_subtransport *) transport;
	return 0;
}

#elif !defined(GIT_HTTP)

#include "git2/sys/transport.h"

int git_smart_subtransport_http(git_smart_subtransport **out, git_transport *owner, void *param)
{
	GIT_UNUSED(out);
	GIT_UNUSED(owner);
	GIT_UNUSED(param);

	git_error_set(GIT_ERROR_INVALID, "cannot create HTTP transport; library was built without HTTP support");
	return -1;
}

#endif /* GIT_HTTP && !GIT_HTTPS_WINHTTP */
