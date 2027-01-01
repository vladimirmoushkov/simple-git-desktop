/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "common.h"

#ifdef GIT_HTTPS_WINHTTP

#include "git2.h"
#include "git2/transport.h"
#include "posix.h"
#include "str.h"
#include "smart.h"
#include "remote.h"
#include "repository.h"
#include "http.h"
#include "git2/sys/credential.h"
#include "streams/socket.h"

#include <wincrypt.h>
#include <winhttp.h>

/* For IInternetSecurityManager zone check */
#include <objbase.h>
#include <urlmon.h>

#define WIDEN2(s) L ## s
#define WIDEN(s) WIDEN2(s)

#define MAX_CONTENT_TYPE_LEN	100
#define WINHTTP_OPTION_PEERDIST_EXTENSION_STATE	109
#define CACHED_POST_BODY_BUF_SIZE	4096
#define UUID_LENGTH_CCH	32
#define TIMEOUT_INFINITE -1
#define DEFAULT_CONNECT_TIMEOUT 60000

/*
 * Simple Git Desktop: the timeouts GIT_OPT_SET_SERVER_CONNECT_TIMEOUT and GIT_OPT_SET_SERVER_TIMEOUT set (the socket
 * stream's, which libssh2 already honours). Upstream's WinHTTP transport ignored them and waited without limit for a
 * silent server. 0 keeps the old values.
 */
extern int git_socket_stream__connect_timeout;
extern int git_socket_stream__timeout;
#ifndef WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH
#define WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH 0
#endif

#ifndef WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_1
# define WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_1 0x00000200
#endif

#ifndef WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2
# define WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 0x00000800
#endif

#ifndef WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3
# define WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3 0x00002000
#endif

#ifndef WINHTTP_NO_CLIENT_CERT_CONTEXT
# define WINHTTP_NO_CLIENT_CERT_CONTEXT NULL
#endif

#ifndef HTTP_STATUS_PERMANENT_REDIRECT
# define HTTP_STATUS_PERMANENT_REDIRECT 308
#endif

#ifndef DWORD_MAX
# define DWORD_MAX 0xffffffff
#endif

static const char *prefix_https = "https://";
static const char *upload_pack_service = "upload-pack";
static const char *upload_pack_ls_service_url = "/info/refs?service=git-upload-pack";
static const char *upload_pack_service_url = "/git-upload-pack";
static const char *receive_pack_service = "receive-pack";
static const char *receive_pack_ls_service_url = "/info/refs?service=git-receive-pack";
static const char *receive_pack_service_url = "/git-receive-pack";
static const wchar_t *get_verb = L"GET";
static const wchar_t *post_verb = L"POST";
static const wchar_t *pragma_nocache = L"Pragma: no-cache";
static const wchar_t *transfer_encoding = L"Transfer-Encoding: chunked";
static const int no_check_cert_flags = SECURITY_FLAG_IGNORE_CERT_CN_INVALID |
	SECURITY_FLAG_IGNORE_CERT_DATE_INVALID |
	SECURITY_FLAG_IGNORE_UNKNOWN_CA;

#if defined(__MINGW32__)
static const CLSID CLSID_InternetSecurityManager_mingw =
	{ 0x7B8A2D94, 0x0AC9, 0x11D1,
	{ 0x89, 0x6C, 0x00, 0xC0, 0x4F, 0xB6, 0xBF, 0xC4 } };
static const IID IID_IInternetSecurityManager_mingw =
	{ 0x79EAC9EE, 0xBAF9, 0x11CE,
	{ 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B } };

# define CLSID_InternetSecurityManager CLSID_InternetSecurityManager_mingw
# define IID_IInternetSecurityManager IID_IInternetSecurityManager_mingw
#endif

#define OWNING_SUBTRANSPORT(s) ((winhttp_subtransport *)(s)->parent.subtransport)

typedef enum {
	GIT_WINHTTP_AUTH_BASIC = 1,
	GIT_WINHTTP_AUTH_NTLM = 2,
	GIT_WINHTTP_AUTH_NEGOTIATE = 4,
	GIT_WINHTTP_AUTH_DIGEST = 8
} winhttp_authmechanism_t;

/*
 * Simple Git Desktop: what a request shares with WinHTTP's own threads. The
 * session is an asynchronous one: every call that has to wait for the server
 * is only begun, and `winhttp_wait` waits for its completion in slices, so
 * that Cancel ends it at once. A cancelled wait closes the request's handle,
 * which WinHTTP allows for asynchronous requests only, and leaves. WinHTTP can
 * go on using what is in here until it says that the handle is gone
 * (HANDLE_CLOSING): so all it reads or writes is in here, and whoever of the
 * two is done last frees it. Nothing else may be touched on its threads (the
 * message of an error belongs to a thread, too).
 */
#define EXCHANGE_BUFFER_SIZE 65536

#define CERTIFICATE_HASH_SIZE 32

/* How often one request is begun, at most, until it has a connection of its session (README.md, patch 158). */
#define CONNECTION_TRIES 64

#ifndef CERT_SHA256_HASH_PROP_ID
# define CERT_SHA256_HASH_PROP_ID 107
#endif

/*
 * The one switch: 0 is the synchronous session of before. Each call then waits
 * by itself on the caller's thread, with WinHTTP's limits, and Cancel is seen
 * between two calls only. (No #if: both ways are always compiled.)
 */
static const int asynchronous = 1;

/* Simple Git Desktop: of a push that may be sent again (as in http.c, patch 54) */
#define PUSH_KEEP     (1024 * 1024)      /* usually */
#define PUSH_KEEP_MAX (16 * 1024 * 1024) /* ... and at most */

typedef struct {
	volatile LONG owners;
	/* the request's handle until somebody closes it */
	PVOID volatile request;
	/* set when the call that was begun has ended */
	HANDLE completed;
	/* how it ended: an error of WinHTTP or 0, and the bytes that moved */
	DWORD error;
	DWORD bytes;
	/* why TLS failed (WINHTTP_CALLBACK_STATUS_FLAG_*) */
	DWORD secure_failure;
	/* counts what WinHTTP reports: the time a server may be silent begins again with each (but for `answer_began`) */
	volatile LONG reports;
	/* README.md, patch 132: this request made a connection; there was a byte of an answer to it */
	volatile LONG connecting;
	volatile LONG answer_began;
	volatile LONG sending_request_reached;
	volatile LONG another_certificate;

	/*
	 * README.md, patch 158: whose request this is, or 0 when Windows sees to it
	 * that its connection is the session's own. A connection that WinHTTP makes
	 * for it is `new_connection` until the request has gone there; one that is
	 * not the session's gets nothing (`not_ours`). WinHTTP sends some requests
	 * more than once by itself: `was_answered` is of the last time.
	 */
	LONG number;
	volatile LONG new_connection;
	volatile LONG not_ours;
	volatile LONG was_answered;
	/*
	 * The certificate accepted for this request so far (its SHA-256), kept until the request has been answered: WinHTTP
	 * sends the later legs of an NTLM or Digest exchange, and resends after a 401, after WinHttpReceiveResponse, and
	 * the certificate of each connection is compared with it in winhttp_status. Written only while no call runs.
	 */
	unsigned char accepted[CERTIFICATE_HASH_SIZE];
	unsigned holds : 1, /* there is one */
		eased : 1; /* no_check_cert_flags are set: that WinHTTP says nothing is no yes (README.md, patch 157) */
	char buffer[EXCHANGE_BUFFER_SIZE];
} winhttp_exchange;

typedef struct {
	git_smart_subtransport_stream parent;
	const char *service;
	const char *service_url;
	const wchar_t *verb;
	HINTERNET request;
	wchar_t *request_uri;
	char *chunk_buffer;
	unsigned chunk_buffer_len;
	HANDLE post_body;
	DWORD post_body_len;
	winhttp_exchange *exchange;
	git_str push; /* Simple Git Desktop: what is pushed, while it can be sent again */
	git_str question; /* Simple Git Desktop: the body of a POST that asks for objects (as `body` in http.c) */
	size_t keep; /* Simple Git Desktop: how much of it `push` may hold */
	size_t handed; /* Simple Git Desktop: how much of `push` WinHTTP was given, the part that failed included */
	unsigned sent_request : 1,
		received_response : 1,
		chunked : 1,
		is_push : 1,
		is_ask : 1, /* the small request before a large push */
		answered : 1, /* the answer to a push is there: nothing more is sent */
		resend : 1, /* WinHTTP wants the request again, for its sign-in */
		signed_in : 1, /* a sign-in was asked for, and there is one */
		cut_off : 1, /* the push broke off once, and was looked into */
		was_asked : 1, /* ... and without a sign-in it is asked for one (patch 162) */
		was_closed : 1, /* the last call failed, as a kept connection had ended (patches 132 and 148) */
		asked_again : 1; /* ... and the question went once more */
} winhttp_stream;

typedef struct {
	git_net_url url;
	git_credential *cred;
	int auth_mechanisms;
	bool url_cred_presented;
} winhttp_server;

typedef struct {
	git_smart_subtransport parent;
	transport_smart *owner;

	winhttp_server server;
	winhttp_server proxy;

	HINTERNET session;
	HINTERNET connection;

	/*
	 * Simple Git Desktop: README.md, patch 157. The accepted certificate that
	 * this session holds: the certificate of each connection is compared with
	 * it before a request is sent there.
	 */
	unsigned char accepted[CERTIFICATE_HASH_SIZE];
	bool holds;
	bool asked; /* whether there is one was asked */

	LONG number; /* see winhttp_exchange */
} winhttp_subtransport;

static int apply_userpass_credentials(HINTERNET request, DWORD target, int mechanisms, git_credential *cred)
{
	git_credential_userpass_plaintext *c = (git_credential_userpass_plaintext *)cred;
	wchar_t *user = NULL, *pass = NULL;
	int user_len = 0, pass_len = 0, error = 0;
	DWORD native_scheme;

	if (mechanisms & GIT_WINHTTP_AUTH_NEGOTIATE) {
		native_scheme = WINHTTP_AUTH_SCHEME_NEGOTIATE;
	} else if (mechanisms & GIT_WINHTTP_AUTH_NTLM) {
		native_scheme = WINHTTP_AUTH_SCHEME_NTLM;
	} else if (mechanisms & GIT_WINHTTP_AUTH_DIGEST) {
		native_scheme = WINHTTP_AUTH_SCHEME_DIGEST;
	} else if (mechanisms & GIT_WINHTTP_AUTH_BASIC) {
		native_scheme = WINHTTP_AUTH_SCHEME_BASIC;
	} else {
		git_error_set(GIT_ERROR_HTTP, "invalid authentication scheme");
		error = GIT_EAUTH;
		goto done;
	}

	/*
	 * Simple Git Desktop: with NTLM or Negotiate an empty user name would make WinHTTP use the signed-in Windows
	 * account (see acquire_url_cred). Basic and Digest accept an empty user name (a token as the password).
	 */
	if ((native_scheme == WINHTTP_AUTH_SCHEME_NEGOTIATE || native_scheme == WINHTTP_AUTH_SCHEME_NTLM) &&
	    (c->username == NULL || c->username[0] == '\0')) {
		git_error_set(GIT_ERROR_HTTP, "an empty user name is not a sign-in for NTLM or Negotiate");
		error = GIT_EAUTH;
		goto done;
	}

	if ((error = user_len = git_utf8_to_16_alloc(&user, c->username)) < 0)
		goto done;

	if ((error = pass_len = git_utf8_to_16_alloc(&pass, c->password)) < 0)
		goto done;

	if (!WinHttpSetCredentials(request, target, native_scheme, user, pass, NULL)) {
		git_error_set(GIT_ERROR_OS, "failed to set credentials");
		error = -1;
	}

done:
	if (user_len > 0)
		git__memzero(user, user_len * sizeof(wchar_t));

	if (pass_len > 0)
		git__memzero(pass, pass_len * sizeof(wchar_t));

	git__free(user);
	git__free(pass);

	return error;
}

static int apply_default_credentials(HINTERNET request, DWORD target, int mechanisms)
{
	DWORD autologon_level = WINHTTP_AUTOLOGON_SECURITY_LEVEL_LOW;
	DWORD native_scheme = 0;

	if ((mechanisms & GIT_WINHTTP_AUTH_NEGOTIATE) != 0) {
		native_scheme = WINHTTP_AUTH_SCHEME_NEGOTIATE;
	} else if ((mechanisms & GIT_WINHTTP_AUTH_NTLM) != 0) {
		native_scheme = WINHTTP_AUTH_SCHEME_NTLM;
	} else {
		git_error_set(GIT_ERROR_HTTP, "invalid authentication scheme");
		return GIT_EAUTH;
	}

	/*
	 * Autologon policy must be "low" to use default creds.
	 * This is safe as the user has explicitly requested it.
	 */
	if (!WinHttpSetOption(request, WINHTTP_OPTION_AUTOLOGON_POLICY, &autologon_level, sizeof(DWORD))) {
		git_error_set(GIT_ERROR_OS, "could not configure logon policy");
		return -1;
	}

	if (!WinHttpSetCredentials(request, target, native_scheme, NULL, NULL, NULL)) {
		git_error_set(GIT_ERROR_OS, "could not configure credentials");
		return -1;
	}

	return 0;
}

static int acquire_url_cred(
	git_credential **cred,
	unsigned int allowed_types,
	const char *username,
	const char *password)
{
	/*
	 * Simple Git Desktop: empty user name and password are not credentials. WinHTTP reads them as "use the signed-in
	 * Windows account" for NTLM and Negotiate, which is how `https://%00:%00@host/` reached the account.
	 */
	if ((allowed_types & GIT_CREDENTIAL_USERPASS_PLAINTEXT) && !(*username == '\0' && *password == '\0'))
		return git_credential_userpass_plaintext_new(cred, username, password);

	/*
	 * Simple Git Desktop: an address with an empty user name and password (`https://%00:%00@host/`, or a
	 * redirect to one) must never turn into the signed-in Windows account. Upstream returned the default
	 * credential here, so the account was sent to whichever server asked for NTLM or Negotiate. The account
	 * is used only when the credentials callback hands out GIT_CREDENTIAL_DEFAULT for a host the person approved.
	 */
	return 1;
}

#if 0
/*
 * Simple Git Desktop: unreachable. Upstream's last resort used the Windows account for any server whose address
 * lies in the My Computer, Intranet or Trusted zone, without asking. acquire_credentials no longer calls it.
 */
static int acquire_fallback_cred(
	git_credential **cred,
	const char *url,
	unsigned int allowed_types)
{
	int error = 1;

	/* If the target URI supports integrated Windows authentication
	 * as an authentication mechanism */
	if (GIT_CREDENTIAL_DEFAULT & allowed_types) {
		wchar_t *wide_url;
		HRESULT hCoInitResult;

		/* Convert URL to wide characters */
		if (git_utf8_to_16_alloc(&wide_url, url) < 0) {
			git_error_set(GIT_ERROR_OS, "failed to convert string to wide form");
			return -1;
		}

		hCoInitResult = CoInitializeEx(NULL, COINIT_MULTITHREADED);

		if (SUCCEEDED(hCoInitResult) || hCoInitResult == RPC_E_CHANGED_MODE) {
			IInternetSecurityManager *pISM;

			/* And if the target URI is in the My Computer, Intranet, or Trusted zones */
			if (SUCCEEDED(CoCreateInstance(&CLSID_InternetSecurityManager, NULL,
				CLSCTX_ALL, &IID_IInternetSecurityManager, (void **)&pISM))) {
				DWORD dwZone;

				if (SUCCEEDED(pISM->lpVtbl->MapUrlToZone(pISM, wide_url, &dwZone, 0)) &&
					(URLZONE_LOCAL_MACHINE == dwZone ||
					URLZONE_INTRANET == dwZone ||
					URLZONE_TRUSTED == dwZone)) {
					git_credential *existing = *cred;

					if (existing)
						existing->free(existing);

					/* Then use default Windows credentials to authenticate this request */
					error = git_credential_default_new(cred);
				}

				pISM->lpVtbl->Release(pISM);
			}

			/* Only uninitialize if the call to CoInitializeEx was successful. */
			if (SUCCEEDED(hCoInitResult))
				CoUninitialize();
		}

		git__free(wide_url);
	}

	return error;
}
#endif

/* Simple Git Desktop: README.md, patch 157. (It touches nothing but the certificate: winhttp_status calls it, too.) */
static bool certificate_hash(unsigned char *out, PCCERT_CONTEXT cert_ctx)
{
	DWORD size = CERTIFICATE_HASH_SIZE;

	return CertGetCertificateContextProperty(cert_ctx, CERT_SHA256_HASH_PROP_ID, out, &size) &&
		size == CERTIFICATE_HASH_SIZE;
}

static int another_certificate(void)
{
	git_error_set(GIT_ERROR_HTTP, "the server presented another certificate than the one that was accepted");
	return GIT_ECERTIFICATE;
}

/*
 * Simple Git Desktop: the exchange holds the server certificate that the check of this request accepted first. After
 * WinHTTP reported a certificate error and the check accepted the certificate anyway, send_request switches the
 * request's certificate checks off and sends it again, on a new connection. That connection would be accepted
 * whoever answers; so a certificate other than the accepted one fails the request.
 */
static int certificate_check(winhttp_stream *s, int valid)
{
	int error;
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	winhttp_exchange *x = s->exchange;
	PCERT_CONTEXT cert_ctx;
	DWORD cert_ctx_size = sizeof(cert_ctx);
	unsigned char hash[CERTIFICATE_HASH_SIZE];
	git_cert_x509 cert;

	/* If there is no override, we should fail if WinHTTP doesn't think it's fine */
	if (t->owner->connect_opts.callbacks.certificate_check == NULL && !valid) {
		if (git_error_last()->klass == GIT_ERROR_NONE)
			git_error_set(GIT_ERROR_HTTP, "unknown certificate check failure");

		return GIT_ECERTIFICATE;
	}

	if (t->owner->connect_opts.callbacks.certificate_check == NULL || git__strcmp(t->server.url.scheme, "https") != 0)
		return 0;

	if (!WinHttpQueryOption(s->request, WINHTTP_OPTION_SERVER_CERT_CONTEXT, &cert_ctx, &cert_ctx_size)) {
		if (valid) {
			git_error_set(GIT_ERROR_OS, "failed to get server certificate");
			return -1;
		}

		/*
		 * Simple Git Desktop: README.md, patch 128. No certificate was refused:
		 * there is none, the two sides did not agree on a connection.
		 */
		if (s->exchange->secure_failure & WINHTTP_CALLBACK_STATUS_FLAG_SECURITY_CHANNEL_ERROR)
			git_server_wait__tell(GIT_SERVER_WAIT_NO_TLS);

		SetLastError(ERROR_WINHTTP_SECURE_FAILURE);
		git_error_set(GIT_ERROR_OS, "no secure connection (status 0x%lx)", s->exchange->secure_failure);
		return -1;
	}

	if (!certificate_hash(hash, cert_ctx)) {
		git_error_set(GIT_ERROR_OS, "failed to get the checksum of the server's certificate");
		CertFreeCertificateContext(cert_ctx);
		return -1;
	}

	if (x->holds && memcmp(x->accepted, hash, sizeof(hash)) != 0) {
		CertFreeCertificateContext(cert_ctx);

		/* Simple Git Desktop: this flag says, too, that nothing was sent: WinHTTP has refused the certificate */
		if (!valid)
			InterlockedExchange(&x->another_certificate, 1);

		return another_certificate();
	}

	git_error_clear();
	cert.parent.cert_type = GIT_CERT_X509;
	cert.data = cert_ctx->pbCertEncoded;
	cert.len = cert_ctx->cbCertEncoded;

	/* Simple Git Desktop: README.md, patch 157. With the flags, WinHTTP has said nothing of it. */
	if (x->eased)
		valid = 0;

	error = t->owner->connect_opts.callbacks.certificate_check((git_cert *) &cert, valid, t->server.url.host, t->owner->connect_opts.callbacks.payload);

	if (error == GIT_PASSTHROUGH)
		error = valid ? 0 : GIT_ECERTIFICATE;

	if (error == 0) {
		memcpy(x->accepted, hash, sizeof(hash));
		x->holds = 1;
	}

	CertFreeCertificateContext(cert_ctx);

	if (error < 0 && git_error_last()->klass == GIT_ERROR_NONE)
		git_error_set(GIT_ERROR_HTTP, "user cancelled certificate check");

	return error;
}

static void winhttp_exchange_release(winhttp_exchange *x)
{
	if (InterlockedDecrement(&x->owners) > 0)
		return;

	CloseHandle(x->completed);
	git__free(x);
}

/* The request's handle is closed once, by whoever comes first. */
static void winhttp_exchange_close(winhttp_exchange *x)
{
	HINTERNET request = InterlockedExchangePointer(&x->request, NULL);

	if (request)
		WinHttpCloseHandle(request);
}

/*
 * WinHTTP cannot be told in the middle of a request that the server may be
 * silent for longer, so it has no limit for an answer, and winhttp_wait has.
 */
static int winhttp_leave_silence_to_us(HINTERNET request)
{
	DWORD none = INFINITE;

	if (!WinHttpSetOption(request, WINHTTP_OPTION_RECEIVE_TIMEOUT, &none, sizeof(none)) ||
	    !WinHttpSetOption(request, WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, &none, sizeof(none))) {
		git_error_set(GIT_ERROR_OS, "failed to set timeouts for WinHTTP");
		return -1;
	}

	return 0;
}

/* For a request that was just opened, after its limits were set. */
static int winhttp_exchange_new(winhttp_stream *s)
{
	winhttp_exchange *x = git__calloc(1, sizeof(winhttp_exchange));
	DWORD_PTR context = (DWORD_PTR)x;

	GIT_ERROR_CHECK_ALLOC(x);
	x->owners = 1;

	if ((x->completed = CreateEventW(NULL, FALSE, FALSE, NULL)) == NULL) {
		git_error_set(GIT_ERROR_OS, "failed to create an event");
		git__free(x);
		return -1;
	}

	/* From here on WinHTTP says when it is done with it (HANDLE_CLOSING). */
	InterlockedIncrement(&x->owners);

	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_CONTEXT_VALUE, &context, sizeof(context))) {
		git_error_set(GIT_ERROR_OS, "failed to set the context of the request");
		InterlockedDecrement(&x->owners);
		winhttp_exchange_release(x);
		return -1;
	}

	x->request = s->request;
	x->number = OWNING_SUBTRANSPORT(s)->number;
	s->exchange = x;
	return asynchronous ? winhttp_leave_silence_to_us(s->request) : 0;
}

static void winhttp_stream_close(winhttp_stream *s)
{
	if (s->chunk_buffer) {
		git__free(s->chunk_buffer);
		s->chunk_buffer = NULL;
	}

	if (s->post_body) {
		CloseHandle(s->post_body);
		s->post_body = NULL;
	}

	if (s->request_uri) {
		git__free(s->request_uri);
		s->request_uri = NULL;
	}

	if (s->exchange) {
		winhttp_exchange_close(s->exchange);
		winhttp_exchange_release(s->exchange);
		s->exchange = NULL;
		s->request = NULL;
	} else if (s->request) {
		WinHttpCloseHandle(s->request);
		s->request = NULL;
	}

	s->sent_request = 0;
	s->answered = 0;
	s->resend = 0;
	s->was_closed = 0;
}

/*
 * Simple Git Desktop: how a call ended (README.md, patch 132). WinHTTP has no
 * error of its own for a kept connection that the server had ended. What it
 * reported tells: this request went on a connection from before, and no byte
 * came back. (Nor does it report a line that is no answer, or an answer that
 * ends within its head. So a question that got one on a kept connection goes
 * once more, too: once, and it changes nothing.)
 *
 * WinHTTP can also give up a kept connection by itself, and calls that a
 * cancel (patch 148). One of the person, or of ours, does not come here with
 * it: winhttp_wait has its own errors for those, and a connection with another
 * certificate says so.
 *
 * And a request that WinHTTP was to send once more, on a connection that is not
 * the session's, may be asked again whoever has made the first one (patch 158).
 */
static int winhttp_ended(winhttp_stream *s, DWORD code)
{
	bool given_up = (code == ERROR_WINHTTP_OPERATION_CANCELLED && !s->exchange->another_certificate);
	bool closed = (code == ERROR_WINHTTP_INVALID_SERVER_RESPONSE || code == ERROR_WINHTTP_CONNECTION_ERROR) &&
		!s->exchange->answer_began;

	if (s->exchange->not_ours)
		s->was_closed = (code != 0);
	else
		s->was_closed = !s->exchange->connecting && (given_up || closed);

	SetLastError(code);
	return code ? -1 : 0;
}

/*
 * Simple Git Desktop: the end of a call that was begun (`begun` is what it
 * returned). 0, or GIT_EUSER after a cancel, when the request is closed, or -1
 * with the error of WinHTTP as the thread's last error. How long the server may
 * be silent is asked here (README.md, patch 32), and ends with the error WinHTTP
 * has for it; its own limits stay for the name, the connection and for sending.
 * Only an answer (`for_answer`) may take a server that works longer: a request
 * is sent from winhttp_stream_read, too, connection and TLS included.
 */
static int winhttp_wait(winhttp_stream *s, BOOL begun, bool for_answer)
{
	winhttp_exchange *x = s->exchange;
	uint64_t start = git_time_monotonic();
	LONG reports = x->reports;
	uint64_t silent;
	DWORD waited;
	int error;

	if (!begun) {
		winhttp_ended(s, GetLastError());
		return -1;
	}

	if (!asynchronous)
		return 0;

	while ((waited = WaitForSingleObject(x->completed, GIT_SERVER_WAIT_SLICE)) == WAIT_TIMEOUT) {
		if (reports != x->reports) {
			reports = x->reports;
			start = git_time_monotonic();
		}

		silent = git_time_monotonic() - start;
		error = git_server_wait__check(silent, for_answer ? git_socket_stream__timeout : 0);

		if (!error && !for_answer && git_socket_stream__timeout > 0 &&
		    silent >= (uint64_t)git_socket_stream__timeout)
			error = GIT_TIMEOUT;

		if (error < 0) {
			winhttp_exchange_close(x);

			if (error != GIT_TIMEOUT)
				return error;

			SetLastError(ERROR_WINHTTP_TIMEOUT);
			return -1;
		}
	}

	if (waited != WAIT_OBJECT_0) {
		DWORD code = GetLastError();

		winhttp_exchange_close(x);
		SetLastError(code);
		return -1;
	}

	return winhttp_ended(s, x->error);
}

/* Before a call is begun: a transfer that never has to wait is asked, too. */
static int winhttp_begin(winhttp_stream *s)
{
	winhttp_exchange *x = s->exchange;
	int error;

	if ((error = git_server_wait__check(0, 0)) < 0) {
		winhttp_exchange_close(x);
		return error;
	}

	/* (closed after a cancel or by winhttp_status: the handle is not used again) */
	if (!x->request) {
		SetLastError(ERROR_WINHTTP_OPERATION_CANCELLED);
		return -1;
	}

	ResetEvent(x->completed);
	x->new_connection = 0;
	x->error = 0;
	x->bytes = 0;
	x->secure_failure = 0;
	return 0;
}

/* Where a call says how many bytes it moved: an asynchronous one in winhttp_status, and nowhere else. */
static DWORD *moved_bytes(winhttp_stream *s)
{
	return asynchronous ? NULL : &s->exchange->bytes;
}

static int winhttp_receive_response(winhttp_stream *s)
{
	int error;

	if ((error = winhttp_begin(s)) < 0)
		return error;

	return winhttp_wait(s, WinHttpReceiveResponse(s->request, 0), true);
}

/*
 * Simple Git Desktop: the next bytes of the answer, as soon as there are any
 * (README.md, patch 96). WinHttpReadData ends when all it was asked for has
 * come, so it is asked for what is there. At the end of the answer nothing is
 * there; it is asked all the same, and says whether that is the end.
 */
static int winhttp_receive_some(winhttp_stream *s, size_t wanted)
{
	winhttp_exchange *x = s->exchange;
	int error;

	/* (without the number of bytes: an asynchronous request says it in winhttp_status) */
	if ((error = winhttp_begin(s)) < 0 ||
	    (error = winhttp_wait(s, WinHttpQueryDataAvailable(s->request, moved_bytes(s)), true)) < 0)
		return error;

	wanted = min(wanted, EXCHANGE_BUFFER_SIZE);

	if (x->bytes > 0)
		wanted = min(wanted, x->bytes);

	if ((error = winhttp_begin(s)) < 0)
		return error;

	return winhttp_wait(s, WinHttpReadData(s->request, x->buffer, (DWORD)wanted, moved_bytes(s)), true);
}

static int apply_credentials(
	HINTERNET request,
	git_net_url *url,
	int target,
	git_credential *creds,
	int mechanisms)
{
	int error = 0;

	GIT_UNUSED(url);

	/* If we have creds, just apply them */
	if (creds && creds->credtype == GIT_CREDENTIAL_USERPASS_PLAINTEXT)
		error = apply_userpass_credentials(request, target, mechanisms, creds);
	else if (creds && creds->credtype == GIT_CREDENTIAL_DEFAULT)
		error = apply_default_credentials(request, target, mechanisms);

	return error;
}

/* Simple Git Desktop: whether no custom header before this one has its name */
static bool is_first_of_its_name(const git_strarray *headers, size_t which)
{
	const char *header = headers->strings[which];
	size_t i, len = strcspn(header, ":");

	for (i = 0; i < which; i++) {
		if (headers->strings[i] &&
		    strcspn(headers->strings[i], ":") == len &&
		    !git__strncasecmp(headers->strings[i], header, len))
			return false;
	}

	return true;
}

static int winhttp_stream_connect(winhttp_stream *s)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	git_str buf = GIT_STR_INIT;
	char *proxy_url = NULL;
	wchar_t ct[MAX_CONTENT_TYPE_LEN];
	LPCWSTR types[] = { L"*/*", NULL };
	BOOL peerdist = FALSE;
	int error = -1;
	unsigned long disable_redirects = WINHTTP_DISABLE_REDIRECTS;
	int default_timeout = git_socket_stream__timeout > 0 ? git_socket_stream__timeout : TIMEOUT_INFINITE;
	int default_connect_timeout =
		git_socket_stream__connect_timeout > 0 ? git_socket_stream__connect_timeout : DEFAULT_CONNECT_TIMEOUT;
	DWORD autologon_policy = WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH;

	const char *service_url = s->service_url;
	size_t i;
	const git_proxy_options *proxy_opts;

	/* If path already ends in /, remove the leading slash from service_url */
	if ((git__suffixcmp(t->server.url.path, "/") == 0) && (git__prefixcmp(service_url, "/") == 0))
		service_url++;
	/* Prepare URL */
	git_str_printf(&buf, "%s%s", t->server.url.path, service_url);

	if (git_str_oom(&buf))
		return -1;

	/* Convert URL to wide characters */
	if (git_utf8_to_16_alloc(&s->request_uri, git_str_cstr(&buf)) < 0) {
		git_error_set(GIT_ERROR_OS, "failed to convert string to wide form");
		goto on_error;
	}

	/* Establish request */
	s->request = WinHttpOpenRequest(
			t->connection,
			s->verb,
			s->request_uri,
			NULL,
			WINHTTP_NO_REFERER,
			types,
			git__strcmp(t->server.url.scheme, "https") == 0 ? WINHTTP_FLAG_SECURE : 0);

	if (!s->request) {
		git_error_set(GIT_ERROR_OS, "failed to open request");
		goto on_error;
	}

	/* Never attempt default credentials; we'll provide them explicitly. */
	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_AUTOLOGON_POLICY, &autologon_policy, sizeof(DWORD))) {
		/* Simple Git Desktop: upstream left the request open, and the next call went on without the setting */
		git_error_set(GIT_ERROR_OS, "could not configure logon policy");
		goto on_error;
	}

	if (!WinHttpSetTimeouts(s->request, default_timeout, default_connect_timeout, default_timeout, default_timeout)) {
		git_error_set(GIT_ERROR_OS, "failed to set timeouts for WinHTTP");
		goto on_error;
	}

	if (winhttp_exchange_new(s) < 0)
		goto on_error;

	proxy_opts = &t->owner->connect_opts.proxy_opts;
	if (proxy_opts->type == GIT_PROXY_AUTO) {
		/* Set proxy if necessary */
		if (git_remote__http_proxy(&proxy_url, t->owner->owner, &t->server.url) < 0)
			goto on_error;
	}
	else if (proxy_opts->type == GIT_PROXY_SPECIFIED) {
		proxy_url = git__strdup(proxy_opts->url);
		GIT_ERROR_CHECK_ALLOC(proxy_url);
	}

	if (proxy_url && *proxy_url) {
		git_str processed_url = GIT_STR_INIT;
		WINHTTP_PROXY_INFO proxy_info;
		wchar_t *proxy_wide;

		git_net_url_dispose(&t->proxy.url);

		if ((error = git_net_url_parse_http(&t->proxy.url, proxy_url)) < 0)
			goto on_error;

		if (!git_net_url_valid(&t->proxy.url)) {
			git_error_set(GIT_ERROR_HTTP, "invalid URL: '%s'", proxy_url);
			error = -1;
			goto on_error;
		}

		git_str_puts(&processed_url, t->proxy.url.scheme);
		git_str_PUTS(&processed_url, "://");

		if (git_net_url_is_ipv6(&t->proxy.url))
			git_str_putc(&processed_url, '[');

		git_str_puts(&processed_url, t->proxy.url.host);

		if (git_net_url_is_ipv6(&t->proxy.url))
			git_str_putc(&processed_url, ']');

		if (!git_net_url_is_default_port(&t->proxy.url))
			git_str_printf(&processed_url, ":%s", t->proxy.url.port);

		if (git_str_oom(&processed_url)) {
			error = -1;
			goto on_error;
		}

		/* Convert URL to wide characters */
		error = git_utf8_to_16_alloc(&proxy_wide, processed_url.ptr);
		git_str_dispose(&processed_url);
		if (error < 0)
			goto on_error;

		proxy_info.dwAccessType = WINHTTP_ACCESS_TYPE_NAMED_PROXY;
		proxy_info.lpszProxy = proxy_wide;
		proxy_info.lpszProxyBypass = NULL;

		if (!WinHttpSetOption(s->request,
			WINHTTP_OPTION_PROXY,
			&proxy_info,
			sizeof(WINHTTP_PROXY_INFO))) {
			git_error_set(GIT_ERROR_OS, "failed to set proxy");
			git__free(proxy_wide);
			/*
			 * Simple Git Desktop: `error` holds the length of the converted
			 * address here. Upstream returned that as a success, and the
			 * request went to the server without the proxy.
			 */
			error = -1;
			goto on_error;
		}

		git__free(proxy_wide);

		if ((error = apply_credentials(s->request, &t->proxy.url, WINHTTP_AUTH_TARGET_PROXY, t->proxy.cred, t->proxy.auth_mechanisms)) < 0)
			goto on_error;
	}

	/* Simple Git Desktop: the steps below go to on_error without setting it */
	error = -1;

	/* Disable WinHTTP redirects so we can handle them manually. Why, you ask?
	 * http://social.msdn.microsoft.com/Forums/windowsdesktop/en-US/b2ff8879-ab9f-4218-8f09-16d25dff87ae
	 */
	/*
	 * Simple Git Desktop: while no credential for the server (and none for a proxy) is set, WinHTTP's own
	 * authentication is off too. With it on, WinHTTP answers a Negotiate or NTLM challenge by itself and sends the first
	 * message of the Windows account before the person approved it. The challenge is read from the response headers
	 * instead (parse_unauthorized_response), and the credential that is set afterwards (a password, or the Windows
	 * account once approved) turns it back on for the replay.
	 */
	if (!t->server.cred && !t->proxy.cred)
		disable_redirects |= WINHTTP_DISABLE_AUTHENTICATION;

	if (!WinHttpSetOption(s->request,
		WINHTTP_OPTION_DISABLE_FEATURE,
		&disable_redirects,
		sizeof(disable_redirects))) {
			git_error_set(GIT_ERROR_OS, "failed to disable redirects");
			error = -1;
			goto on_error;
	}

	/* Strip unwanted headers (X-P2P-PeerDist, X-P2P-PeerDistEx) that WinHTTP
	 * adds itself. This option may not be supported by the underlying
	 * platform, so we do not error-check it */
	WinHttpSetOption(s->request,
		WINHTTP_OPTION_PEERDIST_EXTENSION_STATE,
		&peerdist,
		sizeof(peerdist));

	/* Send Pragma: no-cache header */
	if (!WinHttpAddRequestHeaders(s->request, pragma_nocache, (ULONG) -1L, WINHTTP_ADDREQ_FLAG_ADD)) {
		git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
		goto on_error;
	}

	if (post_verb == s->verb) {
		/* Send Content-Type and Accept headers -- only necessary on a POST */
		git_str_clear(&buf);
		if (git_str_printf(&buf,
			"Content-Type: application/x-git-%s-request",
			s->service) < 0)
			goto on_error;

		if (git_utf8_to_16(ct, MAX_CONTENT_TYPE_LEN, git_str_cstr(&buf)) < 0) {
			git_error_set(GIT_ERROR_OS, "failed to convert content-type to wide characters");
			goto on_error;
		}

		if (!WinHttpAddRequestHeaders(s->request, ct, (ULONG)-1L,
			WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
			git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
			goto on_error;
		}

		git_str_clear(&buf);
		if (git_str_printf(&buf,
			"Accept: application/x-git-%s-result",
			s->service) < 0)
			goto on_error;

		if (git_utf8_to_16(ct, MAX_CONTENT_TYPE_LEN, git_str_cstr(&buf)) < 0) {
			git_error_set(GIT_ERROR_OS, "failed to convert accept header to wide characters");
			goto on_error;
		}

		if (!WinHttpAddRequestHeaders(s->request, ct, (ULONG)-1L,
			WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
			git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
			goto on_error;
		}
	}

	for (i = 0; i < t->owner->connect_opts.custom_headers.count; i++) {
		if (t->owner->connect_opts.custom_headers.strings[i]) {
			wchar_t *custom_header_wide = NULL;

			git_str_clear(&buf);
			git_str_puts(&buf, t->owner->connect_opts.custom_headers.strings[i]);

			/* Convert header to wide characters */
			if ((error = git_utf8_to_16_alloc(&custom_header_wide, git_str_cstr(&buf))) < 0)
				goto on_error;

			/*
			 * Simple Git Desktop: the first one of its name replaces what
			 * is there, the others are added. Upstream replaced the ones
			 * before it, and only the last one of a name was sent.
			 */
			if (!WinHttpAddRequestHeaders(s->request, custom_header_wide, (ULONG)-1L,
				WINHTTP_ADDREQ_FLAG_ADD |
				(is_first_of_its_name(&t->owner->connect_opts.custom_headers, i) ?
					WINHTTP_ADDREQ_FLAG_REPLACE : 0))) {
				/* Simple Git Desktop: which one, and Windows' code; never what is in it */
				DWORD code = GetLastError();
				git_error_set(GIT_ERROR_OS, "failed to add header %u of http.extraHeader (Windows error %lu)",
					(unsigned int)i + 1, code);
				git__free(custom_header_wide);
				/* Simple Git Desktop: it holds the header's length (see the proxy above) */
				error = -1;
				goto on_error;
			}

			git__free(custom_header_wide);
		}
	}

	if ((error = apply_credentials(s->request, &t->server.url, WINHTTP_AUTH_TARGET_SERVER, t->server.cred, t->server.auth_mechanisms)) < 0)
		goto on_error;

	/* We've done everything up to calling WinHttpSendRequest. */

	error = 0;

on_error:
	if (error < 0)
		winhttp_stream_close(s);

	git__free(proxy_url);
	git_str_dispose(&buf);
	return error;
}

/* Whether `token` (of `length` characters) is the authentication scheme `name`, in any case. */
static int auth_scheme_is(const wchar_t *token, size_t length, const wchar_t *name)
{
	size_t name_length = wcslen(name);

	return length == name_length && _wcsnicmp(token, name, length) == 0;
}

/*
 * Simple Git Desktop: reads the schemes of the server's (or the proxy's) challenge from the response headers
 * (WWW-Authenticate, Proxy-Authenticate). WinHttpQueryAuthSchemes does not answer while WinHTTP's own authentication is
 * off (see winhttp_stream_connect), and the schemes are all that is needed here.
 */
static int parse_unauthorized_response(
	int *allowed_types,
	int *allowed_mechanisms,
	HINTERNET request,
	int proxy)
{
	DWORD query = proxy ? WINHTTP_QUERY_PROXY_AUTHENTICATE : WINHTTP_QUERY_WWW_AUTHENTICATE;
	DWORD index = 0;
	int supported = 0;
	int header;

	*allowed_types = 0;
	*allowed_mechanisms = 0;

	for (header = 0; header < 16; header++) {
		wchar_t value[1024];
		DWORD size = sizeof(value) - sizeof(wchar_t);
		const wchar_t *p, *token = NULL;
		int quoted = 0, at_start = 1;

		if (!WinHttpQueryHeaders(request, query, WINHTTP_HEADER_NAME_BY_INDEX, value, &size, &index))
			break;

		value[size / sizeof(wchar_t)] = L'\0';

		/* words that are not inside quotes and start a challenge: after the start or a comma */
		for (p = value;; p++) {
			wchar_t c = *p;

			if (quoted) {
				if (c == L'"')
					quoted = 0;
				else if (c == L'\\' && p[1])
					p++;
				if (!c)
					break;
				continue;
			}

			if (c == L'"') {
				quoted = 1;
				token = NULL;
				continue;
			}

			if (c == L' ' || c == L'\t' || c == L',' || c == L'\0') {
				if (token && at_start) {
					size_t length = (size_t)(p - token);

					if (auth_scheme_is(token, length, L"NTLM"))
						supported |= GIT_WINHTTP_AUTH_NTLM;
					else if (auth_scheme_is(token, length, L"Negotiate"))
						supported |= GIT_WINHTTP_AUTH_NEGOTIATE;
					else if (auth_scheme_is(token, length, L"Basic"))
						supported |= GIT_WINHTTP_AUTH_BASIC;
					else if (auth_scheme_is(token, length, L"Digest"))
						supported |= GIT_WINHTTP_AUTH_DIGEST;
				}

				if (token)
					at_start = 0;

				if (c == L',')
					at_start = 1;

				token = NULL;

				if (!c)
					break;
				continue;
			}

			if (!token)
				token = p;
		}
	}

	if (supported & GIT_WINHTTP_AUTH_NTLM) {
		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
		*allowed_types |= GIT_CREDENTIAL_DEFAULT;
		*allowed_mechanisms |= GIT_WINHTTP_AUTH_NTLM;
	}

	if (supported & GIT_WINHTTP_AUTH_NEGOTIATE) {
		*allowed_types |= GIT_CREDENTIAL_DEFAULT;
		*allowed_mechanisms |= GIT_WINHTTP_AUTH_NEGOTIATE;
	}

	if (supported & GIT_WINHTTP_AUTH_BASIC) {
		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
		*allowed_mechanisms |= GIT_WINHTTP_AUTH_BASIC;
	}

	if (supported & GIT_WINHTTP_AUTH_DIGEST) {
		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
		*allowed_mechanisms |= GIT_WINHTTP_AUTH_DIGEST;
	}

	return 0;
}

/* Simple Git Desktop: README.md, patch 158 (the engine knows these words) */
static int taken_by_others(void)
{
	git_error_set(GIT_ERROR_HTTP, "the connections were taken by other operations");
	return -1;
}

/*
 * Simple Git Desktop: a WinHTTP operation that failed. A timeout (ERROR_WINHTTP_TIMEOUT) is GIT_TIMEOUT, so the caller
 * tells it by the code and not by the words of a system message; anything else is the usual OS error.
 */
static int winhttp_failure(winhttp_stream *s, int error, const char *what, DWORD code)
{
	/* (its message is set) */
	if (error == GIT_EUSER)
		return error;

	/*
	 * README.md, patch 158: WinHTTP was to send the request once more by itself,
	 * on a connection that is not the session's. After an answer it does so for
	 * a sign-in only, and whoever asks for one has taken nothing. Without one,
	 * the session's own connection had ended, and what the server has got of
	 * the request is as open as ever.
	 */
	if (s->exchange->not_ours && s->exchange->was_answered) {
		if (s->is_push && !s->is_ask)
			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);

		return taken_by_others();
	} else if (s->exchange->not_ours) {
		code = ERROR_WINHTTP_CONNECTION_ERROR;
	}

	if (code == ERROR_WINHTTP_TIMEOUT) {
		git_error_set(GIT_ERROR_HTTP, "the request timed out (%s)", what);
		return GIT_TIMEOUT;
	}

	/* (README.md, patch 128) */
	if (code == ERROR_WINHTTP_SECURE_CHANNEL_ERROR)
		git_server_wait__tell(GIT_SERVER_WAIT_NO_TLS);

	SetLastError(code);
	git_error_set(GIT_ERROR_OS, "%s", what);
	return -1;
}

/*
 * Simple Git Desktop: a write to the request that failed. A server that answers before it has read the whole body (a 500
 * after a replayed POST, say) makes the write fail with "The parameter is incorrect"; the answer is what the person needs.
 * When the response can be read and is not a 200, the error is the usual "request failed with status code".
 */
static int winhttp_write_failure(winhttp_stream *s, int error, const char *what, DWORD code)
{
	DWORD status_code = 0, status_code_length = sizeof(status_code);
	bool was_closed = s->was_closed;

	if (error == GIT_EUSER)
		return error;

	if (code != ERROR_WINHTTP_TIMEOUT &&
		(error = winhttp_receive_response(s)) == 0 &&
		WinHttpQueryHeaders(s->request,
			WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
			WINHTTP_HEADER_NAME_BY_INDEX,
			&status_code, &status_code_length,
			WINHTTP_NO_HEADER_INDEX) &&
		status_code != HTTP_STATUS_OK) {
		git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
		return -1;
	}

	/* (there was no answer: what the write had met stands) */
	if (was_closed && !s->exchange->answer_began)
		s->was_closed = 1;

	return winhttp_failure(s, error, what, code);
}

/*
 * Simple Git Desktop: waits for the answer. With NTLM, Negotiate and Digest
 * WinHTTP can want a request with a body again on the same handle, because the
 * server has only gone on with the sign-in (README.md, patches 55 and 161).
 */
static int receive_or_resend(winhttp_stream *s)
{
	int error = winhttp_receive_response(s);

	if (error == -1 && GetLastError() == ERROR_WINHTTP_RESEND_REQUEST) {
		s->resend = 1;
		error = 0;
	}

	if (!error)
		s->answered = 1;

	return error;
}

/* One part of a push. When it can't be sent the server may have answered already, and that says why. */
static int push_buffer(winhttp_stream *s, size_t len, const char *what)
{
	winhttp_exchange *x = s->exchange;
	DWORD code;
	int error;

	if (s->answered)
		return 0;

	if ((error = winhttp_begin(s)) == 0) {
		if (!s->is_ask)
			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENDING);

		s->handed += len;
		error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false);
	}

	if (!error) {
		GIT_ASSERT(x->bytes == (DWORD)len);
		return 0;
	}

	code = GetLastError();

	if (error == GIT_EUSER || code == ERROR_WINHTTP_TIMEOUT)
		return winhttp_failure(s, error, what, code);

	if ((error = receive_or_resend(s)) == 0 || error == GIT_EUSER)
		return error;

	return winhttp_failure(s, -1, what, code);
}

/* Sends what is in the exchange's buffer. */
static int send_buffer(winhttp_stream *s, size_t len, const char *what)
{
	winhttp_exchange *x = s->exchange;
	int error;

	if (s->is_push)
		return push_buffer(s, len, what);

	if ((error = winhttp_begin(s)) < 0 ||
	    (error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false)) < 0)
		return winhttp_write_failure(s, error, what, GetLastError());

	GIT_ASSERT(x->bytes == (DWORD)len);
	return 0;
}

/* Fills the exchange's buffer, and sends it whenever it is full. */
static int send_buffered(winhttp_stream *s, size_t *filled, const char *data, size_t len, const char *what)
{
	int error;

	while (len > 0) {
		size_t part = min(EXCHANGE_BUFFER_SIZE - *filled, len);

		memcpy(s->exchange->buffer + *filled, data, part);
		*filled += part;
		data += part;
		len -= part;

		if (*filled == EXCHANGE_BUFFER_SIZE) {
			if ((error = send_buffer(s, *filled, what)) < 0)
				return error;

			*filled = 0;
		}
	}

	return 0;
}

static int send_data(winhttp_stream *s, const char *data, size_t len)
{
	size_t filled = 0;
	int error;

	if ((error = send_buffered(s, &filled, data, len, "failed to write data")) < 0)
		return error;

	return filled ? send_buffer(s, filled, "failed to write data") : 0;
}

/* (its size, its bytes and its end in one piece: one wait for each chunk) */
static int write_chunk(winhttp_stream *s, const char *buffer, size_t len)
{
	const char *what = "failed to write chunk";
	char header[32];
	size_t filled = 0;
	int error;

	p_snprintf(header, sizeof(header), "%"PRIXZ"\r\n", len);

	if ((error = send_buffered(s, &filled, header, strlen(header), what)) < 0 ||
	    (error = send_buffered(s, &filled, buffer, len, what)) < 0 ||
	    (error = send_buffered(s, &filled, "\r\n", 2, what)) < 0)
		return error;

	return filled ? send_buffer(s, filled, what) : 0;
}

/*
 * Simple Git Desktop: README.md, patch 158. A Windows without option 195 has one
 * store of kept connections for the whole program. Which session has made a
 * connection is written down here, by the connection's port on this computer,
 * until that session ends. (A session makes a few. Without room a new one is
 * nobody's, and gets nothing.)
 */
static struct {
	SRWLOCK lock;
	size_t count;
	struct {
		LONG number;
		USHORT port;
	} all[1024];
} made_connections = { SRWLOCK_INIT };

static bool made_by(LONG number, USHORT port, bool is_new)
{
	size_t i = 0;
	bool ours = false;

	AcquireSRWLockExclusive(&made_connections.lock);

	while (i < made_connections.count && made_connections.all[i].port != port)
		i++;

	if (i < made_connections.count) {
		ours = (made_connections.all[i].number == number);
	} else if (is_new && i < ARRAY_SIZE(made_connections.all)) {
		made_connections.all[i].number = number;
		made_connections.all[i].port = port;
		made_connections.count++;
		ours = true;
	}

	ReleaseSRWLockExclusive(&made_connections.lock);
	return ours;
}

static void forget_connections(LONG number)
{
	size_t i = 0;

	AcquireSRWLockExclusive(&made_connections.lock);

	while (i < made_connections.count) {
		if (made_connections.all[i].number == number)
			made_connections.all[i] = made_connections.all[--made_connections.count];
		else
			i++;
	}

	ReleaseSRWLockExclusive(&made_connections.lock);
}

/* Asked right before a request is sent. What Windows doesn't tell the port of is not ours. */
static bool connection_is_ours(winhttp_exchange *x, HINTERNET request)
{
	bool is_new = InterlockedExchange(&x->new_connection, 0) != 0;
	WINHTTP_CONNECTION_INFO info;
	DWORD size = sizeof(info);

	memset(&info, 0, sizeof(info));
	info.cbSize = sizeof(info);

	/* (a request that was closed meanwhile makes no connection any more) */
	if (!x->request || !WinHttpQueryOption(request, WINHTTP_OPTION_CONNECTION_INFO, &info, &size))
		return false;

	/* (it stands at the same place for IPv4 and IPv6) */
	return made_by(x->number, ((struct sockaddr_in *)&info.LocalAddress)->sin_port, is_new);
}

static int winhttp_close_connection(winhttp_subtransport *t)
{
	int ret = 0;

	if (t->connection) {
		if (!WinHttpCloseHandle(t->connection)) {
			git_error_set(GIT_ERROR_OS, "unable to close connection");
			ret = -1;
		}

		t->connection = NULL;
	}

	if (t->session) {
		if (!WinHttpCloseHandle(t->session)) {
			git_error_set(GIT_ERROR_OS, "unable to close session");
			ret = -1;
		}

		t->session = NULL;
	}

	if (t->number) {
		forget_connections(t->number);
		t->number = 0;
	}

	t->holds = false;
	t->asked = false;
	return ret;
}

/* Simple Git Desktop: why TLS failed, said on the thread that waited. */
static void set_secure_failure(DWORD status)
{
	if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_CN_INVALID))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate issued for different common name");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_DATE_INVALID))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate has expired");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate signed by unknown CA");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CERT))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate is invalid");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REV_FAILED))
		git_error_set(GIT_ERROR_HTTP, "certificate revocation check failed");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate was revoked");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_WRONG_USAGE))
		git_error_set(GIT_ERROR_HTTP, "SSL certificate is not meant for a server");
	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_SECURITY_CHANNEL_ERROR))
		git_error_set(GIT_ERROR_HTTP, "security libraries could not be loaded");
	else
		git_error_set(GIT_ERROR_HTTP, "unknown security error %lu", status);
}

/* Simple Git Desktop: runs on WinHTTP's threads, so it touches the exchange only (see there), and made_connections. */
static void CALLBACK winhttp_status(
	HINTERNET handle,
	DWORD_PTR ctx,
	DWORD code,
	LPVOID info,
	DWORD info_len)
{
	winhttp_exchange *x = (winhttp_exchange *)ctx;

	/* (the connection's handle has none) */
	if (!x)
		return;

	/* (not these three, which are asked for since patches 132 and 158: the limits stay as they were) */
	if (code != WINHTTP_CALLBACK_STATUS_RECEIVING_RESPONSE && code != WINHTTP_CALLBACK_STATUS_RESPONSE_RECEIVED &&
	    code != WINHTTP_CALLBACK_STATUS_INTERMEDIATE_RESPONSE)
		InterlockedIncrement(&x->reports);

	switch (code) {
		case WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER:
			InterlockedExchange(&x->connecting, 1);
			InterlockedExchange(&x->new_connection, 1);
			break;

		case WINHTTP_CALLBACK_STATUS_RESPONSE_RECEIVED:
			if (info && *((DWORD *)info) > 0) {
				InterlockedExchange(&x->answer_began, 1);
				InterlockedExchange(&x->was_answered, 1);
			}
			break;

		case WINHTTP_CALLBACK_STATUS_INTERMEDIATE_RESPONSE:
			/* ("not yet" is no answer) */
			InterlockedExchange(&x->was_answered, 0);
			break;

		case WINHTTP_CALLBACK_STATUS_SECURE_FAILURE:
			x->secure_failure = *((DWORD *)info);
			break;

		case WINHTTP_CALLBACK_STATUS_SENDING_REQUEST: {
			PCERT_CONTEXT cert_ctx = NULL;
			DWORD cert_ctx_size = sizeof(cert_ctx);
			unsigned char hash[CERTIFICATE_HASH_SIZE];

			InterlockedExchange(&x->sending_request_reached, 1);

			if (x->number && !connection_is_ours(x, handle)) {
				InterlockedExchange(&x->not_ours, 1);
				winhttp_exchange_close(x);
				break;
			}

			InterlockedExchange(&x->was_answered, 0);

			/*
			 * Simple Git Desktop: when the request is sent again after a certificate was accepted (its checks are off then,
			 * on a new connection), the certificate of that connection is read before anything is sent. If it is not
			 * the accepted one, the request handle is closed here: no password, no header and no body reach that server.
			 * The same when it can't be read (README.md, patch 157). Through a proxy this is said of the request itself,
			 * inside the tunnel, not of the one for the tunnel.
			 */
			if (x->holds) {
				bool same = false;

				if (WinHttpQueryOption(handle, WINHTTP_OPTION_SERVER_CERT_CONTEXT, &cert_ctx, &cert_ctx_size) &&
				    cert_ctx) {
					same = certificate_hash(hash, cert_ctx) &&
						memcmp(x->accepted, hash, sizeof(hash)) == 0;
					CertFreeCertificateContext(cert_ctx);
				}

				if (!same) {
					InterlockedExchange(&x->another_certificate, 1);
					winhttp_exchange_close(x);
				}
			}

			break;
		}

		case WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE:
		case WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE:
			SetEvent(x->completed);
			break;

		case WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE:
		case WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE:
			x->bytes = *((DWORD *)info);
			SetEvent(x->completed);
			break;

		case WINHTTP_CALLBACK_STATUS_READ_COMPLETE:
			x->bytes = info_len;
			SetEvent(x->completed);
			break;

		case WINHTTP_CALLBACK_STATUS_REQUEST_ERROR:
			x->error = ((WINHTTP_ASYNC_RESULT *)info)->dwError;
			if (!x->error)
				x->error = ERROR_WINHTTP_INTERNAL_ERROR;
			SetEvent(x->completed);
			break;

		case WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING:
			/* the last one; nobody is left waiting for a request that is gone */
			if (!x->error)
				x->error = ERROR_WINHTTP_OPERATION_CANCELLED;
			SetEvent(x->completed);
			winhttp_exchange_release(x);
			break;
	}
}

static int user_agent(bool *exists, git_str *out)
{
	const char *product = git_settings__user_agent_product();
	const char *comment = git_settings__user_agent();

	GIT_ASSERT(product && comment);

	if (!*product) {
		*exists = false;
		return 0;
	}

	git_str_puts(out, product);

	if (*comment) {
		git_str_puts(out, " (");
		git_str_puts(out, comment);
		git_str_puts(out, ")");
	}

	if (git_str_oom(out))
		return -1;

	*exists = true;
	return 0;
}

static int winhttp_connect(
	winhttp_subtransport *t)
{
	wchar_t *wide_host = NULL;
	int32_t port;
	wchar_t *wide_ua = NULL;
	git_str ipv6 = GIT_STR_INIT, ua = GIT_STR_INIT;
	const char *host;
	int error = -1;
	int default_timeout = git_socket_stream__timeout > 0 ? git_socket_stream__timeout : TIMEOUT_INFINITE;
	int default_connect_timeout =
		git_socket_stream__connect_timeout > 0 ? git_socket_stream__connect_timeout : DEFAULT_CONNECT_TIMEOUT;
	bool has_ua = true;
	BOOL fast_fallback = TRUE, own_connections = TRUE;
	struct { ULONG on, idle, interval; } probes = { 1, 60000, 3000 };
	static volatile LONG last_number;
	/* Simple Git Desktop: README.md, patch 128. 1.2 is the oldest for all */
	bool only_newest = git_server_wait__ask(GIT_SERVER_WAIT_LEAST_TLS, 12) > 12;
	DWORD protocols =
		(only_newest ? 0 : WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2) |
		WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;

	t->session = NULL;
	t->connection = NULL;
	t->number = 0;

	/* Simple Git Desktop: never read a missing host or port (the address parser refuses such an address too) */
	if (!t->server.url.host || !t->server.url.host[0] || !t->server.url.port) {
		git_error_set(GIT_ERROR_NET, "malformed URL: the address has no host");
		goto on_error;
	}

	/* Prepare port */
	if (git__strntol32(&port, t->server.url.port,
			   strlen(t->server.url.port), NULL, 10) < 0)
		goto on_error;

	/* IPv6? Add braces around the host. */
	if (git_net_url_is_ipv6(&t->server.url)) {
		if (git_str_printf(&ipv6, "[%s]", t->server.url.host) < 0)
			goto on_error;

		host = ipv6.ptr;
	} else {
		host = t->server.url.host;
	}

	/* Prepare host */
	if (git_utf8_to_16_alloc(&wide_host, host) < 0) {
		git_error_set(GIT_ERROR_OS, "unable to convert host to wide characters");
		goto on_error;
	}

	if (user_agent(&has_ua, &ua) < 0)
		goto on_error;

	if (has_ua &&
	    git_utf8_to_16_alloc(&wide_ua, git_str_cstr(&ua)) < 0) {
		git_error_set(GIT_ERROR_OS, "unable to convert host to wide characters");
		goto on_error;
	}

	/*
	 * Establish session. Simple Git Desktop: without a proxy unless the caller
	 * names one, which every request then sets (`winhttp_stream_connect`). With
	 * upstream's WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, "no proxy" meant the one of
	 * the machine (`netsh winhttp set proxy`), which Git does not read.
	 * Asynchronous, so that Cancel ends a wait (see winhttp_exchange).
	 */
	t->session = WinHttpOpen(
		wide_ua,
		WINHTTP_ACCESS_TYPE_NO_PROXY,
		WINHTTP_NO_PROXY_NAME,
		WINHTTP_NO_PROXY_BYPASS,
		asynchronous ? WINHTTP_FLAG_ASYNC : 0);

	if (!t->session) {
		git_error_set(GIT_ERROR_OS, "failed to init WinHTTP");
		goto on_error;
	}

	/*
	 * Simple Git Desktop: when the first address of the server is IPv6 and
	 * does not answer, go on with the first IPv4 one after 300 ms. Windows
	 * has it from 10 1903 on; what is older says that it does not know it,
	 * and is as before (README.md, patch 146).
	 */
	WinHttpSetOption(t->session, 140 /* WINHTTP_OPTION_IPV6_FAST_FALLBACK */, &fast_fallback, sizeof(fast_fallback));

	/*
	 * Simple Git Desktop: as in socket.c, so that a machine that is gone is
	 * noticed. Only a session takes it, and only before its first connection
	 * (README.md, patch 147). Systems before Windows 10 2004 do not have it.
	 */
	WinHttpSetOption(t->session, 152 /* WINHTTP_OPTION_TCP_KEEPALIVE */, &probes, sizeof(probes));

	/*
	 * Simple Git Desktop: the connections of a session are its own, and are
	 * closed with it (README.md, patch 148). What does not know the option
	 * is asked for each connection instead (patch 158).
	 */
	if (!WinHttpSetOption(t->session, 195 /* WINHTTP_OPTION_DISABLE_GLOBAL_POOLING */, &own_connections, sizeof(own_connections)))
		t->number = InterlockedIncrement(&last_number);

	/*
	 * Enable TLS 1.3 and 1.2. A Windows without TLS 1.3 refuses both.
	 * Simple Git Desktop: when nothing can be set, WinHTTP would keep its
	 * default versions, older ones among them (README.md, patch 128).
	 */
	if (WinHttpSetOption(t->session,
		WINHTTP_OPTION_SECURE_PROTOCOLS,
		&protocols,
		sizeof(protocols)) == FALSE) {
		protocols &= ~WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
		if ((!protocols || !WinHttpSetOption(t->session,
			WINHTTP_OPTION_SECURE_PROTOCOLS,
			&protocols,
			sizeof(protocols))) && git__strcmp(t->server.url.scheme, "https") == 0) {
			git_error_set(GIT_ERROR_SSL, only_newest ?
				"this Windows has no TLS 1.3, and no older version is allowed" :
				"this Windows has neither TLS 1.2 nor TLS 1.3");
			goto on_error;
		}
	}

	if (!WinHttpSetTimeouts(t->session, default_timeout, default_connect_timeout, default_timeout, default_timeout)) {
		git_error_set(GIT_ERROR_OS, "failed to set timeouts for WinHTTP");
		goto on_error;
	}


	/* Establish connection */
	t->connection = WinHttpConnect(
		t->session,
		wide_host,
		(INTERNET_PORT) port,
		0);

	if (!t->connection) {
		git_error_set(GIT_ERROR_OS, "failed to connect to host");
		goto on_error;
	}

	if (WinHttpSetStatusCallback(
			t->connection,
			winhttp_status,
			WINHTTP_CALLBACK_FLAG_SECURE_FAILURE | WINHTTP_CALLBACK_FLAG_SEND_REQUEST |
				WINHTTP_CALLBACK_FLAG_RESOLVE_NAME | WINHTTP_CALLBACK_FLAG_CONNECT_TO_SERVER |
				WINHTTP_CALLBACK_FLAG_RECEIVE_RESPONSE | WINHTTP_CALLBACK_FLAG_INTERMEDIATE_RESPONSE |
				WINHTTP_CALLBACK_FLAG_ALL_COMPLETIONS | WINHTTP_CALLBACK_FLAG_HANDLES,
			0
		) == WINHTTP_INVALID_STATUS_CALLBACK) {
		git_error_set(GIT_ERROR_OS, "failed to set status callback");
		goto on_error;
	}

	error = 0;

on_error:
	if (error < 0)
		winhttp_close_connection(t);

	git_str_dispose(&ua);
	git_str_dispose(&ipv6);
	git__free(wide_host);
	git__free(wide_ua);

	return error;
}

static int do_send_request(winhttp_stream *s, size_t len, bool chunked)
{
	int attempts, error = -1;

	if (len > DWORD_MAX) {
		SetLastError(ERROR_NOT_ENOUGH_MEMORY);
		return -1;
	}

	for (attempts = 0; attempts < 5; attempts++) {
		if ((error = winhttp_begin(s)) < 0)
			return error;

		error = winhttp_wait(s, WinHttpSendRequest(s->request,
			WINHTTP_NO_ADDITIONAL_HEADERS, 0,
			WINHTTP_NO_REQUEST_DATA, 0,
			chunked ? WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH : (DWORD)len,
			(DWORD_PTR)s->exchange), false);

		if (error != -1 || GetLastError() != (DWORD)SEC_E_BUFFER_TOO_SMALL)
			break;
	}

	return error;
}

static int ease_certificate_checks(winhttp_stream *s)
{
	DWORD ignore_flags = no_check_cert_flags;

	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_SECURITY_FLAGS, &ignore_flags, sizeof(ignore_flags))) {
		git_error_set(GIT_ERROR_OS, "failed to set security options");
		return -1;
	}

	s->exchange->eased = 1;
	return 0;
}

/*
 * Simple Git Desktop: README.md, patch 157. What the person has accepted for this
 * server is asked once for a session, before its first request. With it, each
 * request knows what to compare with before it is sent, so WinHTTP need not refuse
 * the certificate first.
 */
static int hold_accepted(winhttp_stream *s)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	winhttp_exchange *x = s->exchange;

	if (!t->owner->connect_opts.callbacks.certificate_check ||
	    git__strcmp(t->server.url.scheme, "https") != 0)
		return 0;

	if (!t->asked) {
		t->asked = true;
		t->holds = git_server_accepted__ask(GIT_SERVER_ACCEPTED_KNOWN, t->server.url.host, t->accepted);
	}

	if (!t->holds)
		return 0;

	memcpy(x->accepted, t->accepted, sizeof(x->accepted));
	x->holds = 1;
	return ease_certificate_checks(s);
}

/*
 * Simple Git Desktop: README.md, patch 157. The first request of the operation
 * was not sent, as the server showed another certificate than the accepted one.
 * It begins again in a new session, as if none had been accepted: WinHTTP judges
 * the certificate, and the person is asked about it. 1 when it may, else 0.
 */
static int begin_without_accepted(winhttp_stream *s)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);

	if (s->verb != get_verb || !t->holds || !s->exchange || !s->exchange->another_certificate ||
	    !git_server_accepted__ask(GIT_SERVER_ACCEPTED_ANOTHER, t->server.url.host, t->accepted))
		return 0;

	git_error_clear();
	winhttp_stream_close(s);
	winhttp_close_connection(t);
	return winhttp_connect(t) < 0 ? -1 : 1;
}

static int send_request_loop(winhttp_stream *s, size_t len, bool chunked)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	winhttp_exchange *x = s->exchange;
	int request_failed = 1, error = -1, attempts = 0;
	DWORD send_request_error = 0;

	git_error_clear();

	while (request_failed && attempts++ < 3) {
		int cert_valid = 1;
		int client_cert_requested = 0;
		request_failed = 0;
		if ((error = do_send_request(s, len, chunked)) < 0) {
			send_request_error = GetLastError();
			if (error == GIT_EUSER)
				return error;
			request_failed = 1;
			switch (send_request_error) {
				case ERROR_WINHTTP_SECURE_FAILURE:
					cert_valid = 0;
					set_secure_failure(s->exchange->secure_failure);
					break;
				case ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED:
					client_cert_requested = 1;
					break;
				default:
					if (x->not_ours)
						return GIT_RETRY;

					if (x->another_certificate)
						return another_certificate();

					return winhttp_failure(s, error, "failed to send request", send_request_error);
			}
		}

		/*
		 * Only check the certificate if we were able to reach the sending request phase, or
		 * received a secure failure error. Otherwise, the server certificate won't be available
		 * since the request wasn't able to complete (e.g. proxy auth required)
		 */
		if (!cert_valid ||
			(!request_failed && s->exchange->sending_request_reached)) {
			git_error_clear();
			if ((error = certificate_check(s, cert_valid)) < 0) {
				if (git_error_last()->klass == GIT_ERROR_NONE)
					git_error_set(GIT_ERROR_OS, "user cancelled certificate check");

				return error;
			}
		}

		/* if neither the request nor the certificate check returned errors, we're done */
		if (!request_failed)
			return 0;

		if (!cert_valid) {
			/* (refused although the flags are set: for a reason that they are not for, which stays) */
			if (x->eased)
				break;

			if (ease_certificate_checks(s) < 0)
				return -1;

			/* Simple Git Desktop: README.md, patch 157 (see hold_accepted) */
			memcpy(t->accepted, x->accepted, sizeof(t->accepted));
			t->holds = true;
		}

		if (client_cert_requested) {
			/*
			 * Client certificates are not supported, explicitly tell the server that
			 * (it's possible a client certificate was requested but is not required)
			 */
			if (!WinHttpSetOption(s->request, WINHTTP_OPTION_CLIENT_CERT_CONTEXT, WINHTTP_NO_CLIENT_CERT_CONTEXT, 0)) {
				git_error_set(GIT_ERROR_OS, "failed to set client cert context");
				return -1;
			}
		}
	}

	/*
	 * Simple Git Desktop: README.md, patch 152. It failed again, and
	 * nothing was sent. Of a certificate that is accepted here, `error` is what
	 * the check has said of it: 0, which upstream returned.
	 */
	if (!error) {
		set_secure_failure(s->exchange->secure_failure);
		return -1;
	}

	return winhttp_failure(s, error, "failed to send request", send_request_error);
}

/* Send Transfer-Encoding: chunked header */
static int say_chunked(winhttp_stream *s)
{
	if (WinHttpAddRequestHeaders(s->request, transfer_encoding, (ULONG) -1L, WINHTTP_ADDREQ_FLAG_ADD))
		return 0;

	git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
	return -1;
}

/* Simple Git Desktop: the same request once more, where nothing of the first one was sent. */
static int begin_request_again(winhttp_stream *s, bool chunked)
{
	winhttp_exchange_close(s->exchange);
	winhttp_exchange_release(s->exchange);
	s->exchange = NULL;
	s->request = NULL;
	git__free(s->request_uri);
	s->request_uri = NULL;

	if (winhttp_stream_connect(s) < 0)
		return -1;

	return chunked ? say_chunked(s) : 0;
}

static int send_request(winhttp_stream *s, size_t len, bool chunked)
{
	int error, tries = 0;

	/*
	 * Simple Git Desktop: README.md, patch 158. WinHTTP has offered a kept
	 * connection that this session has not made. It was closed, and nothing was
	 * sent. The next try is offered another one, and a new one after the last.
	 */
	do {
		if (tries > 0 && (error = begin_request_again(s, chunked)) < 0)
			return error;

		/* (its exchange is new; what it accepts stays until it has been answered) */
		if ((error = hold_accepted(s)) < 0)
			return error;

		if ((error = send_request_loop(s, len, chunked)) != GIT_RETRY)
			return error;
	} while (++tries < CONNECTION_TRIES);

	s->was_closed = 0;
	return taken_by_others();
}

/*
 * Simple Git Desktop: what the credentials callback is told about the server: the address the connection has now
 * (a redirect may have changed the scheme), without user information.
 */
static int current_address(git_str *out, const git_net_url *url)
{
	int ipv6 = (strchr(url->host, ':') != NULL);

	git_str_printf(out, "%s://%s%s%s", url->scheme, ipv6 ? "[" : "", url->host, ipv6 ? "]" : "");

	if (url->port && !git_net_url_is_default_port((git_net_url *)url))
		git_str_printf(out, ":%s", url->port);

	git_str_puts(out, url->path ? url->path : "/");
	return git_str_oom(out) ? -1 : 0;
}

/* Everything learned about a server's authentication belongs to that server and scheme only. */
static void reset_server_auth(winhttp_server *server)
{
	git_credential_free(server->cred);
	server->cred = NULL;
	server->auth_mechanisms = 0;
	server->url_cred_presented = 0;
}

static int acquire_credentials(
	HINTERNET request,
	int proxy,
	winhttp_server *server,
	const char *url_str,
	git_credential_acquire_cb cred_cb,
	void *cred_cb_payload)
{
	int allowed_types;
	int error = 1;

	if (parse_unauthorized_response(&allowed_types, &server->auth_mechanisms, request, proxy) < 0)
		return -1;

	if (allowed_types) {
		git_credential_free(server->cred);
		server->cred = NULL;

		/* Start with URL-specified credentials, if there were any. */
		if (!server->url_cred_presented && server->url.username && server->url.password) {
			error = acquire_url_cred(&server->cred, allowed_types, server->url.username, server->url.password);
			server->url_cred_presented = 1;

			if (error < 0)
				return error;
		}

		/* Next use the user-defined callback, if there is one. */
		if (error > 0 && cred_cb) {
			error = cred_cb(&server->cred, url_str, server->url.username, allowed_types, cred_cb_payload);

			/* Treat GIT_PASSTHROUGH as though git_credential_acquire_cb isn't set */
			if (error == GIT_PASSTHROUGH)
				error = 1;
			else if (error < 0)
				return error;
		}

		/*
		 * Simple Git Desktop: no fallback to the Windows account here (see acquire_url_cred). Nothing found
		 * behaves like a pass-through, and the caller reports the failed sign-in.
		 */
	}

	/*
	 * No error occurred but we could not find appropriate credentials.
	 * This behaves like a pass-through.
	 */
	return error;
}

/*
 * Simple Git Desktop: the answer to a request with a body leads elsewhere. It is
 * not followed; one to another server is refused by its address, as in http.c.
 */
static int post_redirected(winhttp_subtransport *t, const char *location)
{
	git_net_url moved = GIT_NET_URL_INIT;
	int error = git_net_url_dup(&moved, &t->server.url);

	if (!error)
		error = git_net_url_apply_redirect(&moved, location, true, NULL);

	git_net_url_dispose(&moved);

	if (!error)
		git_error_set(GIT_ERROR_HTTP, "unexpected redirect");

	return -1;
}

/*
 * Simple Git Desktop: a new session has no connection of the old one, as each
 * has its own (README.md, patch 148). A server that refuses a push may close
 * its connection without a word, and the push must not be sent into that.
 */
static int push_reconnect(winhttp_subtransport *t)
{
	winhttp_close_connection(t);
	return winhttp_connect(t);
}

/*
 * Simple Git Desktop: README.md, patches 132 and 148. The server had ended the
 * kept connection a question went on, or what came on it is no answer to the
 * question. As http.c does, it goes once more, on a new one: 0, and
 * winhttp_stream_read sends it, or `error`. A question changes nothing: the
 * list of references, also that before a push, and the one for objects. What
 * is pushed is none.
 */
static int ask_again(winhttp_stream *s, int error)
{
	bool is_question = (s->verb == get_verb || s->service == upload_pack_service);

	if (error != -1 || !s->was_closed || s->asked_again || !is_question)
		return error;

	s->asked_again = 1;
	git_error_clear();
	winhttp_stream_close(s);

	return push_reconnect(OWNING_SUBTRANSPORT(s));
}

/* Simple Git Desktop: a question, all of it */
static int send_question(winhttp_stream *s)
{
	int error;

	if ((error = send_request(s, s->question.size, false)) < 0)
		return error;

	s->sent_request = 1;

	return send_data(s, s->question.ptr, s->question.size);
}

static int push_ask(winhttp_stream *s);

/*
 * Simple Git Desktop: a push could not be sent to its end, or has got no answer.
 * A server that refuses it unread closes the connection, and its answer can't be
 * read then. As long as WinHTTP was never given the last part the server has no
 * push, so a request of 4 bytes may ask what it wants. 0 when that settled a
 * sign-in: the push goes again then, and only then, and once.
 *
 * README.md, patch 162: when WinHTTP was given all of it, the server may have
 * the push. It has not if the push went without a sign-in (to the server, or to
 * the proxy), and the request of 4 bytes, which goes as the push did, is asked
 * for that one. Nothing else says so.
 */
static int push_cut_off(winhttp_stream *s, int error)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	bool has_nothing = (s->handed < s->push.size);
	git_error *first = NULL;
	int asked;

	/* (a cancel, a time limit; a large push is not kept) */
	if (error != -1 || s->is_ask || s->chunked)
		return error;

	if (has_nothing)
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
	else if (t->server.cred && (t->proxy.cred || !t->proxy.url.host))
		return error;

	if (s->cut_off || git_error_save(&first) < 0)
		return error;

	s->cut_off = 1;
	s->signed_in = 0;
	s->was_asked = 0;
	winhttp_stream_close(s);

	if ((asked = push_reconnect(t)) == 0)
		asked = push_ask(s);

	if (!has_nothing && s->was_asked) {
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
		has_nothing = true;
	}

	if (asked == GIT_EUSER || (has_nothing && (asked < 0 || s->signed_in))) {
		git_error_free(first);
		return asked;
	}

	/* it would take a push, or nobody knows: the connection was at fault */
	git_error_restore(first);
	return error;
}

static int winhttp_stream_read(
	git_smart_subtransport_stream *stream,
	char *buffer,
	size_t buf_size,
	size_t *bytes_read)
{
	winhttp_stream *s = (winhttp_stream *)stream;
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	char replay_count = 0;
	int error;

	/* Simple Git Desktop: only the first request (a GET) may be sent on, and a push never */
	bool stays = s->is_push || (s->verb == post_verb &&
		t->owner->connect_opts.follow_redirects != GIT_REMOTE_REDIRECT_ALL);

replay:
	/* Enforce a reasonable cap on the number of replays */
	if (replay_count++ >= GIT_HTTP_REPLAY_MAX) {
		git_error_set(GIT_ERROR_HTTP, "too many redirects or authentication replays");
		return GIT_ERROR; /* not GIT_EAUTH because the exact cause is not clear */
	}

	/* Connect if necessary */
	if (!s->request && winhttp_stream_connect(s) < 0)
		return -1;

	if (!s->received_response) {
		DWORD status_code, status_code_length, content_type_length;
		char expected_content_type_8[MAX_CONTENT_TYPE_LEN];
		wchar_t expected_content_type[MAX_CONTENT_TYPE_LEN], content_type[MAX_CONTENT_TYPE_LEN];

		if (s->is_push)
			git_server_wait__tell(GIT_SERVER_WAIT_TALKS);

		if (!s->sent_request && !s->is_push && !s->post_body) {
			/* Simple Git Desktop: README.md, patch 132 */
			if ((error = send_question(s)) < 0) {
				int again = begin_without_accepted(s);

				if (again < 0)
					return again;

				if (!again && (error = ask_again(s, error)) < 0)
					return error;

				goto replay;
			}
		} else if (!s->sent_request) {

			if ((error = send_request(s, s->is_push ? s->push.size : s->post_body_len, false)) < 0)
				return error;

			s->sent_request = 1;
		}

		if (s->chunked) {
			GIT_ASSERT(s->verb == post_verb);

			/* Flush, if necessary */
			if (s->chunk_buffer_len > 0 &&
				(error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
				return error;

			s->chunk_buffer_len = 0;

			/* Write the final chunk. */
			if ((error = send_data(s, "0\r\n\r\n", 5)) < 0)
				return error;
		}
		else if (s->is_push) {
			s->handed = 0;

			if ((error = send_data(s, s->push.ptr, s->push.size)) < 0) {
				if ((error = push_cut_off(s, error)) < 0)
					return error;

				goto replay;
			}
		}
		else if (s->post_body) {
			char *buffer;
			DWORD len = s->post_body_len, bytes_read;

			if (INVALID_SET_FILE_POINTER == SetFilePointer(s->post_body,
					0, 0, FILE_BEGIN) &&
				NO_ERROR != GetLastError()) {
				git_error_set(GIT_ERROR_OS, "failed to reset file pointer");
				return -1;
			}

			buffer = git__malloc(CACHED_POST_BODY_BUF_SIZE);
			GIT_ERROR_CHECK_ALLOC(buffer);

			while (len > 0) {
				if (!ReadFile(s->post_body, buffer,
					min(CACHED_POST_BODY_BUF_SIZE, len),
					&bytes_read, NULL) ||
					!bytes_read) {
					git__free(buffer);
					git_error_set(GIT_ERROR_OS, "failed to read from temp file");
					return -1;
				}

				if ((error = send_data(s, buffer, bytes_read)) < 0) {
					git__free(buffer);
					return error;
				}

				len -= bytes_read;
			}

			git__free(buffer);

			/* Eagerly close the temp file */
			CloseHandle(s->post_body);
			s->post_body = NULL;
		}

		/* Simple Git Desktop: now the server has all of a push, and checks it */
		if (s->is_push && !s->is_ask && !s->answered) {
			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENT);
			git_server_wait__tell(GIT_SERVER_WAIT_WORKS);
		}

		if (!s->answered && (error = receive_or_resend(s)) < 0) {
			error = winhttp_failure(s, error, "failed to receive response", GetLastError());

			/* (README.md, patch 162; and 132) */
			if ((error = s->is_push ? push_cut_off(s, error) : ask_again(s, error)) < 0)
				return error;

			goto replay;
		}

		if (s->resend) {
			s->resend = 0;
			s->answered = 0;

			/* Simple Git Desktop: whoever asks for a sign-in has taken nothing. */
			if (s->is_push && !s->is_ask)
				git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);

			/* (a large push is out, and is not kept; nor is a body from a file) */
			if (s->chunked || s->post_body_len > 0) {
				git_error_set(GIT_ERROR_HTTP, "unexpected authentication failure");
				return GIT_EAUTH;
			}

			s->sent_request = 0;
			goto replay;
		}

		/* Verify that we got a 200 back */
		status_code_length = sizeof(status_code);

		if (!WinHttpQueryHeaders(s->request,
			WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
			WINHTTP_HEADER_NAME_BY_INDEX,
			&status_code, &status_code_length,
			WINHTTP_NO_HEADER_INDEX)) {
				git_error_set(GIT_ERROR_OS, "failed to retrieve status code");
				return -1;
		}

		/* The implementation of WinHTTP prior to Windows 7 will not
		 * redirect to an identical URI. Some Git hosters use self-redirects
		 * as part of their DoS mitigation strategy. Check first to see if we
		 * have a redirect status code, and that we haven't already streamed
		 * a post body. (We can't replay a streamed POST.) */
		if ((!s->chunked || s->is_push) &&
			(HTTP_STATUS_MOVED == status_code ||
			 HTTP_STATUS_REDIRECT == status_code ||
			 (HTTP_STATUS_REDIRECT_METHOD == status_code &&
			  (get_verb == s->verb || stays)) ||
			 HTTP_STATUS_REDIRECT_KEEP_VERB == status_code ||
			 HTTP_STATUS_PERMANENT_REDIRECT == status_code)) {

			/* Check for Windows 7. This workaround is only necessary on
			 * Windows Vista and earlier. Windows 7 is version 6.1. */
			wchar_t *location;
			DWORD location_length;
			char *location8;

			/* OK, fetch the Location header from the redirect. */
			if (WinHttpQueryHeaders(s->request,
				WINHTTP_QUERY_LOCATION,
				WINHTTP_HEADER_NAME_BY_INDEX,
				WINHTTP_NO_OUTPUT_BUFFER,
				&location_length,
				WINHTTP_NO_HEADER_INDEX) ||
				GetLastError() != ERROR_INSUFFICIENT_BUFFER) {
				git_error_set(GIT_ERROR_OS, "failed to read Location header");
				return -1;
			}

			location = git__malloc(location_length);
			GIT_ERROR_CHECK_ALLOC(location);

			if (!WinHttpQueryHeaders(s->request,
				WINHTTP_QUERY_LOCATION,
				WINHTTP_HEADER_NAME_BY_INDEX,
				location,
				&location_length,
				WINHTTP_NO_HEADER_INDEX)) {
				git_error_set(GIT_ERROR_OS, "failed to read Location header");
				git__free(location);
				return -1;
			}

			/* Convert the Location header to UTF-8 */
			if (git_utf8_from_16_alloc(&location8, location) < 0) {
				git_error_set(GIT_ERROR_OS, "failed to convert Location header to UTF-8");
				git__free(location);
				return -1;
			}

			git__free(location);

			if (stays) {
				error = post_redirected(t, location8);
				git__free(location8);
				return error;
			}

			/* Replay the request */
			winhttp_stream_close(s);

			/*
			 * Simple Git Desktop: apply every kind of Location through git_net_url_apply_redirect, as http.c
			 * does. Upstream applied only https:// locations (a relative or http:// redirect replayed the same
			 * request until "too many redirects") and any host, with the first host's credentials. Now a redirect
			 * is followed only on the first request and only within the same server (see git_net_url_apply_redirect);
			 * when the scheme or port changes the connection is made again and nothing learned about the
			 * authentication of the old one is kept.
			 */
			{
				bool follow =
					(t->owner->connect_opts.follow_redirects == GIT_REMOTE_REDIRECT_ALL ||
					 (t->owner->connect_opts.follow_redirects == GIT_REMOTE_REDIRECT_INITIAL &&
					  s->verb == get_verb));
				char *old_scheme = git__strdup(t->server.url.scheme);
				char *old_host = git__strdup(t->server.url.host);
				char *old_port = git__strdup(t->server.url.port);
				bool moved = false;
				int redirect_error = 0;

				if (!old_scheme || !old_host || !old_port)
					redirect_error = -1;
				else if (git_net_url_apply_redirect(&t->server.url, location8, follow, s->service_url) < 0)
					redirect_error = -1;
				else
					moved = (strcmp(old_scheme, t->server.url.scheme) != 0 ||
						git__strcasecmp(old_host, t->server.url.host) != 0 ||
						strcmp(old_port, t->server.url.port) != 0);

				git__free(old_scheme);
				git__free(old_host);
				git__free(old_port);

				if (redirect_error < 0) {
					git__free(location8);
					return -1;
				}

				if (moved) {
					reset_server_auth(&t->server);
					winhttp_close_connection(t);

					if (winhttp_connect(t) < 0) {
						git__free(location8);
						return -1;
					}
				}
			}

			git__free(location8);
			goto replay;
		}

		/* Simple Git Desktop: whoever asks for a sign-in has taken nothing. A large push is out, and is not kept. */
		if (s->is_push && (status_code == HTTP_STATUS_DENIED || status_code == HTTP_STATUS_PROXY_AUTH_REQ)) {
			if (!s->is_ask)
				git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);

			if (s->chunked) {
				git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
				return -1;
			}
		}

		/* Handle authentication failures */
		if (status_code == HTTP_STATUS_DENIED) {
			git_str address = GIT_STR_INIT;
			bool was_signed = (t->server.cred != NULL);
			int error = current_address(&address, &t->server.url);

			if (!error)
				error = acquire_credentials(s->request,
					0,
					&t->server,
					address.ptr,
					t->owner->connect_opts.callbacks.credentials,
					t->owner->connect_opts.callbacks.payload);

			git_str_dispose(&address);

			/* (README.md, patch 162: a question that names a kind of sign-in) */
			if (!was_signed && t->server.auth_mechanisms)
				s->was_asked = 1;

			if (error < 0) {
				return error;
			} else if (!error) {
				GIT_ASSERT(t->server.cred);
				s->signed_in = 1;
				winhttp_stream_close(s);

				if (s->is_push && push_reconnect(t) < 0)
					return -1;

				goto replay;
			}
		} else if (status_code == HTTP_STATUS_PROXY_AUTH_REQ) {
			bool was_signed = (t->proxy.cred != NULL);
			int error = acquire_credentials(s->request,
				1,
				&t->proxy,
				t->owner->connect_opts.proxy_opts.url,
				t->owner->connect_opts.proxy_opts.credentials,
				t->owner->connect_opts.proxy_opts.payload);

			if (!was_signed && t->proxy.auth_mechanisms)
				s->was_asked = 1;

			if (error < 0) {
				return error;
			} else if (!error) {
				GIT_ASSERT(t->proxy.cred);
				s->signed_in = 1;
				winhttp_stream_close(s);

				if (s->is_push && push_reconnect(t) < 0)
					return -1;

				goto replay;
			}
		}

		/*
		 * Simple Git Desktop: as in http.c, a server that limits requests says when it takes the first question again (the
		 * only GET). A proxy's answer to CONNECT can't be told apart from the server's here, so with a proxy for https
		 * nothing is said.
		 */
		if (status_code == 429 && s->verb == get_verb &&
		    !(t->proxy.url.host && !git__strcmp(t->server.url.scheme, "https"))) {
			wchar_t header[65];
			char retry_after[65];
			DWORD header_length = sizeof(header), index = 0, i;

			retry_after[0] = '\0';

			/* the last one counts; one that is long or not printable counts as none */
			for (;;) {
				BOOL fits = WinHttpQueryHeaders(s->request, WINHTTP_QUERY_RETRY_AFTER,
					WINHTTP_HEADER_NAME_BY_INDEX, header, &header_length, &index);

				if (!fits) {
					if (GetLastError() == ERROR_INSUFFICIENT_BUFFER)
						retry_after[0] = '\0';
					break;
				}

				for (i = 0; i < header_length / sizeof(wchar_t) && header[i] >= 0x20 && header[i] <= 0x7e; i++)
					retry_after[i] = (char)header[i];

				retry_after[i == header_length / sizeof(wchar_t) ? i : 0] = '\0';
				header_length = sizeof(header);
			}

			git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu [first question; Retry-After: %s]",
				status_code, retry_after);
			return -1;
		}

		if (HTTP_STATUS_OK != status_code) {
			git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
			return -1;
		}

		/* Simple Git Desktop: the small request settles the sign-in only */
		if (s->is_ask)
			goto received;

		/* Verify that we got the correct content-type back */
		if (post_verb == s->verb)
			p_snprintf(expected_content_type_8, MAX_CONTENT_TYPE_LEN, "application/x-git-%s-result", s->service);
		else
			p_snprintf(expected_content_type_8, MAX_CONTENT_TYPE_LEN, "application/x-git-%s-advertisement", s->service);

		if (git_utf8_to_16(expected_content_type, MAX_CONTENT_TYPE_LEN, expected_content_type_8) < 0) {
			git_error_set(GIT_ERROR_OS, "failed to convert expected content-type to wide characters");
			return -1;
		}

		content_type_length = sizeof(content_type);

		if (!WinHttpQueryHeaders(s->request,
			WINHTTP_QUERY_CONTENT_TYPE,
			WINHTTP_HEADER_NAME_BY_INDEX,
			&content_type, &content_type_length,
			WINHTTP_NO_HEADER_INDEX)) {
				git_error_set(GIT_ERROR_OS, "failed to retrieve response content-type");
				error = -1;
		} else if (wcscmp(expected_content_type, content_type)) {
			git_error_set(GIT_ERROR_HTTP, "received unexpected content-type");
			error = -1;
		} else {
			error = 0;
		}

		/* Simple Git Desktop: is it the answer to this question? (README.md, patch 148) */
		if (error < 0) {
			s->was_closed = !s->exchange->connecting;

			if ((error = ask_again(s, error)) < 0)
				return error;

			goto replay;
		}

received:
		s->received_response = 1;
	}

	if ((error = winhttp_receive_some(s, buf_size)) < 0)
		return winhttp_failure(s, error, "failed to read data", GetLastError());

	memcpy(buffer, s->exchange->buffer, s->exchange->bytes);
	*bytes_read = s->exchange->bytes;

	return 0;
}

static int winhttp_stream_write_single(
	git_smart_subtransport_stream *stream,
	const char *buffer,
	size_t len)
{
	winhttp_stream *s = (winhttp_stream *)stream;
	int error;

	if (!s->request && winhttp_stream_connect(s) < 0)
		return -1;

	/* This implementation of write permits only a single call. */
	if (s->sent_request) {
		git_error_set(GIT_ERROR_HTTP, "subtransport configured for only one write");
		return -1;
	}

	/* Simple Git Desktop: kept, as it may have to go once more (README.md, patch 132) */
	if ((error = git_str_set(&s->question, buffer, len)) < 0)
		return error;

	return (error = send_question(s)) < 0 ? ask_again(s, error) : 0;
}

static int put_uuid_string(LPWSTR buffer, size_t buffer_len_cch)
{
	UUID uuid;
	RPC_STATUS status = UuidCreate(&uuid);
	int result;

	if (RPC_S_OK != status &&
		RPC_S_UUID_LOCAL_ONLY != status &&
		RPC_S_UUID_NO_ADDRESS != status) {
		git_error_set(GIT_ERROR_HTTP, "unable to generate name for temp file");
		return -1;
	}

	if (buffer_len_cch < UUID_LENGTH_CCH + 1) {
		git_error_set(GIT_ERROR_HTTP, "buffer too small for name of temp file");
		return -1;
	}

#if !defined(__MINGW32__) || defined(MINGW_HAS_SECURE_API)
	result = swprintf_s(buffer, buffer_len_cch,
#else
	result = wsprintfW(buffer,
#endif
		L"%08x%04x%04x%02x%02x%02x%02x%02x%02x%02x%02x",
		uuid.Data1, uuid.Data2, uuid.Data3,
		uuid.Data4[0], uuid.Data4[1], uuid.Data4[2], uuid.Data4[3],
		uuid.Data4[4], uuid.Data4[5], uuid.Data4[6], uuid.Data4[7]);

	if (result < UUID_LENGTH_CCH) {
		git_error_set(GIT_ERROR_OS, "unable to generate name for temp file");
		return -1;
	}

	return 0;
}

static int get_temp_file(LPWSTR buffer, DWORD buffer_len_cch)
{
	size_t len;

	if (!GetTempPathW(buffer_len_cch, buffer)) {
		git_error_set(GIT_ERROR_OS, "failed to get temp path");
		return -1;
	}

	len = wcslen(buffer);

	if (buffer[len - 1] != '\\' && len < buffer_len_cch)
		buffer[len++] = '\\';

	if (put_uuid_string(&buffer[len], (size_t)buffer_len_cch - len) < 0)
		return -1;

	return 0;
}

static int winhttp_stream_write_buffered(
	git_smart_subtransport_stream *stream,
	const char *buffer,
	size_t len)
{
	winhttp_stream *s = (winhttp_stream *)stream;
	DWORD bytes_written;

	if (!s->request && winhttp_stream_connect(s) < 0)
		return -1;

	/* Buffer the payload, using a temporary file so we delegate
	 * memory management of the data to the operating system. */
	if (!s->post_body) {
		wchar_t temp_path[MAX_PATH + 1];

		if (get_temp_file(temp_path, MAX_PATH + 1) < 0)
			return -1;

		s->post_body = CreateFileW(temp_path,
			GENERIC_READ | GENERIC_WRITE,
			FILE_SHARE_DELETE, NULL,
			CREATE_NEW,
			FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_SEQUENTIAL_SCAN,
			NULL);

		if (INVALID_HANDLE_VALUE == s->post_body) {
			s->post_body = NULL;
			git_error_set(GIT_ERROR_OS, "failed to create temporary file");
			return -1;
		}
	}

	if (!WriteFile(s->post_body, buffer, (DWORD)len, &bytes_written, NULL)) {
		git_error_set(GIT_ERROR_OS, "failed to write to temporary file");
		return -1;
	}

	GIT_ASSERT((DWORD)len == bytes_written);

	s->post_body_len += bytes_written;

	return 0;
}

static int winhttp_stream_write_chunked(
	git_smart_subtransport_stream *stream,
	const char *buffer,
	size_t len)
{
	winhttp_stream *s = (winhttp_stream *)stream;
	int error;

	if (!s->request && winhttp_stream_connect(s) < 0)
		return -1;

	if (!s->sent_request) {
		if ((error = say_chunked(s)) < 0 ||
			(error = send_request(s, 0, true)) < 0)
			return error;

		s->sent_request = 1;
	}

	if (len > CACHED_POST_BODY_BUF_SIZE) {
		/* Flush, if necessary */
		if (s->chunk_buffer_len > 0) {
			if ((error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
				return error;

			s->chunk_buffer_len = 0;
		}

		/*
		 * Write chunk directly. Simple Git Desktop: all but its last byte
		 * (README.md, patch 143), so what is written here is never the end
		 * of a push, either.
		 */
		if ((error = write_chunk(s, buffer, len - 1)) < 0)
			return error;

		buffer += len - 1;
		len = 1;
	}

	if (len > 0) {
		/* Append as much to the buffer as we can */
		int count = (int)min(CACHED_POST_BODY_BUF_SIZE - s->chunk_buffer_len, len);

		if (!s->chunk_buffer) {
			s->chunk_buffer = git__malloc(CACHED_POST_BODY_BUF_SIZE);
			GIT_ERROR_CHECK_ALLOC(s->chunk_buffer);
		}

		memcpy(s->chunk_buffer + s->chunk_buffer_len, buffer, count);
		s->chunk_buffer_len += count;
		buffer += count;
		len -= count;

		/*
		 * Is the buffer full? If so, then flush. Simple Git Desktop: only when
		 * more follows, so what is flushed here is never the end of a push.
		 */
		if (CACHED_POST_BODY_BUF_SIZE == s->chunk_buffer_len && len > 0) {
			if ((error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
				return error;

			memcpy(s->chunk_buffer, buffer, len);
			s->chunk_buffer_len = (unsigned int)len;
		}
	}

	return 0;
}

static void winhttp_stream_free(git_smart_subtransport_stream *stream)
{
	winhttp_stream *s = (winhttp_stream *)stream;

	winhttp_stream_close(s);
	git_str_dispose(&s->push);
	git_str_dispose(&s->question);
	git__free(s);
}

static int winhttp_stream_alloc(winhttp_subtransport *t, winhttp_stream **stream)
{
	winhttp_stream *s;

	if (!stream)
		return -1;

	s = git__calloc(1, sizeof(winhttp_stream));
	GIT_ERROR_CHECK_ALLOC(s);

	s->parent.subtransport = &t->parent;
	s->parent.read = winhttp_stream_read;
	s->parent.write = winhttp_stream_write_single;
	s->parent.free = winhttp_stream_free;

	git_str_init(&s->push, 0);
	git_str_init(&s->question, 0);

	*stream = s;

	return 0;
}

/*
 * Simple Git Desktop: what is pushed (README.md, patch 55), as in http.c: up to
 * `keep` bytes are collected and go as one request, which goes again when the
 * answer asks for a sign-in. Before a larger push a request of 4 bytes settles
 * the sign-in, and the push goes out once. The 4 bytes change nothing, so they
 * may go again when a connection turns out to be closed.
 */
static int push_ask(winhttp_stream *s)
{
	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
	int error, tries = 0;

	git_server_wait__tell(GIT_SERVER_WAIT_TALKS);

	do {
		winhttp_stream *ask;
		char buffer[256];
		size_t len = 1;
		bool settled;

		if ((error = winhttp_stream_alloc(t, &ask)) < 0)
			return error;

		ask->service = s->service;
		ask->service_url = s->service_url;
		ask->verb = s->verb;
		ask->is_push = 1;
		ask->is_ask = 1;

		if ((error = git_str_puts(&ask->push, "0000")) == 0) {
			/* (read to its end, so that its connection can be used again) */
			while (len && (error = winhttp_stream_read(&ask->parent, buffer, sizeof(buffer), &len)) == 0)
				;
		}

		settled = ask->received_response;
		s->signed_in |= ask->signed_in;
		s->was_asked |= ask->was_asked;
		winhttp_stream_free(&ask->parent);

		if (!error || error == GIT_EUSER)
			return error;

		/* The connection failed and nothing was answered: once more. */
		if (!settled && (error != -1 || tries || git_error_last()->klass != GIT_ERROR_OS))
			return error;

		git_error_clear();

		if ((error = push_reconnect(t)) < 0 || settled)
			return error;
	} while (tries++ == 0);

	return error;
}

/*
 * Simple Git Desktop: the last byte of a push goes out in winhttp_stream_read. A
 * short write is collected, and goes out here only when more follows; a long one
 * keeps its last byte (README.md, patch 143). So whatever fails here, the server
 * lacks a byte of the checksum that a pack ends with (which comes in one write
 * with up to 64 KB before it), or of a list without a pack, and takes nothing.
 */
static int push_write_chunked(
	git_smart_subtransport_stream *stream,
	const char *buffer,
	size_t len)
{
	int error = winhttp_stream_write_chunked(stream, buffer, len);

	if (error == -1)
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);

	return error;
}

static int winhttp_push_write(
	git_smart_subtransport_stream *stream,
	const char *buffer,
	size_t len)
{
	winhttp_stream *s = (winhttp_stream *)stream;
	int error;

	if (!s->chunked) {
		if (len <= s->keep && s->push.size <= s->keep - len)
			return git_str_put(&s->push, buffer, len);

		if ((error = push_ask(s)) < 0)
			return error;

		s->chunked = 1;

		if ((error = push_write_chunked(stream, s->push.ptr, s->push.size)) < 0)
			return error;

		git_str_dispose(&s->push);
	}

	return push_write_chunked(stream, buffer, len);
}

static int winhttp_uploadpack_ls(
	winhttp_subtransport *t,
	winhttp_stream *s)
{
	GIT_UNUSED(t);

	s->service = upload_pack_service;
	s->service_url = upload_pack_ls_service_url;
	s->verb = get_verb;

	return 0;
}

static int winhttp_uploadpack(
	winhttp_subtransport *t,
	winhttp_stream *s)
{
	GIT_UNUSED(t);

	s->service = upload_pack_service;
	s->service_url = upload_pack_service_url;
	s->verb = post_verb;

	return 0;
}

static int winhttp_receivepack_ls(
	winhttp_subtransport *t,
	winhttp_stream *s)
{
	GIT_UNUSED(t);

	s->service = receive_pack_service;
	s->service_url = receive_pack_ls_service_url;
	s->verb = get_verb;

	return 0;
}

static int winhttp_receivepack(
	winhttp_subtransport *t,
	winhttp_stream *s)
{
	GIT_UNUSED(t);

	/* WinHTTP only supports Transfer-Encoding: chunked
	 * on Windows Vista (NT 6.0) and higher. */
	if (git_has_win32_version(6, 0, 0)) {
		/* Simple Git Desktop: `chunked` is set when a push turns out to be a large one */
		s->is_push = 1;
		s->keep = min(max(git_server_wait__ask(GIT_SERVER_WAIT_PUSH_KEEP, PUSH_KEEP), 0), PUSH_KEEP_MAX);
		s->parent.write = winhttp_push_write;
		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
	} else {
		s->parent.write = winhttp_stream_write_buffered;
	}

	s->service = receive_pack_service;
	s->service_url = receive_pack_service_url;
	s->verb = post_verb;

	return 0;
}

static int winhttp_action(
	git_smart_subtransport_stream **stream,
	git_smart_subtransport *subtransport,
	const char *url,
	git_smart_service_t action)
{
	winhttp_subtransport *t = (winhttp_subtransport *)subtransport;
	winhttp_stream *s;
	int ret = -1;

	if (!t->connection)
		if ((ret = git_net_url_parse(&t->server.url, url)) < 0 ||
			 (ret = winhttp_connect(t)) < 0)
			return ret;

	if (winhttp_stream_alloc(t, &s) < 0)
		return -1;

	if (!stream)
		return -1;

	switch (action)
	{
		case GIT_SERVICE_UPLOADPACK_LS:
			ret = winhttp_uploadpack_ls(t, s);
			break;

		case GIT_SERVICE_UPLOADPACK:
			ret = winhttp_uploadpack(t, s);
			break;

		case GIT_SERVICE_RECEIVEPACK_LS:
			ret = winhttp_receivepack_ls(t, s);
			break;

		case GIT_SERVICE_RECEIVEPACK:
			ret = winhttp_receivepack(t, s);
			break;

		default:
			GIT_ASSERT(0);
	}

	if (!ret)
		*stream = &s->parent;

	return ret;
}

static int winhttp_close(git_smart_subtransport *subtransport)
{
	winhttp_subtransport *t = (winhttp_subtransport *)subtransport;

	git_net_url_dispose(&t->server.url);
	git_net_url_dispose(&t->proxy.url);

	if (t->server.cred) {
		t->server.cred->free(t->server.cred);
		t->server.cred = NULL;
	}

	if (t->proxy.cred) {
		t->proxy.cred->free(t->proxy.cred);
		t->proxy.cred = NULL;
	}

	return winhttp_close_connection(t);
}

static void winhttp_free(git_smart_subtransport *subtransport)
{
	winhttp_subtransport *t = (winhttp_subtransport *)subtransport;

	winhttp_close(subtransport);

	git__free(t);
}

int git_smart_subtransport_http(git_smart_subtransport **out, git_transport *owner, void *param)
{
	winhttp_subtransport *t;

	GIT_UNUSED(param);

	if (!out)
		return -1;

	t = git__calloc(1, sizeof(winhttp_subtransport));
	GIT_ERROR_CHECK_ALLOC(t);

	t->owner = (transport_smart *)owner;
	t->parent.action = winhttp_action;
	t->parent.close = winhttp_close;
	t->parent.free = winhttp_free;

	*out = (git_smart_subtransport *) t;
	return 0;
}

#endif /* GIT_HTTPS_WINHTTP */
