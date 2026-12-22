# libgit2-sys, patched

This folder is the published crate **libgit2-sys 0.19.0+2.0.0** (libgit2 2.0.0) with changes to libgit2 in fourteen files
(`sysdir.c`, `transports/winhttp.c`, `transports/http.c`, `transports/httpclient.c`, `util/net.c`, `config.c`, `config_file.c`, `transports/credential.c`, `transports/ssh_libssh2.c`, `include/git2/credential.h`, `attr.c`, `diff_generate.c`, `repository.c`, `index.c`) and one declaration in the crate's `lib.rs`; the list below says which change does what. It replaces the crates.io
copy through `[patch.crates-io]` in the workspace `Cargo.toml`. It holds exactly the files of the published crate (821 files),
plus this README; the `.crate` file's SHA-256 (`0124c60fca92c1c21f68e342143c8f40e8731af94856c6bfde41ef0ee2de0750`)
is the `checksum` crates.io's API gives for that version. Patches 1 to 6 were written against 0.18.8+1.9.7; they apply
to 2.0.0 with offsets (the hunk headers below keep the 1.9.7 line numbers), except the `lib.rs` declaration, which moved
next to `git_credential_ssh_key_from_agent` (the `git_cred_*` names are deprecated in 0.19), and one hunk of `util/net.c`
(the redirect function), which 2.0 changed around: its own check for control characters in a redirect path stays. `.gitattributes` marks the folder `-text`, so Git keeps the bytes as they
are and the diffs below are exact.

## Why (1: the Git probe)

On Windows libgit2 guesses its system configuration folder (`.../etc`) and its templates folder
(`.../share/git-core/templates`) when it starts: `git_sysdir_global_init` calls `git_win32__find_system_dirs`, which looks
for `git.exe` or `git.cmd` on `PATH` and in Git for Windows' registry keys (`Git_is1`, `InstallLocation`, under HKCU and
HKLM, 64 and 32 bit views). It only tests that files exist, and never runs them, but Simple Git Desktop does not look
for a Git installation at all, and a Git on `PATH` must not change what the app reads (a system `gitconfig` it found
that way would have been read). With the patch libgit2 finds no such folder; the app sets the search paths it wants
with `git_libgit2_opts(GIT_OPT_SET_SEARCH_PATH)` (`git2::opts::set_search_path`), which is unchanged.

Nothing else is changed. On macOS and Linux the function is not compiled (`#ifdef GIT_WIN32`; they use `/etc` and
`/usr/share/git-core/templates`), so the patch does not touch them. The proof is
`crates/sgd_core/tests/libgit2_system_dirs.rs` (a child process whose private `PATH` has a fake `git.exe` first) and
`crates/sgd_core/examples/config_probe.rs`.

## The patches

### 1. libgit2/src/libgit2/sysdir.c (the Git probe, above)

```diff
--- a/libgit2/src/libgit2/sysdir.c
+++ b/libgit2/src/libgit2/sysdir.c
@@ -228,6 +228,15 @@
 	bool has_pathdir, has_regdir;
 	int error;
 
+	/*
+	 * Simple Git Desktop: do not look for a Git installation (git.exe or
+	 * git.cmd on PATH, Git for Windows' registry key) to guess the system
+	 * configuration and template folders. There are none to find: the
+	 * caller sets any it wants with git_libgit2_opts(GIT_OPT_SET_SEARCH_PATH).
+	 * See third_party/libgit2-sys/README.md in the repository.
+	 */
+	return 0;
+
 	has_pathdir = (find_sysdir_in_path(pathdir) == 0);
 	has_regdir = (find_sysdir_in_registry(regdir) == 0);
 
```

### 2. transports/winhttp.c and util/net.c (the Windows transport and redirects)

Windows uses WinHTTP for `http://` and `https://` (`GIT_WINHTTP`); `http.c` (OpenSSL, SecureTransport) and `winhttp.c` both
call `git_net_url_apply_redirect` in `util/net.c`. What was changed, and why. Each point has a test in
`crates/sgd_core/tests/native_transport.rs` or `native_g2.rs` (gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`).

- **The Windows account is never used unasked** (`acquire_url_cred`, `apply_userpass_credentials`, `acquire_fallback_cred`).
  Upstream turned an address with an empty user name and password (`https://%00:%00@host/`, or a redirect to one) into the
  signed-in Windows account (WinHTTP reads empty credentials for NTLM and Negotiate as "use the account"), and as a last
  resort used the account for any server in the Intranet or Trusted zone. All three are gone: empty credentials are refused
  for NTLM and Negotiate, and the account is sent only when the credentials callback returns `GIT_CREDENTIAL_DEFAULT`, which
  the app does for hosts the person approved. User information in a redirect target is dropped
  (`git_net_url_apply_redirect`). Not changed: with the autologon policy at "high" WinHTTP still sends the first NTLM
  message (no password proof; it carries the computer and domain names) when a server asks for Negotiate, and nothing after it.
- **Redirects stay on the server** (`git_net_url_apply_redirect`, used by both transports). A redirect is followed only on
  the first request (`info/refs`), and only to the same scheme, host and port, to a path on the same server, or from `http` to
  `https` on the same host with the default ports 80 and 443. Anything else fails with `cannot redirect from '<old>' to
  '<new>'`, which the app turns into a typed error naming the new address. `winhttp.c` also applied only `https://` locations
  (a relative or `http://` redirect replayed the request until "too many redirects"); it now goes through
  `git_net_url_apply_redirect` like `http.c`, passes the current address (not the first one) to the credentials callback, and
  frees `server.cred` (and forgets the mechanisms and the "address credentials presented" flag) whenever the scheme, host or
  port of the connection changes.
- **One certificate per request** (`send_request`, `certificate_check`). After WinHTTP reported a certificate error, the
  request was resent on a new connection with every certificate check off, and the callback then saw any certificate as
  "valid". The first accepted certificate is now remembered for the request, and a connection that presents another one fails
  with `GIT_ECERTIFICATE`. (The check of a retried request runs after the request went out, because WinHTTP reports the
  certificate of an accepted-with-errors connection only then; the application's own rule, one certificate per operation,
  closes the later connections.)
- **Timeouts** (`winhttp_connect`, `winhttp_stream_connect`). WinHTTP waited without limit. It now uses the values of
  `GIT_OPT_SET_SERVER_CONNECT_TIMEOUT` and `GIT_OPT_SET_SERVER_TIMEOUT` (the socket stream's, which `ssh` already honours) and
  keeps its old defaults when they are 0.
- **An address without a host** (`url_parse_finalize`, `winhttp_connect`, `git_net_url_is_ipv6`, the no-proxy match).
  `https://`, `https:///x.git` and `https://ann@/x.git` gave a URL whose host was NULL, which the WinHTTP transport read
  (an access violation). An `http`, `https`, `git` or `ssh` address with no host is now refused when it is parsed
  (`malformed URL: the address has no host`; `file:///path` has none by design), `winhttp_connect` refuses a missing host
  or port, and the two helpers that read the host accept NULL. The app refuses such an address before it connects, with a
  sentence (`address_has_no_host`); `crates/sgd_core/tests/native_hostless.rs` covers both layers.
- **A redirect to a location with no query** (`remove_service_suffix`). `Location: /r.git/info/refs` makes the new address
  end in `/info/refs` with no query, and libgit2 compared `url->query` (NULL) with the service's query: an access violation
  in clone, fetch, push and Test connection, over http and https. The query is checked first, and a NULL path (a location
  that parsed to none) returns before `strlen`. `git_net_url_apply_redirect`'s own reads were checked: its `url->scheme`,
  `host` and `port` reads are guarded, and a path-only location replaces `url->path` with a copy.
  `crates/sgd_core/tests/native_redirect_crash.rs` runs the four operations over both schemes in a child process.
- **A redirect to another tail is refused** (`git_net_url_apply_redirect`, `redirect_different_tail`). The address a redirect
  leads to must end with what was asked for (`/info/refs?service=...`), as in Git; anything else (a location with no query, a
  place of another name, the other service) fails with `unable to update url base from redirection: asked for: <address>,
  redirect: <location>` before another request is sent. Before, the rest of the address was guessed and the next requests went
  to wrong addresses (`.../info/refs/info/refs?service=...`, a POST to `.../info/refs/git-upload-pack`).
  `native_redirect_crash.rs` counts the server's requests for clone, fetch, Test connection and push.
- **The server's answer when a write fails** (`winhttp_write_failure`). A server that answers before it has read the whole body
  (a 500 after a replayed POST) made `WinHttpWriteData` fail with "The parameter is incorrect", and the push said "failed to
  write final chunk". When a write of the request body fails, the response is read, and a status other than 200 is reported
  as `request failed with status code: <n>`. `native_savesignin.rs` (`pushauth` mode of the fixture server) covers it.
- **The accepted certificate lasts as long as the request** (`send_request`, `winhttp_stream_free`). The certificate the
  check accepted first was kept in a buffer of one `send_request` call and the callback's pointer was cleared when it
  returned, so the later legs of an NTLM or Digest exchange, which WinHTTP sends from inside `WinHttpReceiveResponse`,
  were not compared with it. The buffer is now a member of the stream (emptied when the next request starts, freed with
  the stream) and the pointer stays set until then.

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -35,6 +35,14 @@
 #define UUID_LENGTH_CCH	32
 #define TIMEOUT_INFINITE -1
 #define DEFAULT_CONNECT_TIMEOUT 60000
+
+/*
+ * Simple Git Desktop: the timeouts GIT_OPT_SET_SERVER_CONNECT_TIMEOUT and GIT_OPT_SET_SERVER_TIMEOUT set (the socket
+ * stream's, which libssh2 already honours). Upstream's WinHTTP transport ignored them and waited without limit for a
+ * silent server. 0 keeps the old values.
+ */
+extern int git_socket_stream__connect_timeout;
+extern int git_socket_stream__timeout;
 #ifndef WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH
 #define WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH 0
 #endif
@@ -115,7 +123,16 @@
 	unsigned sent_request : 1,
 		received_response : 1,
 		chunked : 1,
-		status_sending_request_reached: 1;
+		status_sending_request_reached: 1,
+		another_certificate: 1;
+	/*
+	 * Simple Git Desktop: the certificate accepted for this request so far (DER), kept until the request has been answered: WinHTTP
+	 * sends the later legs of an NTLM or Digest exchange, and resends after a 401, from inside WinHttpReceiveResponse, and
+	 * the certificate of each connection is compared with it in winhttp_status.
+	 */
+	git_str accepted_certificate;
+	/* points at accepted_certificate while a request is being sent or answered (see winhttp_status) */
+	git_str *accepted;
 } winhttp_stream;
 
 typedef struct {
@@ -157,6 +174,17 @@
 		goto done;
 	}
 
+	/*
+	 * Simple Git Desktop: with NTLM or Negotiate an empty user name would make WinHTTP use the signed-in Windows
+	 * account (see acquire_url_cred). Basic and Digest accept an empty user name (a token as the password).
+	 */
+	if ((native_scheme == WINHTTP_AUTH_SCHEME_NEGOTIATE || native_scheme == WINHTTP_AUTH_SCHEME_NTLM) &&
+	    (c->username == NULL || c->username[0] == '\0')) {
+		git_error_set(GIT_ERROR_HTTP, "an empty user name is not a sign-in for NTLM or Negotiate");
+		error = GIT_EAUTH;
+		goto done;
+	}
+
 	if ((error = user_len = git_utf8_to_16_alloc(&user, c->username)) < 0)
 		goto done;
 
@@ -218,15 +246,27 @@
 	const char *username,
 	const char *password)
 {
-	if (allowed_types & GIT_CREDENTIAL_USERPASS_PLAINTEXT)
+	/*
+	 * Simple Git Desktop: empty user name and password are not credentials. WinHTTP reads them as "use the signed-in
+	 * Windows account" for NTLM and Negotiate, which is how `https://%00:%00@host/` reached the account.
+	 */
+	if ((allowed_types & GIT_CREDENTIAL_USERPASS_PLAINTEXT) && !(*username == '\0' && *password == '\0'))
 		return git_credential_userpass_plaintext_new(cred, username, password);
 
-	if ((allowed_types & GIT_CREDENTIAL_DEFAULT) && *username == '\0' && *password == '\0')
-		return git_credential_default_new(cred);
-
+	/*
+	 * Simple Git Desktop: an address with an empty user name and password (`https://%00:%00@host/`, or a
+	 * redirect to one) must never turn into the signed-in Windows account. Upstream returned the default
+	 * credential here, so the account was sent to whichever server asked for NTLM or Negotiate. The account
+	 * is used only when the credentials callback hands out GIT_CREDENTIAL_DEFAULT for a host the person approved.
+	 */
 	return 1;
 }
 
+#if 0
+/*
+ * Simple Git Desktop: unreachable. Upstream's last resort used the Windows account for any server whose address
+ * lies in the My Computer, Intranet or Trusted zone, without asking. acquire_credentials no longer calls it.
+ */
 static int acquire_fallback_cred(
 	git_credential **cred,
 	const char *url,
@@ -282,8 +322,15 @@
 
 	return error;
 }
-
-static int certificate_check(winhttp_stream *s, int valid)
+#endif
+
+/*
+ * Simple Git Desktop: `accepted` holds the server certificate that the check of this request accepted first (DER). After
+ * WinHTTP reported a certificate error and the check accepted the certificate anyway, send_request switches the
+ * request's certificate checks off and sends it again, on a new connection. That connection would be accepted
+ * whoever answers; so a certificate other than the accepted one fails the request.
+ */
+static int certificate_check(winhttp_stream *s, int valid, git_str *accepted)
 {
 	int error;
 	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
@@ -307,15 +354,28 @@
 		return -1;
 	}
 
+	if (accepted && accepted->size > 0 &&
+	    (accepted->size != cert_ctx->cbCertEncoded ||
+	     memcmp(accepted->ptr, cert_ctx->pbCertEncoded, accepted->size) != 0)) {
+		CertFreeCertificateContext(cert_ctx);
+		git_error_set(GIT_ERROR_HTTP, "the server presented another certificate than the one that was accepted");
+		return GIT_ECERTIFICATE;
+	}
+
 	git_error_clear();
 	cert.parent.cert_type = GIT_CERT_X509;
 	cert.data = cert_ctx->pbCertEncoded;
 	cert.len = cert_ctx->cbCertEncoded;
 	error = t->owner->connect_opts.callbacks.certificate_check((git_cert *) &cert, valid, t->server.url.host, t->owner->connect_opts.callbacks.payload);
-	CertFreeCertificateContext(cert_ctx);
 
 	if (error == GIT_PASSTHROUGH)
 		error = valid ? 0 : GIT_ECERTIFICATE;
+
+	if (error == 0 && accepted && accepted->size == 0 &&
+	    git_str_set(accepted, (const char *)cert_ctx->pbCertEncoded, cert_ctx->cbCertEncoded) < 0)
+		error = -1;
+
+	CertFreeCertificateContext(cert_ctx);
 
 	if (error < 0 && git_error_last()->klass == GIT_ERROR_NONE)
 		git_error_set(GIT_ERROR_HTTP, "user cancelled certificate check");
@@ -378,8 +438,9 @@
 	BOOL peerdist = FALSE;
 	int error = -1;
 	unsigned long disable_redirects = WINHTTP_DISABLE_REDIRECTS;
-	int default_timeout = TIMEOUT_INFINITE;
-	int default_connect_timeout = DEFAULT_CONNECT_TIMEOUT;
+	int default_timeout = git_socket_stream__timeout > 0 ? git_socket_stream__timeout : TIMEOUT_INFINITE;
+	int default_connect_timeout =
+		git_socket_stream__connect_timeout > 0 ? git_socket_stream__connect_timeout : DEFAULT_CONNECT_TIMEOUT;
 	DWORD autologon_policy = WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH;
 
 	const char *service_url = s->service_url;
@@ -499,6 +560,16 @@
 	/* Disable WinHTTP redirects so we can handle them manually. Why, you ask?
 	 * http://social.msdn.microsoft.com/Forums/windowsdesktop/en-US/b2ff8879-ab9f-4218-8f09-16d25dff87ae
 	 */
+	/*
+	 * Simple Git Desktop: while no credential for the server (and none for a proxy) is set, WinHTTP's own
+	 * authentication is off too. With it on, WinHTTP answers a Negotiate or NTLM challenge by itself and sends the first
+	 * message of the Windows account before the person approved it. The challenge is read from the response headers
+	 * instead (parse_unauthorized_response), and the credential that is set afterwards (a password, or the Windows
+	 * account once approved) turns it back on for the replay.
+	 */
+	if (!t->server.cred && !t->proxy.cred)
+		disable_redirects |= WINHTTP_DISABLE_AUTHENTICATION;
+
 	if (!WinHttpSetOption(s->request,
 		WINHTTP_OPTION_DISABLE_FEATURE,
 		&disable_redirects,
@@ -597,46 +668,158 @@
 	return error;
 }
 
+/* Whether `token` (of `length` characters) is the authentication scheme `name`, in any case. */
+static int auth_scheme_is(const wchar_t *token, size_t length, const wchar_t *name)
+{
+	size_t name_length = wcslen(name);
+
+	return length == name_length && _wcsnicmp(token, name, length) == 0;
+}
+
+/*
+ * Simple Git Desktop: reads the schemes of the server's (or the proxy's) challenge from the response headers
+ * (WWW-Authenticate, Proxy-Authenticate). WinHttpQueryAuthSchemes does not answer while WinHTTP's own authentication is
+ * off (see winhttp_stream_connect), and the schemes are all that is needed here.
+ */
 static int parse_unauthorized_response(
 	int *allowed_types,
 	int *allowed_mechanisms,
-	HINTERNET request)
-{
-	DWORD supported, first, target;
+	HINTERNET request,
+	int proxy)
+{
+	DWORD query = proxy ? WINHTTP_QUERY_PROXY_AUTHENTICATE : WINHTTP_QUERY_WWW_AUTHENTICATE;
+	DWORD index = 0;
+	int supported = 0;
+	int header;
 
 	*allowed_types = 0;
 	*allowed_mechanisms = 0;
 
-	/* WinHttpQueryHeaders() must be called before WinHttpQueryAuthSchemes().
-	 * We can assume this was already done, since we know we are unauthorized.
-	 */
-	if (!WinHttpQueryAuthSchemes(request, &supported, &first, &target)) {
-		git_error_set(GIT_ERROR_OS, "failed to parse supported auth schemes");
-		return GIT_EAUTH;
-	}
-
-	if (WINHTTP_AUTH_SCHEME_NTLM & supported) {
+	for (header = 0; header < 16; header++) {
+		wchar_t value[1024];
+		DWORD size = sizeof(value) - sizeof(wchar_t);
+		const wchar_t *p, *token = NULL;
+		int quoted = 0, at_start = 1;
+
+		if (!WinHttpQueryHeaders(request, query, WINHTTP_HEADER_NAME_BY_INDEX, value, &size, &index))
+			break;
+
+		value[size / sizeof(wchar_t)] = L'\0';
+
+		/* words that are not inside quotes and start a challenge: after the start or a comma */
+		for (p = value;; p++) {
+			wchar_t c = *p;
+
+			if (quoted) {
+				if (c == L'"')
+					quoted = 0;
+				else if (c == L'\\' && p[1])
+					p++;
+				if (!c)
+					break;
+				continue;
+			}
+
+			if (c == L'"') {
+				quoted = 1;
+				token = NULL;
+				continue;
+			}
+
+			if (c == L' ' || c == L'\t' || c == L',' || c == L'\0') {
+				if (token && at_start) {
+					size_t length = (size_t)(p - token);
+
+					if (auth_scheme_is(token, length, L"NTLM"))
+						supported |= GIT_WINHTTP_AUTH_NTLM;
+					else if (auth_scheme_is(token, length, L"Negotiate"))
+						supported |= GIT_WINHTTP_AUTH_NEGOTIATE;
+					else if (auth_scheme_is(token, length, L"Basic"))
+						supported |= GIT_WINHTTP_AUTH_BASIC;
+					else if (auth_scheme_is(token, length, L"Digest"))
+						supported |= GIT_WINHTTP_AUTH_DIGEST;
+				}
+
+				if (token)
+					at_start = 0;
+
+				if (c == L',')
+					at_start = 1;
+
+				token = NULL;
+
+				if (!c)
+					break;
+				continue;
+			}
+
+			if (!token)
+				token = p;
+		}
+	}
+
+	if (supported & GIT_WINHTTP_AUTH_NTLM) {
 		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
 		*allowed_types |= GIT_CREDENTIAL_DEFAULT;
 		*allowed_mechanisms |= GIT_WINHTTP_AUTH_NTLM;
 	}
 
-	if (WINHTTP_AUTH_SCHEME_NEGOTIATE & supported) {
+	if (supported & GIT_WINHTTP_AUTH_NEGOTIATE) {
 		*allowed_types |= GIT_CREDENTIAL_DEFAULT;
 		*allowed_mechanisms |= GIT_WINHTTP_AUTH_NEGOTIATE;
 	}
 
-	if (WINHTTP_AUTH_SCHEME_BASIC & supported) {
+	if (supported & GIT_WINHTTP_AUTH_BASIC) {
 		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
 		*allowed_mechanisms |= GIT_WINHTTP_AUTH_BASIC;
 	}
 
-	if (WINHTTP_AUTH_SCHEME_DIGEST & supported) {
+	if (supported & GIT_WINHTTP_AUTH_DIGEST) {
 		*allowed_types |= GIT_CREDENTIAL_USERPASS_PLAINTEXT;
 		*allowed_mechanisms |= GIT_WINHTTP_AUTH_DIGEST;
 	}
 
 	return 0;
+}
+
+/*
+ * Simple Git Desktop: a WinHTTP operation that failed. A timeout (ERROR_WINHTTP_TIMEOUT) is GIT_TIMEOUT, so the caller
+ * tells it by the code and not by the words of a system message; anything else is the usual OS error.
+ */
+static int winhttp_failure(const char *what, DWORD code)
+{
+	if (code == ERROR_WINHTTP_TIMEOUT) {
+		git_error_set(GIT_ERROR_HTTP, "the request timed out (%s)", what);
+		return GIT_TIMEOUT;
+	}
+
+	SetLastError(code);
+	git_error_set(GIT_ERROR_OS, "%s", what);
+	return -1;
+}
+
+/*
+ * Simple Git Desktop: a write to the request that failed. A server that answers before it has read the whole body (a 500
+ * after a replayed POST, say) makes the write fail with "The parameter is incorrect"; the answer is what the person needs.
+ * When the response can be read and is not a 200, the error is the usual "request failed with status code".
+ */
+static int winhttp_write_failure(HINTERNET request, const char *what, DWORD code)
+{
+	DWORD status_code = 0, status_code_length = sizeof(status_code);
+
+	if (code != ERROR_WINHTTP_TIMEOUT &&
+		WinHttpReceiveResponse(request, 0) &&
+		WinHttpQueryHeaders(request,
+			WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
+			WINHTTP_HEADER_NAME_BY_INDEX,
+			&status_code, &status_code_length,
+			WINHTTP_NO_HEADER_INDEX) &&
+		status_code != HTTP_STATUS_OK) {
+		git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
+		return -1;
+	}
+
+	return winhttp_failure(what, code);
 }
 
 static int write_chunk(HINTERNET request, const char *buffer, size_t len)
@@ -654,8 +837,7 @@
 		git_str_cstr(&buf),	(DWORD)git_str_len(&buf),
 		&bytes_written)) {
 		git_str_dispose(&buf);
-		git_error_set(GIT_ERROR_OS, "failed to write chunk header");
-		return -1;
+		return winhttp_write_failure(request, "failed to write chunk header", GetLastError());
 	}
 
 	git_str_dispose(&buf);
@@ -664,16 +846,14 @@
 	if (!WinHttpWriteData(request,
 		buffer, (DWORD)len,
 		&bytes_written)) {
-		git_error_set(GIT_ERROR_OS, "failed to write chunk");
-		return -1;
+		return winhttp_write_failure(request, "failed to write chunk", GetLastError());
 	}
 
 	/* Chunk footer */
 	if (!WinHttpWriteData(request,
 		"\r\n", 2,
 		&bytes_written)) {
-		git_error_set(GIT_ERROR_OS, "failed to write chunk footer");
-		return -1;
+		return winhttp_write_failure(request, "failed to write chunk footer", GetLastError());
 	}
 
 	return 0;
@@ -739,10 +919,41 @@
 
 			break;
 
-		case WINHTTP_CALLBACK_STATUS_SENDING_REQUEST:
-			((winhttp_stream *) ctx)->status_sending_request_reached = 1;
+		case WINHTTP_CALLBACK_STATUS_SENDING_REQUEST: {
+			winhttp_stream *s = (winhttp_stream *) ctx;
+
+			s->status_sending_request_reached = 1;
+
+			/*
+			 * Simple Git Desktop: when the request is sent again after a certificate was accepted (its checks are off then,
+			 * on a new connection), the certificate of that connection is read before anything is sent. If it is not
+			 * the accepted one, the request handle is closed here: no password, no header and no body reach that server.
+			 * A proxy that has not opened TLS yet answers ERROR_WINHTTP_INCORRECT_HANDLE_STATE: nothing to compare
+			 * then, and the check after the request stays.
+			 */
+			if (s->accepted && s->accepted->size > 0 && s->request) {
+				PCERT_CONTEXT cert_ctx = NULL;
+				DWORD cert_ctx_size = sizeof(cert_ctx);
+
+				if (WinHttpQueryOption(s->request, WINHTTP_OPTION_SERVER_CERT_CONTEXT, &cert_ctx, &cert_ctx_size) &&
+					cert_ctx) {
+					int same = (s->accepted->size == cert_ctx->cbCertEncoded &&
+						memcmp(s->accepted->ptr, cert_ctx->pbCertEncoded, s->accepted->size) == 0);
+
+					CertFreeCertificateContext(cert_ctx);
+
+					if (!same) {
+						HINTERNET request = s->request;
+
+						s->another_certificate = 1;
+						s->request = NULL;
+						WinHttpCloseHandle(request);
+					}
+				}
+			}
 
 			break;
+		}
 	}
 }
 
@@ -782,8 +993,9 @@
 	git_str ipv6 = GIT_STR_INIT, ua = GIT_STR_INIT;
 	const char *host;
 	int error = -1;
-	int default_timeout = TIMEOUT_INFINITE;
-	int default_connect_timeout = DEFAULT_CONNECT_TIMEOUT;
+	int default_timeout = git_socket_stream__timeout > 0 ? git_socket_stream__timeout : TIMEOUT_INFINITE;
+	int default_connect_timeout =
+		git_socket_stream__connect_timeout > 0 ? git_socket_stream__connect_timeout : DEFAULT_CONNECT_TIMEOUT;
 	bool has_ua = true;
 	DWORD protocols =
 		WINHTTP_FLAG_SECURE_PROTOCOL_TLS1 |
@@ -793,6 +1005,12 @@
 
 	t->session = NULL;
 	t->connection = NULL;
+
+	/* Simple Git Desktop: never read a missing host or port (the address parser refuses such an address too) */
+	if (!t->server.url.host || !t->server.url.host[0] || !t->server.url.port) {
+		git_error_set(GIT_ERROR_NET, "malformed URL: the address has no host");
+		goto on_error;
+	}
 
 	/* Prepare port */
 	if (git__strntol32(&port, t->server.url.port,
@@ -925,7 +1143,7 @@
 	return success ? 0 : -1;
 }
 
-static int send_request(winhttp_stream *s, size_t len, bool chunked)
+static int send_request_loop(winhttp_stream *s, size_t len, bool chunked, git_str *accepted)
 {
 	int request_failed = 1, error, attempts = 0;
 	DWORD ignore_flags, send_request_error;
@@ -947,8 +1165,12 @@
 					client_cert_requested = 1;
 					break;
 				default:
-					git_error_set(GIT_ERROR_OS, "failed to send request");
-					return -1;
+					if (s->another_certificate) {
+						git_error_set(GIT_ERROR_HTTP, "the server presented another certificate than the one that was accepted");
+						return GIT_ECERTIFICATE;
+					}
+
+					return winhttp_failure("failed to send request", send_request_error);
 			}
 		}
 
@@ -960,7 +1182,7 @@
 		if (!cert_valid ||
 			(!request_failed && s->status_sending_request_reached)) {
 			git_error_clear();
-			if ((error = certificate_check(s, cert_valid)) < 0) {
+			if ((error = certificate_check(s, cert_valid, accepted)) < 0) {
 				if (git_error_last()->klass == GIT_ERROR_NONE)
 					git_error_set(GIT_ERROR_OS, "user cancelled certificate check");
 
@@ -995,8 +1217,54 @@
 	return error;
 }
 
+static int send_request_with(winhttp_stream *s, size_t len, bool chunked, git_str *accepted)
+{
+	int error;
+
+	s->another_certificate = 0;
+	/* not reset afterwards: the callback checks the later legs of the exchange (WinHttpReceiveResponse) too */
+	s->accepted = accepted;
+	error = send_request_loop(s, len, chunked, accepted);
+
+	return error;
+}
+
+static int send_request(winhttp_stream *s, size_t len, bool chunked)
+{
+	/* each request starts with no accepted certificate; what it accepts stays until it has been answered */
+	git_str_clear(&s->accepted_certificate);
+	return send_request_with(s, len, chunked, &s->accepted_certificate);
+}
+
+/*
+ * Simple Git Desktop: what the credentials callback is told about the server: the address the connection has now
+ * (a redirect may have changed the scheme), without user information.
+ */
+static int current_address(git_str *out, const git_net_url *url)
+{
+	int ipv6 = (strchr(url->host, ':') != NULL);
+
+	git_str_printf(out, "%s://%s%s%s", url->scheme, ipv6 ? "[" : "", url->host, ipv6 ? "]" : "");
+
+	if (url->port && !git_net_url_is_default_port((git_net_url *)url))
+		git_str_printf(out, ":%s", url->port);
+
+	git_str_puts(out, url->path ? url->path : "/");
+	return git_str_oom(out) ? -1 : 0;
+}
+
+/* Everything learned about a server's authentication belongs to that server and scheme only. */
+static void reset_server_auth(winhttp_server *server)
+{
+	git_credential_free(server->cred);
+	server->cred = NULL;
+	server->auth_mechanisms = 0;
+	server->url_cred_presented = 0;
+}
+
 static int acquire_credentials(
 	HINTERNET request,
+	int proxy,
 	winhttp_server *server,
 	const char *url_str,
 	git_credential_acquire_cb cred_cb,
@@ -1005,7 +1273,7 @@
 	int allowed_types;
 	int error = 1;
 
-	if (parse_unauthorized_response(&allowed_types, &server->auth_mechanisms, request) < 0)
+	if (parse_unauthorized_response(&allowed_types, &server->auth_mechanisms, request, proxy) < 0)
 		return -1;
 
 	if (allowed_types) {
@@ -1032,13 +1300,10 @@
 				return error;
 		}
 
-		/* Finally, invoke the fallback default credential lookup. */
-		if (error > 0) {
-			error = acquire_fallback_cred(&server->cred, url_str, allowed_types);
-
-			if (error < 0)
-				return error;
-		}
+		/*
+		 * Simple Git Desktop: no fallback to the Windows account here (see acquire_url_cred). Nothing found
+		 * behaves like a pass-through, and the caller reports the failed sign-in.
+		 */
 	}
 
 	/*
@@ -1098,8 +1363,7 @@
 			if (!WinHttpWriteData(s->request,
 				"0\r\n\r\n", 5,
 				&bytes_written)) {
-				git_error_set(GIT_ERROR_OS, "failed to write final chunk");
-				return -1;
+				return winhttp_write_failure(s->request, "failed to write final chunk", GetLastError());
 			}
 		}
 		else if (s->post_body) {
@@ -1131,8 +1395,7 @@
 				if (!WinHttpWriteData(s->request, buffer,
 					bytes_read, &bytes_written)) {
 					git__free(buffer);
-					git_error_set(GIT_ERROR_OS, "failed to write data");
-					return -1;
+					return winhttp_write_failure(s->request, "failed to write data", GetLastError());
 				}
 
 				len -= bytes_read;
@@ -1147,8 +1410,7 @@
 		}
 
 		if (!WinHttpReceiveResponse(s->request, 0)) {
-			git_error_set(GIT_ERROR_OS, "failed to receive response");
-			return -1;
+			return winhttp_failure("failed to receive response", GetLastError());
 		}
 
 		/* Verify that we got a 200 back */
@@ -1220,19 +1482,52 @@
 			/* Replay the request */
 			winhttp_stream_close(s);
 
-			if (!git__prefixcmp_icase(location8, prefix_https)) {
-				bool follow = (t->owner->connect_opts.follow_redirects != GIT_REMOTE_REDIRECT_NONE);
-
-				/* Upgrade to secure connection; disconnect and start over */
-				if (git_net_url_apply_redirect(&t->server.url, location8, follow, s->service_url) < 0) {
+			/*
+			 * Simple Git Desktop: apply every kind of Location through git_net_url_apply_redirect, as http.c
+			 * does. Upstream applied only https:// locations (a relative or http:// redirect replayed the same
+			 * request until "too many redirects") and any host, with the first host's credentials. Now a redirect
+			 * is followed only on the first request and only within the same server (see git_net_url_apply_redirect);
+			 * when the scheme or port changes the connection is made again and nothing learned about the
+			 * authentication of the old one is kept.
+			 */
+			{
+				bool follow =
+					(t->owner->connect_opts.follow_redirects == GIT_REMOTE_REDIRECT_ALL ||
+					 (t->owner->connect_opts.follow_redirects == GIT_REMOTE_REDIRECT_INITIAL &&
+					  s->verb == get_verb));
+				char *old_scheme = git__strdup(t->server.url.scheme);
+				char *old_host = git__strdup(t->server.url.host);
+				char *old_port = git__strdup(t->server.url.port);
+				bool moved = false;
+				int redirect_error = 0;
+
+				if (!old_scheme || !old_host || !old_port)
+					redirect_error = -1;
+				else if (git_net_url_apply_redirect(&t->server.url, location8, follow, s->service_url) < 0)
+					redirect_error = -1;
+				else
+					moved = (strcmp(old_scheme, t->server.url.scheme) != 0 ||
+						git__strcasecmp(old_host, t->server.url.host) != 0 ||
+						strcmp(old_port, t->server.url.port) != 0);
+
+				git__free(old_scheme);
+				git__free(old_host);
+				git__free(old_port);
+
+				if (redirect_error < 0) {
 					git__free(location8);
 					return -1;
 				}
 
-				winhttp_close_connection(t);
-
-				if (winhttp_connect(t) < 0)
-					return -1;
+				if (moved) {
+					reset_server_auth(&t->server);
+					winhttp_close_connection(t);
+
+					if (winhttp_connect(t) < 0) {
+						git__free(location8);
+						return -1;
+					}
+				}
 			}
 
 			git__free(location8);
@@ -1241,11 +1536,18 @@
 
 		/* Handle authentication failures */
 		if (status_code == HTTP_STATUS_DENIED) {
-			int error = acquire_credentials(s->request,
-				&t->server,
-				t->owner->url,
-				t->owner->connect_opts.callbacks.credentials,
-				t->owner->connect_opts.callbacks.payload);
+			git_str address = GIT_STR_INIT;
+			int error = current_address(&address, &t->server.url);
+
+			if (!error)
+				error = acquire_credentials(s->request,
+					0,
+					&t->server,
+					address.ptr,
+					t->owner->connect_opts.callbacks.credentials,
+					t->owner->connect_opts.callbacks.payload);
+
+			git_str_dispose(&address);
 
 			if (error < 0) {
 				return error;
@@ -1256,6 +1558,7 @@
 			}
 		} else if (status_code == HTTP_STATUS_PROXY_AUTH_REQ) {
 			int error = acquire_credentials(s->request,
+				1,
 				&t->proxy,
 				t->owner->connect_opts.proxy_opts.url,
 				t->owner->connect_opts.proxy_opts.credentials,
@@ -1310,8 +1613,7 @@
 		(DWORD)buf_size,
 		&dw_bytes_read))
 	{
-		git_error_set(GIT_ERROR_OS, "failed to read data");
-		return -1;
+		return winhttp_failure("failed to read data", GetLastError());
 	}
 
 	*bytes_read = dw_bytes_read;
@@ -1346,8 +1648,7 @@
 			(LPCVOID)buffer,
 			(DWORD)len,
 			&bytes_written)) {
-		git_error_set(GIT_ERROR_OS, "failed to write data");
-		return -1;
+		return winhttp_failure("failed to write data", GetLastError());
 	}
 
 	GIT_ASSERT((DWORD)len == bytes_written);
@@ -1532,6 +1833,8 @@
 	winhttp_stream *s = (winhttp_stream *)stream;
 
 	winhttp_stream_close(s);
+	s->accepted = NULL;
+	git_str_dispose(&s->accepted_certificate);
 	git__free(s);
 }
 
@@ -1549,6 +1852,10 @@
 	s->parent.read = winhttp_stream_read;
 	s->parent.write = winhttp_stream_write_single;
 	s->parent.free = winhttp_stream_free;
+	{
+		git_str none = GIT_STR_INIT;
+		s->accepted_certificate = none;
+	}
 
 	*stream = s;
 
```

```diff
--- a/libgit2/src/util/net.c
+++ b/libgit2/src/util/net.c
@@ -408,6 +408,17 @@
 	if (parser->host_len &&
 	    (error = git_str_decode_percent(&host, parser->host, parser->host_len)) < 0)
 		goto done;
+
+	/*
+	 * Simple Git Desktop: an address with a scheme that names a server (http, https, git, ssh) and no host
+	 * (`https://`, `https:///x.git`, `https://ann@/x.git`) is refused here, so no transport reads a NULL host.
+	 * `file:///path` has no host by design.
+	 */
+	if (parser->hierarchical && !parser->host_len && scheme.size && git__strcmp(scheme.ptr, "file") != 0) {
+		git_error_set(GIT_ERROR_NET, "malformed URL: the address has no host");
+		error = GIT_EINVALIDSPEC;
+		goto done;
+	}
 
 	if (parser->port_len) {
 		port_specified = 1;
@@ -886,7 +897,7 @@
  * Check for both, starting with the stripped case first,
  * since it appears to be more common.
  */
-static void remove_service_suffix(
+static bool remove_service_suffix(
 	git_net_url *url,
 	const char *service_suffix)
 {
@@ -894,8 +905,14 @@
 	size_t full_suffix_len = strlen(service_suffix);
 	size_t suffix_len = service_query ?
 		(size_t)(service_query - service_suffix) : full_suffix_len;
-	size_t path_len = strlen(url->path);
+	size_t path_len;
 	ssize_t truncate = -1;
+
+	/* Simple Git Desktop: a redirect has no query, or no path, as often as it has them */
+	if (!url->path)
+		return false;
+
+	path_len = strlen(url->path);
 
 	/*
 	 * Check for a redirect without query parameters,
@@ -905,7 +922,7 @@
 		size_t suffix_offset = path_len - suffix_len;
 
 		if (git__strncmp(url->path + suffix_offset, service_suffix, suffix_len) == 0 &&
-		    (!service_query || git__strcmp(url->query, service_query + 1) == 0)) {
+		    (!service_query || (url->query && git__strcmp(url->query, service_query + 1) == 0))) {
 			truncate = suffix_offset;
 		}
 	}
@@ -927,20 +944,149 @@
 
 		git__free(url->query);
 		url->query = NULL;
-	}
-}
-
+		return true;
+	}
+
+	return false;
+}
+
+/*
+ * Simple Git Desktop: how a redirect is written in an error message. Never any user information; a location that is
+ * not an address (a path) stays as it is.
+ */
+static void redirect_display(git_str *out, const char *location)
+{
+	const char *authority = strstr(location, "://");
+	const char *end, *at = NULL, *scan;
+
+	if (!authority) {
+		git_str_puts(out, location);
+		return;
+	}
+
+	authority += 3;
+	end = authority + strcspn(authority, "/?#");
+
+	for (scan = authority; scan < end; scan++) {
+		if (*scan == '@')
+			at = scan;
+	}
+
+	if (at) {
+		git_str_put(out, location, authority - location);
+		git_str_puts(out, at + 1);
+	} else {
+		git_str_puts(out, location);
+	}
+}
+
+static void origin_display(git_str *out, const git_net_url *url)
+{
+	const char *host = url->host ? url->host : "";
+
+	git_str_printf(out, "%s://%s%s%s", url->scheme ? url->scheme : "", strchr(host, ':') ? "[" : "", host,
+		strchr(host, ':') ? "]" : "");
+
+	if (url->port && !git_net_url_is_default_port((git_net_url *)url))
+		git_str_printf(out, ":%s", url->port);
+}
+
+static int redirect_refused(const git_net_url *url, const char *location)
+{
+	git_str from = GIT_STR_INIT, to = GIT_STR_INIT;
+
+	origin_display(&from, url);
+	redirect_display(&to, location);
+
+	/* What a server sent is shown as text only: no control characters, and not without a limit. */
+	if (!git_str_oom(&to)) {
+		size_t i;
+
+		if (to.size > 200) {
+			git_str_truncate(&to, 200);
+			git_str_puts(&to, "...");
+		}
+
+		for (i = 0; i < to.size; i++) {
+			unsigned char c = (unsigned char)to.ptr[i];
+			if (c < 0x20 || c == 0x7f)
+				to.ptr[i] = '?';
+		}
+	}
+
+	if (!git_str_oom(&from) && !git_str_oom(&to))
+		git_error_set(GIT_ERROR_NET, "cannot redirect from '%s' to '%s'", from.ptr, to.ptr);
+
+	git_str_dispose(&from);
+	git_str_dispose(&to);
+	return -1;
+}
+
+static int redirect_different_tail(const char *asked, const char *location)
+{
+	git_str to = GIT_STR_INIT;
+	size_t i;
+
+	redirect_display(&to, location);
+
+	if (!git_str_oom(&to)) {
+		if (to.size > 200) {
+			git_str_truncate(&to, 200);
+			git_str_puts(&to, "...");
+		}
+
+		for (i = 0; i < to.size; i++) {
+			unsigned char c = (unsigned char)to.ptr[i];
+			if (c < 0x20 || c == 0x7f)
+				to.ptr[i] = '?';
+		}
+
+		git_error_set(GIT_ERROR_NET, "unable to update url base from redirection: asked for: %s, redirect: %s", asked,
+			to.ptr);
+	}
+
+	git_str_dispose(&to);
+	return -1;
+}
+
+/*
+ * Simple Git Desktop: a redirect stays on the server the person chose. It is followed only when the request may be
+ * redirected at all (the first one, `info/refs`), and then only to a path of the same server, to the same scheme, host
+ * and port, or from http to https on the same host with the default ports 80 and 443. Anything else is refused with
+ * "cannot redirect from '<origin>' to '<address>'", and user information in the target is dropped. Upstream followed
+ * any host on the first request, so a server could send the saved password or the Windows account of the first host to
+ * another one.
+ */
 int git_net_url_apply_redirect(
 	git_net_url *url,
 	const char *redirect_location,
-	bool allow_offsite,
+	bool allow_redirect,
 	const char *service_suffix)
 {
 	git_net_url tmp = GIT_NET_URL_INIT;
+	git_str asked = GIT_STR_INIT;
 	int error = 0;
 
 	GIT_ASSERT(url);
 	GIT_ASSERT(redirect_location);
+
+	if (service_suffix && allow_redirect) {
+		/* what was asked for, for the message (no user information) */
+		size_t path_len = url->path ? strlen(url->path) : 0;
+		const char *suffix = service_suffix;
+
+		origin_display(&asked, url);
+		if (path_len)
+			git_str_put(&asked, url->path, path_len);
+		if (path_len && url->path[path_len - 1] == '/' && suffix[0] == '/')
+			suffix++;
+		git_str_puts(&asked, suffix);
+	}
+
+	if (!allow_redirect) {
+		error = redirect_refused(url, redirect_location);
+		goto done;
+	}
 
 	if (redirect_location[0] == '/') {
 		git__free(url->path);
@@ -950,41 +1096,62 @@
 			goto done;
 		}
 	} else {
-		git_net_url *original = url;
-
-		if ((error = git_net_url_parse(&tmp, redirect_location)) < 0)
+		bool permitted = false;
+
+		/* An address that does not parse is a refusal, worded like the others (and never printed raw). */
+		if (git_net_url_parse(&tmp, redirect_location) < 0) {
+			error = redirect_refused(url, redirect_location);
 			goto done;
-
-		/* Validate that this is a legal redirection */
-
-		if (original->scheme &&
-		    strcmp(original->scheme, tmp.scheme) != 0 &&
-		    strcmp(tmp.scheme, "https") != 0) {
-			git_error_set(GIT_ERROR_NET, "cannot redirect from '%s' to '%s'",
-				original->scheme, tmp.scheme);
-
-			error = -1;
+		}
+
+		/*
+		 * A part that is missing (an address of a relative kind, an empty one, `https:///x`, `foo://h/x`) on either
+		 * side is a refusal: there is nothing to prove that it is the same server.
+		 */
+		if (url->scheme && url->host && url->port && tmp.scheme && tmp.host && tmp.port &&
+			tmp.host[0] != '\0') {
+			bool same_host = (git__strcasecmp(url->host, tmp.host) == 0);
+			bool same_scheme = (strcmp(url->scheme, tmp.scheme) == 0);
+			bool same_port = (strcmp(url->port, tmp.port) == 0);
+			bool upgrade = (strcmp(url->scheme, "http") == 0 && strcmp(tmp.scheme, "https") == 0 &&
+				strcmp(url->port, "80") == 0 && strcmp(tmp.port, "443") == 0);
+
+			permitted = same_host && ((same_scheme && same_port) || upgrade);
+		}
+
+		if (!permitted) {
+			error = redirect_refused(url, redirect_location);
 			goto done;
 		}
 
-		if (original->host &&
-		    !allow_offsite &&
-		    git__strcasecmp(original->host, tmp.host) != 0) {
-			git_error_set(GIT_ERROR_NET, "cannot redirect from '%s' to '%s'",
-				original->host, tmp.host);
-
-			error = -1;
-			goto done;
-		}
+		/* No user information from the server. The first address's own stays (same server). */
+		git__free(tmp.username);
+		tmp.username = NULL;
+		git__free(tmp.password);
+		tmp.password = NULL;
 
 		git_net_url_swap(url, &tmp);
-	}
-
-	/* Remove the service suffix if it was given to us */
-	if (service_suffix)
-		remove_service_suffix(url, service_suffix);
+
+		/* `tmp` holds the previous address now */
+		url->username = tmp.username;
+		tmp.username = NULL;
+		url->password = tmp.password;
+		tmp.password = NULL;
+	}
+
+	/*
+	 * Remove the service suffix if it was given to us. Simple Git Desktop: as Git does ("unable to update url base from
+	 * redirection"), a redirect to an address that does not end with what was asked for (`/info/refs?service=...`) is
+	 * refused before anything else is sent: the rest of the address would be guessed, and the next request would go to
+	 * a wrong one.
+	 */
+	if (service_suffix && !remove_service_suffix(url, service_suffix)) {
+		error = redirect_different_tail(asked.ptr ? asked.ptr : "", redirect_location);
+		goto done;
+	}
 
 done:
+	git_str_dispose(&asked);
 	git_net_url_dispose(&tmp);
 	return error;
 }
@@ -1006,7 +1173,7 @@
 
 bool git_net_url_is_ipv6(git_net_url *url)
 {
-	return (strchr(url->host, ':') != NULL);
+	return (url->host && strchr(url->host, ':') != NULL);
 }
 
 void git_net_url_swap(git_net_url *a, git_net_url *b)
@@ -1096,8 +1263,12 @@
 		port_len = pattern_len - wildcard - domain_len - 1;
 	}
 
+	/* Simple Git Desktop: an address without a host or port matches no pattern */
+	if (!url->host)
+		return false;
+
 	/* A pattern's port *must* match if it's specified */
-	if (port_len && git__strlcmp(url->port, port, port_len) != 0)
+	if (port_len && (!url->port || git__strlcmp(url->port, port, port_len) != 0))
 		return false;
 
 	/* No wildcard?  Host must match exactly. */
```

### 3. config.c and config_file.c (a setting without a value)

A setting that has no value (`rebase` alone on a line of `[branch "x"]`) reads as NULL, and libgit2 matched a regular
expression against it or compiled it: an access violation that ends the process. `multivar_iter_next` (the iterator behind
`git_config_get_multivar_foreach`) and `write_on_variable` (`git_config_set_multivar` and `_delete_multivar`, which libgit2
itself calls when it writes a remote's refspec) now match an empty string. (`diff.<driver>.funcname` and `xfuncname` without
a value were checked and do not crash: `diff_driver_add_patterns` ends its loop on NULL, so diff_driver.c is unchanged.)

```diff
--- a/libgit2/src/libgit2/config.c
+++ b/libgit2/src/libgit2/config.c
@@ -1107,7 +1107,9 @@
 		if (!iter->have_regex)
 			return 0;
 
-		if (git_regexp_match(&iter->regex, (*entry)->entry.value) == 0)
+		/* Simple Git Desktop: a setting without a value (`rebase` alone on a line) is NULL; the regular expression is
+		 * matched against an empty string instead of crashing. */
+		if (git_regexp_match(&iter->regex, (*entry)->entry.value ? (*entry)->entry.value : "") == 0)
 			return 0;
 	}
 
```

```diff
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -1066,7 +1066,8 @@
 
 	/* If we have a regex to match the value, see if it matches */
 	if (has_matched && write_data->preg != NULL)
-		has_matched = (git_regexp_match(write_data->preg, var_value) == 0);
+		/* Simple Git Desktop: a setting without a value has none (NULL); match an empty string, do not crash. */
+		has_matched = (git_regexp_match(write_data->preg, var_value ? var_value : "") == 0);
 
 	/* If this isn't the name/value we're looking for, simply dump the
 	 * existing data back out and continue on.
```

### 4. http.c (no empty password first)

An address with a user name and no password (`https://ann@host/...`) made `apply_url_credentials` send an empty password
once per attempt, which counts as a failed sign-in for a server that locks accounts. It now answers `GIT_PASSTHROUGH`
(the credentials callback is asked) for a missing password and for an empty user name with an empty password, and
`GIT_CREDENTIAL_DEFAULT` is no longer given from an address: the account is used only when the callback returns it.

```diff
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -107,14 +107,16 @@
 {
 	GIT_ASSERT_ARG(username);
 
-	if (!password)
-		password = "";
+	/*
+	 * Simple Git Desktop: an address that has a user name and no password is not a sign-in (upstream sent an empty
+	 * password first, once per attempt, which counts as a failed sign-in for accounts that lock), and neither is an
+	 * empty user name with an empty password. The credentials callback is asked instead.
+	 */
+	if (!password || (*username == '\0' && *password == '\0'))
+		return GIT_PASSTHROUGH;
 
 	if (allowed_types & GIT_CREDENTIAL_USERPASS_PLAINTEXT)
 		return git_credential_userpass_plaintext_new(cred, username, password);
-
-	if ((allowed_types & GIT_CREDENTIAL_DEFAULT) && *username == '\0' && *password == '\0')
-		return git_credential_default_new(cred);
 
 	return GIT_PASSTHROUGH;
 }
```

### 5. credential.c, credential.h, ssh_libssh2.c and lib.rs (the agent key a public key file names)

`IdentityFile key.pub`, with the private half only in the SSH agent, is how people with several accounts on one host pick the
right one, and OpenSSH offers just the agent key whose public half is that file (with `IdentitiesOnly yes` nothing else of
the agent). libgit2's agent credential (`git_credential_ssh_key_from_agent`) tries every identity of the agent in the
agent's order, so the first account's key could sign in as the wrong account.

- `git_credential_ssh_key_from_agent_matching(out, username, publickey)` (new; `credential.c`, `credential.h`, declared in
  `lib.rs`) is the agent credential with the base64 text of a public key (the second field of a `.pub` file) in its
  `publickey` field, which is NULL for the agent's own order.
- `ssh_agent_auth` (`ssh_libssh2.c`) decodes it and skips every agent identity whose blob (`libssh2_agent_publickey.blob`,
  `blob_len`) differs. If the agent holds none, it fails with the message `no key of the ssh agent matches the public key`
  (libgit2 keeps the message until the next try; the app reads it to name the file) and with a text that is not base64 it
  fails with a message of its own; neither falls back to the whole agent.
- An agent that connects but cannot list its keys (or fails to give one) is an authentication failure with the message `cannot use the ssh agent`, like one that cannot be reached, so the key file is tried next; libssh2's own agent error code ended the connection.
- The app reads and checks the `.pub` file itself (the key type the file names must be the type the key itself names) and
  refuses by name a file it cannot read or parse (`network_conn.rs`, `agent_key_of_public_file`).

The choice of keys (the order of the IdentityFile lines, with and without `IdentitiesOnly`, a key name with only `.pub`
beside it, a file that cannot be read) is tested in `network_conn.rs`. The matching itself is tested against a test agent on a named pipe and the SSH fixture server, which logs the fingerprint
of every key it is offered (`crates/sgd_core/tests/native_transport.rs`, the tests named `agent`; Windows only).
When the agent cannot be reached or listed the message starts `cannot use the ssh agent` (nothing was offered), which the
app tells from a refused key.

```diff
--- a/libgit2/src/libgit2/transports/credential.c
+++ b/libgit2/src/libgit2/transports/credential.c
@@ -314,6 +314,32 @@
 	return 0;
 }
 
+/* Simple Git Desktop: the ssh agent, but only the key whose public half is `publickey`, a base64 text (the second field of
+ * a .pub file). It is stored in the credential's publickey, which is NULL for the agent's own order, and ssh_agent_auth
+ * offers just the agent identity with the same blob. */
+int git_credential_ssh_key_from_agent_matching(
+	git_credential **cred,
+	const char *username,
+	const char *publickey)
+{
+	git_credential_ssh_key *c;
+
+	GIT_ASSERT_ARG(publickey);
+
+	if (git_credential_ssh_key_from_agent(cred, username) < 0)
+		return -1;
+
+	c = (git_credential_ssh_key *)*cred;
+	c->publickey = git__strdup(publickey);
+	if (!c->publickey) {
+		(*cred)->free(*cred);
+		*cred = NULL;
+		return -1;
+	}
+
+	return 0;
+}
+
 int git_credential_ssh_custom_new(
 	git_credential **cred,
 	const char *username,
```

```diff
--- a/libgit2/include/git2/credential.h
+++ b/libgit2/include/git2/credential.h
@@ -294,6 +294,22 @@
 	const char *username);
 
 /**
+ * Simple Git Desktop: like `git_credential_ssh_key_from_agent`, but only the
+ * agent's key whose public half is `publickey` (base64, the second field of a
+ * .pub file) is offered. If the agent holds no such key the authentication
+ * fails with the message "no key of the ssh agent matches the public key".
+ *
+ * @param out The newly created credential object.
+ * @param username username to use to authenticate
+ * @param publickey the base64 text of the public key to match
+ * @return 0 for success or an error code for failure
+ */
+GIT_EXTERN(int) git_credential_ssh_key_from_agent_matching(
+	git_credential **out,
+	const char *username,
+	const char *publickey);
+
+/**
  * Callback for credential signing.
  *
  * @param session the libssh2 session
```

```diff
--- a/libgit2/src/libgit2/transports/ssh_libssh2.c
+++ b/libgit2/src/libgit2/transports/ssh_libssh2.c
@@ -237,29 +237,55 @@
 	int rc = LIBSSH2_ERROR_NONE;
 
 	struct libssh2_agent_publickey *curr, *prev = NULL;
-
-	LIBSSH2_AGENT *agent = libssh2_agent_init(session);
-
-	if (agent == NULL)
-		return -1;
+	/* Simple Git Desktop: with a public key in the credential only the agent key with the same blob is offered */
+	git_str wanted = GIT_STR_INIT;
+	int match_only = c->publickey != NULL, matched = 0;
+
+	LIBSSH2_AGENT *agent;
+	/* Simple Git Desktop: what the failure message starts with; "cannot use the ssh agent" tells the caller that the agent was
+	 * never asked to sign (it could not be reached or listed), which is not a refusal of a key */
+	const char *failure = "error authenticating";
+
+	if (match_only &&
+	    (git_str_decode_base64(&wanted, c->publickey, strlen(c->publickey)) < 0 || wanted.size == 0)) {
+		git_str_dispose(&wanted);
+		git_error_set(GIT_ERROR_SSH, "the public key to look for in the ssh agent is not valid base64");
+		return LIBSSH2_ERROR_AUTHENTICATION_FAILED;
+	}
+
+	agent = libssh2_agent_init(session);
+
+	if (agent == NULL) {
+		git_str_dispose(&wanted);
+		return -1;
+	}
 
 	rc = libssh2_agent_connect(agent);
 
 	if (rc != LIBSSH2_ERROR_NONE) {
 		rc = LIBSSH2_ERROR_AUTHENTICATION_FAILED;
+		failure = "cannot use the ssh agent";
 		goto shutdown;
 	}
 
 	rc = libssh2_agent_list_identities(agent);
 
-	if (rc != LIBSSH2_ERROR_NONE)
+	if (rc != LIBSSH2_ERROR_NONE) {
+		/* Simple Git Desktop: like the connect failure, an authentication failure (the key file is tried next) and
+		 * not the agent's own error code, which ends the connection */
+		rc = LIBSSH2_ERROR_AUTHENTICATION_FAILED;
+		failure = "cannot use the ssh agent";
 		goto shutdown;
+	}
 
 	while (1) {
 		rc = libssh2_agent_get_identity(agent, &curr, prev);
 
-		if (rc < 0)
+		if (rc < 0) {
+			rc = LIBSSH2_ERROR_AUTHENTICATION_FAILED;
+			failure = "cannot use the ssh agent";
 			goto shutdown;
+		}
 
 		/* rc is set to 1 whenever the ssh agent ran out of keys to check.
 		 * Set the error code to authentication failure rather than erroring
@@ -267,9 +293,24 @@
 		 */
 		if (rc == 1) {
 			rc = LIBSSH2_ERROR_AUTHENTICATION_FAILED;
+			if (match_only && !matched) {
+				/* the message is kept: the caller reads it (see ssh_error below) */
+				libssh2_agent_disconnect(agent);
+				libssh2_agent_free(agent);
+				git_str_dispose(&wanted);
+				git_error_set(GIT_ERROR_SSH, "no key of the ssh agent matches the public key");
+				return rc;
+			}
 			goto shutdown;
 		}
 
+		if (match_only &&
+		    (curr->blob_len != wanted.size || memcmp(curr->blob, wanted.ptr, wanted.size) != 0)) {
+			prev = curr;
+			continue;
+		}
+
+		matched = 1;
 		rc = libssh2_agent_userauth(agent, c->username, curr);
 
 		if (rc == 0)
@@ -281,10 +322,11 @@
 shutdown:
 
 	if (rc != LIBSSH2_ERROR_NONE)
-		ssh_error(session, "error authenticating");
+		ssh_error(session, failure);
 
 	libssh2_agent_disconnect(agent);
 	libssh2_agent_free(agent);
+	git_str_dispose(&wanted);
 
 	return rc;
 }
```

```diff
--- a/lib.rs
+++ b/lib.rs
@@ -3829,6 +3829,12 @@
         out: *mut *mut git_credential,
         username: *const c_char,
     ) -> c_int;
+    /// Simple Git Desktop: the agent, offering only the key whose public half is `publickey` (base64).
+    pub fn git_credential_ssh_key_from_agent_matching(
+        out: *mut *mut git_credential,
+        username: *const c_char,
+        publickey: *const c_char,
+    ) -> c_int;
     #[deprecated(since = "0.19.0", note = "use `git_credential_ssh_key_new`")]
     pub fn git_cred_ssh_key_new(
         out: *mut *mut git_credential,
```

### 6. attr.c (an attribute lookup does not resolve the folder again)

`collect_attr_files` (the one function behind `git_attr_get`, `git_attr_get_many` and `git_attr_foreach`) called
`git_fs_path_find_dir` on the folder of every lookup, and that called `p_realpath`, which on Windows is
`GetFullPathNameW` and `GetLongPathNameW`: about 1.4 ms for each call, twice for each file, so most of the time of a
checkout (16.6 s of 27 s at 6,000 files, found by lane A of the migration; at 20,000 files the clone took 2.6 times as long as
`git clone`). The folder is now the working folder (resolved once, when the repository was opened) plus the relative path
of the lookup, and its parent is taken lexically, which is what `git_fs_path_find_dir` ended with in any case: the test that
would keep a path that is itself a folder is commented out in libgit2, so it always dropped the last part. What the call did
beyond that was the canonical spelling (the capitals on the disk, short names), and on Unix it followed symbolic links. Git
does not resolve the path either: it takes the folders of the path as it is given (and does not read an attributes file
beyond a symbolic link). The attribute cache is keyed by the path of each `.gitattributes`, so the same file under another
spelling is read twice at worst, with the same content.

Test: `cargo test -p sgd_core --test native_attr_lookup` compares the answers for 14 paths and 6 attributes with
`git check-attr`, with the repository opened plainly, in capitals, with `..` in the path and through a junction; it passes
without and with the patch. Measured at 20,000 files with no attributes, the checkout went from 56-65 s to 24-26 s
(`git checkout`: 23-29 s).

```diff
--- a/libgit2/src/libgit2/attr.c
+++ b/libgit2/src/libgit2/attr.c
@@ -648,8 +648,14 @@
 
 	/* Resolve path in a non-bare repo */
 	if (workdir != NULL) {
-		if (!(error = git_repository_workdir_path(&dir, repo, path)))
-			error = git_fs_path_find_dir(&dir);
+		if (!(error = git_repository_workdir_path(&dir, repo, path))) {
+			/* sgd patch: the directory of an attribute lookup is the working folder (resolved when the repository
+			 * was opened) plus a relative path of the tree, so it is not resolved again: p_realpath() asks
+			 * GetLongPathNameW on Windows, which lists every folder of the path, about 1.4 ms per lookup and two
+			 * lookups for every file of a checkout. Git does not resolve it either. */
+			if (!(error = git_fs_path_dirname_r(&dir, dir.ptr)))
+				error = git_fs_path_to_dir(&dir);
+		}
 	}
 	else {
 		error = git_fs_path_dirname_r(&dir, path);
```

### 7. diff_generate.c (a read never refreshes the index)

libgit2 2.0 made a status or a working-folder diff refresh the stat data of index entries it finds unchanged, and write the
index, "on a best-effort basis" unless the caller says otherwise (`git_index_update_t`, `GIT_INDEX_UPDATE_DEFAULT`). The app
writes the index only under its own `index.lock` (`IndexTxn`), and Git may hold that lock at the same moment; a read that
writes the file behind both changes what they are working on. The patch makes the default "no update", as in libgit2 1.9.
A caller that wants the refresh still asks for it (`GIT_INDEX_UPDATE_BEST_EFFORT` or `_REQUIRED`); the app never does.

Test: `cargo test -p sgd_core --test native_index_untouched` (the index file's bytes and modification time are the same
after the engine's status, a working-folder diff and a refresh, on a checkout whose files are racily clean).

```diff
--- a/libgit2/src/libgit2/diff_generate.c
+++ b/libgit2/src/libgit2/diff_generate.c
@@ -1296,10 +1296,16 @@
 	    (index = git_iterator_index(index_iter)) == NULL)
 		mode = GIT_INDEX_UPDATE_NONE;
 
+	/*
+	 * Simple Git Desktop: a read never writes the index unless its caller
+	 * asks for it (GIT_INDEX_UPDATE_BEST_EFFORT or _REQUIRED), as in
+	 * libgit2 1.9. The app writes the index only under its own lock, and a
+	 * status or diff that refreshed the stat data behind it would change
+	 * the file the app (or Git, which may hold index.lock) is working on.
+	 * See third_party/libgit2-sys/README.md in the repository.
+	 */
 	if (mode == GIT_INDEX_UPDATE_DEFAULT)
-		mode = git_index__optional_locks_enabled(diff->base.repo) ?
-			GIT_INDEX_UPDATE_BEST_EFFORT :
-			GIT_INDEX_UPDATE_NONE;
+		mode = GIT_INDEX_UPDATE_NONE;
 
 	/*
 	 * A best-effort update must not write an in-memory index, nor
```

### 8. repository.c (the longest repository folder on Windows, as in 1.9)

Before it opens a repository on Windows, libgit2 checks that the folder leaves room for its longest file name below it
(`objects/pack/pack-<id>.pack.lock`) within `MAX_PATH`. libgit2 2.0 reserves room for a SHA-256 id (64 characters) for
every repository, 1.9 for a SHA-1 id (40), so a repository whose folder is within 24 characters of 1.9's limit no
longer opened, SHA-1 or not (`native_conflict_attrs` makes such a folder). The patch reserves the SHA-1 length again; a
SHA-256 repository near the limit fails at the file that is too long, with libgit2's "path too long".

Test: `cargo test -p sgd_core --test native_conflict_attrs`.

```diff
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -257,9 +257,16 @@
 	 * include the reference name, but will be validated when the
 	 * path is constructed.)
 	 */
+	/*
+	 * Simple Git Desktop: the SHA-1 length, as in libgit2 1.9. With the
+	 * SHA-256 length (2.0), a repository whose folder is within 24
+	 * characters of 1.9's limit no longer opens on Windows, SHA-1 or not;
+	 * a SHA-256 repository near the limit fails at the file that is too
+	 * long instead. See third_party/libgit2-sys/README.md.
+	 */
 	static size_t suffix_len =
 		CONST_STRLEN("objects/pack/pack-.pack.lock") +
-		GIT_OID_MAX_HEXSIZE;
+		GIT_OID_SHA1_HEXSIZE;
 
 	return git_fs_path_validate_str_length_with_suffix(
 		path, suffix_len);
```

### 9. index.c (an index extension that libgit2 does not know is not written back)

libgit2 2.0 keeps a copy of every optional index extension it does not know and writes it back with the changed
entries; 1.9 left them out, and so does Git with one it does not know. Four of them describe the index as it was before
the write: the file monitor's data (`FSMN`), the untracked cache (`UNTR`) and the offsets of the entries (`EOIE`,
`IEOT`). Git would trust them afterwards. The patch leaves them out again; Git makes them anew at its next index write.
A mandatory extension that libgit2 does not know is still an error.

Tests: `cargo test -p sgd_core --test native_write_safety index_features` (each extension) and `t6_with_gits_own_monitor`.

```diff
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -328,16 +328,6 @@ static int extension_cmp(const void *a, const void *b)
 		sizeof(info_a->signature));
 }
 
-static int extension_ondup(void **existing, void *new)
-{
-	const struct index_extension *info = *existing;
-
-	GIT_UNUSED(new);
-
-	git_error_set(GIT_ERROR_INDEX, "found duplicate extension '%.4s'", info->header.signature);
-	return GIT_EEXISTS;
-}
-
 static void index_entry_free(git_index_entry *entry)
 {
 	if (!entry)
@@ -2849,7 +2839,6 @@ static int read_header(struct index_header *dest, const void *buffer)
 
 static int read_extension(size_t *read_len, git_index *index, size_t checksum_size, const char *buffer, size_t buffer_size)
 {
-	struct index_extension *ext;
 	struct index_extension_header dest;
 	size_t total_size;
 
@@ -2878,18 +2867,14 @@ static int read_extension(size_t *read_len, git_index *index, size_t checksum_si
 		} else if (memcmp(dest.signature, INDEX_EXT_CONFLICT_NAME_SIG, 4) == 0) {
 			if (read_conflict_names(index, buffer + 8, dest.extension_size) < 0)
 				return -1;
-		} else {
-			/* Unknown extension; keep a copy of this. */
-			ext = git__malloc(total_size);
-			GIT_ERROR_CHECK_ALLOC(ext);
-
-			memcpy(ext->header.signature, dest.signature, 4);
-			ext->header.extension_size = dest.extension_size;
-
-			memcpy(ext->data, buffer + sizeof(struct index_extension_header), ext->header.extension_size);
-
-			git_vector_insert_sorted(&index->extensions, ext, extension_ondup);
 		}
+		/*
+		 * Simple Git Desktop: any other optional extension is left out, as in
+		 * libgit2 1.9 and in Git. 2.0 keeps a copy and writes it back, but the
+		 * file monitor's data (FSMN), the untracked cache (UNTR) and the entry
+		 * offsets (EOIE, IEOT) describe the index as it was before the write.
+		 * See third_party/libgit2-sys/README.md.
+		 */
 	} else {
 		/* we cannot handle non-ignorable extensions */
 		git_error_set(GIT_ERROR_INDEX, "unsupported mandatory extension: '%.4s'", dest.signature);
```

### 14. transports/httpclient.c, http.c and winhttp.c (challenges and proxies)

`httpclient.c` and `http.c` are libgit2's own HTTP client, used on macOS and Linux; Windows has WinHTTP.

- **A challenge in an answer that refused nothing** (`apply_credentials`). A server that put `WWW-Authenticate` or
  `Proxy-Authenticate` beside a 200 or in a redirect ended the app: the next request went to answer the challenge, had no
  sign-in, and read through the null pointer. With a scheme libgit2 does not know the operation failed instead. Git ignores
  such a header, and so does the client now: without a sign-in, and none begun, there is nothing to do.
- **An http address behind a proxy** (`use_forward_proxy`, `server_connect`). Upstream used a proxy for https (CONNECT) only.
  For an http address it connected to the server itself, and wrote the request meant for the proxy there, with the proxy's
  sign-in in `Proxy-Authorization`. The connection is made to the proxy now, and is the request's from then on.
- **The request line for a proxy** has no user name or password (`generate_request`), as curl writes it.
- **A 407** is answered from its own challenge (`read_response` clears the proxy's old ones), with the kinds of sign-in the
  proxy offered (`handle_proxy_auth` passed the server's). One that comes when the request cannot be repeated says it is the
  proxy's (`handle_response`).
- **Another server or another scheme** (a redirect) never reuses a tunnel, and a request without a proxy never the proxy of
  the one before (`setup_hosts`, `http_client_connect`). The sign-in at the proxy is kept while the proxy is the same: its
  address's sign-in is offered once only, so a second 407 would end the operation.
- **An https proxy's certificate** is checked for the proxy's host, by the system only (git2 has no callback for it). When it
  is refused the message says it is the proxy's (`proxy_connect_stream`), so nobody is asked to trust the server's for it.
- **WinHTTP: a proxy that could not be set** (`winhttp_stream_connect`). `error` held the length of the converted address, not
  a failure, when `WinHttpSetOption(WINHTTP_OPTION_PROXY)` failed. The callers look for a negative value only, so the
  request was sent to the server without the proxy, and with WinHTTP's own redirects and sign-in still on. The same for a request
  header (an `http.extraHeader`) and the options after the proxy. All of them return -1 now.
  **Not compiled and not run**: reasoned from the source and from the documentation of `WinHttpSetOption`,
  `WinHttpAddRequestHeaders` and `MultiByteToWideChar`. The Windows CI has to check: it compiles without a warning; the proxy
  tests of `native_transport.rs` and `native_proxy.rs` pass; a proxy WinHTTP refuses (host `a b`, given to libgit2 directly, as
  the engine refuses it first) ends in "failed to set proxy" with no connection to the server; an `http.extraHeader` with a
  line break ends in "failed to add a header" with no request sent.

Tests: `cargo test -p sgd_core --test native_challenges --test native_proxy`, and with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` `--test native_http_proxy --test native_transport`.

```diff
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -570,6 +570,14 @@ static int apply_credentials(
 	if (!auth && !git_vector_length(challenges))
 		return 0;
 
+	/*
+	 * Simple Git Desktop: a challenge in an answer that refused nothing (beside
+	 * a 200, in a redirect) comes here without credentials: nothing to do.
+	 * Upstream read through the null pointer. See third_party/libgit2-sys/README.md.
+	 */
+	if (!credentials)
+		return 0;
+
 	if (!auth) {
 		challenge = init_auth_context(server, challenges, credentials);
 		auth = server->auth_context;
@@ -709,6 +717,18 @@ static bool use_connect_proxy(git_http_client *client)
     return client->proxy.url.host && !strcmp(client->server.url.scheme, "https");
 }
 
+/*
+ * Simple Git Desktop: an http address behind a proxy. The request goes to the
+ * proxy itself, with the whole address in its first line; there is no CONNECT.
+ * Upstream wrote that request (and the proxy's credentials) to the server.
+ * The connection to the proxy is then `client->server.stream`: all that
+ * follows (bodies, answers) belongs to the one request.
+ */
+static bool use_forward_proxy(git_http_client *client)
+{
+	return client->proxy.url.host && strcmp(client->server.url.scheme, "https");
+}
+
 static int generate_request(
 	git_http_client *client,
 	git_http_request *request)
@@ -727,10 +747,13 @@ static int generate_request(
 	git_str_puts(buf, name_for_method(request->method));
 	git_str_putc(buf, ' ');
 
-	if (request->proxy && strcmp(request->url->scheme, "https"))
-		git_net_url_fmt(buf, request->url);
-	else
-		git_net_url_fmt_path(buf, request->url);
+	/* Simple Git Desktop: the address for a proxy has no user name or password */
+	if (request->proxy && strcmp(request->url->scheme, "https")) {
+		git_str_printf(buf, "%s://", request->url->scheme);
+		puts_host_and_port(buf, request->url, false);
+	}
+
+	git_net_url_fmt_path(buf, request->url);
 
 	git_str_puts(buf, " HTTP/1.1\r\n");
 
@@ -926,7 +949,7 @@ static int setup_hosts(
 	git_http_client *client,
 	git_http_request *request)
 {
-	int ret, diff = 0;
+	int ret, diff = 0, proxy_diff = 0;
 
 	GIT_ASSERT_ARG(client);
 	GIT_ASSERT_ARG(request);
@@ -938,19 +961,34 @@ static int setup_hosts(
 
 	diff |= ret;
 
-	if (request->proxy &&
-	    (ret = server_setup_from_url(&client->proxy, request->proxy)) < 0)
-		return ret;
+	if (request->proxy) {
+		if ((proxy_diff = server_setup_from_url(&client->proxy, request->proxy)) < 0)
+			return proxy_diff;
+	} else if (client->proxy.url.host) {
+		/* Simple Git Desktop: the proxy of an earlier request is not this one's */
+		git_net_url_dispose(&client->proxy.url);
+		proxy_diff = 1;
+	}
 
-	diff |= ret;
+	diff |= proxy_diff;
 
 	if (diff) {
 		free_auth_context(&client->server);
-		free_auth_context(&client->proxy);
 
 		client->connected = 0;
+
+		/* Simple Git Desktop: a tunnel leads to one server only */
+		client->proxy_connected = 0;
 	}
 
+	/*
+	 * Simple Git Desktop: another server behind the same proxy (a redirect
+	 * from http to https) keeps the sign-in at the proxy. Its address's
+	 * credentials are offered once only, so a second 407 would end it.
+	 */
+	if (proxy_diff)
+		free_auth_context(&client->proxy);
+
 	return 0;
 }
 
@@ -978,6 +1016,29 @@ GIT_INLINE(void) save_early_response(
 	memset(response, 0, sizeof(git_http_response));
 }
 
+/*
+ * Simple Git Desktop: connects to the proxy. A certificate that is refused is
+ * said to be the proxy's, so that nobody is asked to trust the server's.
+ */
+static int proxy_connect_stream(git_http_client *client)
+{
+	int error;
+
+	if ((error = server_create_stream(&client->proxy)) < 0)
+		return error;
+
+	error = server_connect_stream(&client->proxy,
+		client->opts.proxy_certificate_check_cb,
+		client->opts.proxy_certificate_check_payload);
+
+	if (error == GIT_ECERTIFICATE)
+		git_error_set(GIT_ERROR_HTTP,
+			"the certificate of the proxy %s is not valid",
+			client->proxy.url.host);
+
+	return error;
+}
+
 static int proxy_connect(
 	git_http_client *client,
 	git_http_request *request)
@@ -989,10 +1050,7 @@ static int proxy_connect(
 		git_trace(GIT_TRACE_DEBUG, "Connecting to proxy %s port %s",
 			  client->proxy.url.host, client->proxy.url.port);
 
-		if ((error = server_create_stream(&client->proxy)) < 0 ||
-		    (error = server_connect_stream(&client->proxy,
-			client->opts.proxy_certificate_check_cb,
-			client->opts.proxy_certificate_check_payload)) < 0)
+		if ((error = proxy_connect_stream(client)) < 0)
 			goto done;
 
 		client->proxy_connected = 1;
@@ -1041,6 +1099,19 @@ static int server_connect(git_http_client *client)
 
 	client->current_server = SERVER;
 
+	/*
+	 * Simple Git Desktop: made and checked as a connection to the proxy (its
+	 * address, its certificate, its callback), then used for the request.
+	 */
+	if (use_forward_proxy(client)) {
+		if ((error = proxy_connect_stream(client)) < 0)
+			goto done;
+
+		client->server.stream = client->proxy.stream;
+		client->proxy.stream = NULL;
+		goto done;
+	}
+
 	if (client->proxy.stream)
 		error = git_tls_stream_wrap(&client->server.stream, client->proxy.stream, url->host);
 	else
@@ -1104,6 +1175,12 @@ static int http_client_connect(
 
 		if ((error = proxy_connect(client, request)) < 0)
 			goto on_error;
+	} else {
+		/* Simple Git Desktop: no tunnel is left from an earlier request */
+		close_stream(&client->proxy);
+		reset_auth_connection(&client->proxy);
+
+		client->proxy_connected = 0;
 	}
 
 	git_trace(GIT_TRACE_DEBUG, "Connecting to remote %s port %s",
@@ -1451,6 +1528,10 @@ int git_http_client_read_response(
 		git_vector_dispose_deep(&client->proxy.auth_challenges);
 	} else if(client->current_server == SERVER) {
 		git_vector_dispose_deep(&client->server.auth_challenges);
+
+		/* Simple Git Desktop: one answer, from the proxy or through it */
+		if (use_forward_proxy(client))
+			git_vector_dispose_deep(&client->proxy.auth_challenges);
 	}
 
 	client->state = READING_RESPONSE;
```

```diff
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -214,7 +214,7 @@ GIT_INLINE(int) handle_proxy_auth(
 	return handle_auth(
 		&transport->proxy,
 		SERVER_TYPE_PROXY,
-		response->server_auth_schemetypes,
+		response->proxy_auth_schemetypes, /* Simple Git Desktop: upstream passed the server's */
 		response->proxy_auth_credtypes,
 		connect_opts->proxy_opts.credentials,
 		connect_opts->proxy_opts.payload);
@@ -274,8 +274,11 @@ static int handle_response(
 			return error;
 
 		return git_http_client_skip_body(transport->http_client);
-	} else if (response->status == GIT_HTTP_STATUS_UNAUTHORIZED ||
-	           response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED) {
+	} else if (response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED) {
+		/* Simple Git Desktop: told apart from the server's question */
+		git_error_set(GIT_ERROR_HTTP, "proxy authentication required again");
+		return GIT_EAUTH;
+	} else if (response->status == GIT_HTTP_STATUS_UNAUTHORIZED) {
 		git_error_set(GIT_ERROR_HTTP, "unexpected authentication failure");
 		return GIT_EAUTH;
 	}
```

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -546,6 +546,12 @@ static int winhttp_stream_connect(winhttp_stream *s)
 			sizeof(WINHTTP_PROXY_INFO))) {
 			git_error_set(GIT_ERROR_OS, "failed to set proxy");
 			git__free(proxy_wide);
+			/*
+			 * Simple Git Desktop: `error` holds the length of the converted
+			 * address here. Upstream returned that as a success, and the
+			 * request went to the server without the proxy.
+			 */
+			error = -1;
 			goto on_error;
 		}
 
@@ -555,6 +561,9 @@ static int winhttp_stream_connect(winhttp_stream *s)
 			goto on_error;
 	}
 
+	/* Simple Git Desktop: the steps below go to on_error without setting it */
+	error = -1;
+
 	/* Disable WinHTTP redirects so we can handle them manually. Why, you ask?
 	 * http://social.msdn.microsoft.com/Forums/windowsdesktop/en-US/b2ff8879-ab9f-4218-8f09-16d25dff87ae
 	 */
@@ -643,6 +652,8 @@ static int winhttp_stream_connect(winhttp_stream *s)
 				WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
 				git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
 				git__free(custom_header_wide);
+				/* Simple Git Desktop: it holds the header's length (see the proxy above) */
+				error = -1;
 				goto on_error;
 			}
 
```

## Licence

libgit2 is GPL-2.0 with a linking exception (`libgit2/COPYING`); its reftable library (`libgit2/deps/reftable`, taken from
Git) is BSD-3-Clause, "Copyright (c) 2020, Google LLC" (`libgit2/deps/reftable/LICENSE`); the crate's own files are MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE`). A modified libgit2 stays under its licence, and this folder is its source. The licence
files are unchanged. `tools/gpui/licences.py` (`REVIEWED`) records the decision, and the generated
`licenses/THIRD-PARTY-LICENSES.txt` lists the crate as coming from this folder.

## Upgrading libgit2-sys

1. Find the new version (`cargo update -p libgit2-sys --precise <version>` with the `[patch]` line commented out
   resolves it; `git2` decides which versions are allowed). Unpack its `.crate` (from `~/.cargo/registry/cache`, or
   `cargo vendor` in a scratch folder) over this folder, delete files that no longer exist upstream, and keep this README.
2. Re-apply the patches (the diffs above): `git apply --directory=third_party/libgit2-sys --whitespace=nowarn` the diff above, or edit
   `libgit2/src/libgit2/sysdir.c` by hand: put the early `return 0;` (with its comment) after the declarations of
   `git_win32__find_system_dirs`. If libgit2 moved the function, the goal is the same: on Windows no lookup of
   `git.exe`, `git.cmd` or the registry key.
3. Update the versions and the SHA-256 above, `cargo metadata` to refresh `Cargo.lock`, and run
   `python tools/gpui/licences.py generate` (the bundle must match) and `python tools/gpui/licences.py check`.
4. `cargo test -p sgd_core --test libgit2_system_dirs` must pass (it fails when the lookup is back), and so must
   `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test -p sgd_core --test native_transport --test native_g2` (redirects, the Windows
   account, certificates, timeouts). Check again that
   libgit2 has no other look-up or start the app can reach: `git_process_start` is called only from
   `transports/ssh_exec.c`, which is compiled only with `GIT_SSH_EXEC` (this build defines `GIT_SSH` and
   `GIT_SSH_LIBSSH2`, never `GIT_SSH_EXEC`); `RegOpenKeyExW` is used only in `sysdir.c`; `git_fs_path_find_executable` only by the process code.
   `build.rs` of `libgit2-sys` runs `git submodule update` only when the vendored sources are missing.
