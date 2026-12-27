# libgit2-sys, patched

This folder is the published crate **libgit2-sys 0.19.0+2.0.0** (libgit2 2.0.0) with changes to libgit2 (every changed file has its
diff below: `grep '^+++ b/' README.md`) and declarations in the crate's `lib.rs` (patches 5, 9 and 16); the list below says which change does what. It replaces the crates.io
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

### 9. refdb_reftable.c, deps/reftable/stack.c and lib.rs (several references and their logs in one table)

libgit2's reftable backend has no transactions ("TODO: transaction API"), so no commit, branch or fetch of the engine could be
written. Its single writes also decide about the logs themselves: a commit in a linked worktree wrote HEAD's line into the
main worktree's log, and an update to the same value wrote no line, which Git does.

- `git_reftable_apply` takes a list of references with their expected and new values and with the log lines to append, replace or
  delete. It locks every store the list concerns, compares all expectations and names, and writes one table for each store. The
  line of a linked worktree's HEAD goes to that worktree's store. After an error nothing has changed. With two stores the
  second one can fail after the first was written; the answer is then `GIT_REFTABLE_PARTLY`, not an error.
- A table that is in the list counts as written, whatever becomes of the reload and the merging of tables after it: otherwise a
  commit that was made would be shown as failed and made twice. `reftable_addition_is_committed` (`stack.c`,
  `reftable-stack.h`) tells.
- `git_reftable_read` and `git_reftable_read_log` read the store in a Git folder that belongs to no open repository (another
  worktree, a submodule). The log's lines come with their keys, which a single deletion needs (`git stash drop`).

The functions are declared in `include/git2/sys/refdb_backend.h` and `lib.rs`; `third_party/git2/src/reftable.rs` wraps them.

Test: `cargo test -p sgd_core --test native_reftable_batch --test native_reftable_safety` (need Git 2.48 or later). The second one
has Git writing the same store at the same time, killed writers, and a store that fails between the two.

```diff
--- a/libgit2/deps/reftable/reftable-stack.h
+++ b/libgit2/deps/reftable/reftable-stack.h
@@ -76,6 +76,13 @@
  * reftable_addition_destroy should still be called.
  */
 int reftable_addition_commit(struct reftable_addition *add);
+
+/*
+ * Simple Git Desktop: whether the new tables are in the list. An error of
+ * reftable_addition_commit can come after that, from the reload or from the
+ * merging of tables. See third_party/libgit2-sys/README.md, patch 9.
+ */
+int reftable_addition_is_committed(const struct reftable_addition *add);
 
 /* Release all non-committed data from the transaction, and deallocate the
  * transaction. Releases the lock if held. */
--- a/libgit2/deps/reftable/stack.c
+++ b/libgit2/deps/reftable/stack.c
@@ -674,6 +674,12 @@
 	 */
 	unsigned int locked : 1;
 
+	/*
+	 * Simple Git Desktop: the new list of tables is in place. See
+	 * third_party/libgit2-sys/README.md, patch 9.
+	 */
+	unsigned int committed : 1;
+
 	char **new_tables;
 	size_t new_tables_len, new_tables_cap;
 	uint64_t next_update_index;
@@ -799,6 +805,11 @@
 	reftable_free(add);
 }
 
+int reftable_addition_is_committed(const struct reftable_addition *add)
+{
+	return add->committed;
+}
+
 int reftable_addition_commit(struct reftable_addition *add)
 {
 	struct reftable_buf table_list = REFTABLE_BUF_INIT;
@@ -839,6 +850,7 @@
 		goto done;
 	}
 	add->locked = 0;
+	add->committed = 1;
 
 	/* success, no more state to clean up. */
 	for (i = 0; i < add->new_tables_len; i++)
--- a/libgit2/include/git2/sys/refdb_backend.h
+++ b/libgit2/include/git2/sys/refdb_backend.h
@@ -8,6 +8,7 @@
 #define INCLUDE_sys_git_refdb_backend_h__
 
 #include "git2/common.h"
+#include "git2/buffer.h"
 #include "git2/types.h"
 #include "git2/oid.h"
 
@@ -412,6 +413,118 @@
 	git_refdb *refdb,
 	git_refdb_backend *backend);
 
+/*
+ * Simple Git Desktop: reads and writes of a reftable store that the reference
+ * API above has no words for. See third_party/libgit2-sys/README.md, patch 9.
+ */
+
+/** What a reference has to be for `git_reftable_apply` to go on. Ids are of the repository's format. */
+typedef enum {
+	GIT_REFTABLE_EXPECT_ANY = 0,
+	GIT_REFTABLE_EXPECT_ABSENT = 1,
+	GIT_REFTABLE_EXPECT_ID = 2,
+	GIT_REFTABLE_EXPECT_SYMBOLIC = 3
+} git_reftable_expect_t;
+
+/** What `git_reftable_apply` does with a reference. */
+typedef enum {
+	GIT_REFTABLE_KEEP = 0,
+	GIT_REFTABLE_SET_ID = 1,
+	GIT_REFTABLE_SET_SYMBOLIC = 2,
+	GIT_REFTABLE_DELETE = 3
+} git_reftable_change_t;
+
+/** A line of a reference's log. `key` is its place in the store. */
+typedef struct {
+	uint64_t key;
+	git_oid old_id;
+	git_oid new_id;
+	const char *name;
+	const char *email;
+	const char *message;
+	int64_t time;
+	int offset; /**< minutes */
+} git_reftable_log_line;
+
+typedef struct {
+	const char *refname;
+	int expect; /**< a git_reftable_expect_t */
+	int change; /**< a git_reftable_change_t */
+	git_oid expect_id;
+	git_oid id;
+	const char *expect_target;
+	const char *target;
+
+	/** Take over the whole log of this reference, which loses it. */
+	const char *log_from;
+	/** Delete the log that is there. */
+	int drop_log;
+
+	/**
+	 * Lines to write, the oldest first. A line with the key 0 is
+	 * appended; one with another key replaces the line with that key.
+	 */
+	const git_reftable_log_line *lines;
+	size_t lines_len;
+	/** Keys of the lines to delete. */
+	const uint64_t *drop_keys;
+	size_t drop_keys_len;
+} git_reftable_edit;
+
+/** Zero means the default everywhere. */
+typedef struct {
+	long lock_timeout_ms;
+	unsigned int permissions;
+	uint32_t block_size;
+	uint16_t restart_interval;
+	uint8_t compaction_factor;
+	uint8_t skip_index_objects;
+} git_reftable_options;
+
+/** The store of the shared references was written, the worktree's was not. */
+#define GIT_REFTABLE_PARTLY 1
+
+/**
+ * Apply all edits, as one table for each store they concern: the shared
+ * references' and, in a linked worktree, the worktree's own. All stores are
+ * locked before anything is compared, and nothing is written when an
+ * expectation does not hold or a name is in the way.
+ *
+ * @param failed the index of the edit that was refused, `SIZE_MAX` if none was
+ * @return 0, `GIT_REFTABLE_PARTLY`, or an error; after an error nothing changed
+ */
+GIT_EXTERN(int) git_reftable_apply(
+	size_t *failed,
+	git_repository *repo,
+	const git_reftable_edit *edits,
+	size_t edits_len,
+	const git_reftable_options *options);
+
+/**
+ * Read one reference from the store of the Git folder `folder`, which need not
+ * belong to an open repository (another worktree, a submodule).
+ *
+ * @param target set for a symbolic reference; dispose it with `git_buf_dispose`
+ * @return 0, `GIT_ENOTFOUND`, or an error
+ */
+GIT_EXTERN(int) git_reftable_read(
+	git_oid *id,
+	git_buf *target,
+	const char *folder,
+	git_oid_t oid_type,
+	const char *refname);
+
+typedef int GIT_CALLBACK(git_reftable_log_cb)(
+	const git_reftable_log_line *line, void *payload);
+
+/** Read the log of a reference, the newest line first; see `git_reftable_read`. */
+GIT_EXTERN(int) git_reftable_read_log(
+	const char *folder,
+	git_oid_t oid_type,
+	const char *refname,
+	git_reftable_log_cb callback,
+	void *payload);
+
 /** @} */
 GIT_END_DECL
 
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -7,6 +7,9 @@
 
 #include "refdb_reftable.h"
 
+#include "array.h"
+#include "buf.h"
+#include "odb.h"
 #include "fs_path.h"
 #include "refdb.h"
 #include "reflog.h"
@@ -1964,6 +1967,679 @@
 	return error;
 }
 
+/*
+ * Simple Git Desktop: several references and their logs in one table for each
+ * store. See third_party/libgit2-sys/README.md, patch 9.
+ */
+
+typedef struct {
+	git_repository *repo;
+	refdb_reftable_stack *stack;
+	const git_reftable_edit *edits;
+	size_t edits_len;
+	git_vector changes;
+	/* the store that this table goes to */
+	bool worktree;
+	size_t failed;
+	/* libgit2's error, where the library's would say less */
+	int error;
+} refdb_reftable_apply_data;
+
+static bool refdb_reftable_apply_is_here(const refdb_reftable_apply_data *data, const char *refname)
+{
+	return !git_repository_is_worktree(data->repo) ||
+		git_reference__is_per_worktree_ref(refname) == data->worktree;
+}
+
+/* What the caller got wrong; everything else depends on the store. */
+static int refdb_reftable_apply_check(git_repository *repo, const git_reftable_edit *edit)
+{
+	git_oid_t type = repo->oid_type;
+	bool good = edit->refname != NULL;
+	size_t i;
+	int valid, error;
+
+	if (edit->expect == GIT_REFTABLE_EXPECT_ID)
+		good = good && edit->expect_id.type == type;
+	else if (edit->expect == GIT_REFTABLE_EXPECT_SYMBOLIC)
+		good = good && edit->expect_target != NULL;
+
+	/* a log moves within its store only */
+	if (good && edit->log_from && git_repository_is_worktree(repo))
+		good = !git_reference__is_per_worktree_ref(edit->log_from) ==
+			!git_reference__is_per_worktree_ref(edit->refname);
+
+	if (edit->change == GIT_REFTABLE_SET_ID)
+		good = good && edit->id.type == type && !git_oid_is_zero(&edit->id);
+	else if (edit->change == GIT_REFTABLE_SET_SYMBOLIC)
+		good = good && edit->target != NULL;
+
+	for (i = 0; good && i < edit->lines_len; i++)
+		good = edit->lines[i].old_id.type == type && edit->lines[i].new_id.type == type;
+
+	if (!good) {
+		git_error_set(GIT_ERROR_REFERENCE, "invalid change of the reference '%s'",
+			edit->refname ? edit->refname : "");
+		return GIT_EINVALID;
+	}
+
+	if (edit->change != GIT_REFTABLE_SET_ID && edit->change != GIT_REFTABLE_SET_SYMBOLIC)
+		return 0;
+
+	if ((error = git_reference_name_is_valid(&valid, edit->refname)) < 0)
+		return error;
+	if (valid && edit->change == GIT_REFTABLE_SET_SYMBOLIC &&
+	    (error = git_reference_name_is_valid(&valid, edit->target)) < 0)
+		return error;
+	if (!valid) {
+		git_error_set(GIT_ERROR_REFERENCE, "'%s' is not a valid reference name", edit->refname);
+		return GIT_EINVALIDSPEC;
+	}
+	return 0;
+}
+
+static int refdb_reftable_apply_expect(refdb_reftable_apply_data *data,
+				       const git_reftable_edit *edit, bool *exists)
+{
+	struct reftable_ref_record ref = { 0 };
+	const unsigned char *id;
+	bool holds = true;
+	int error;
+
+	if ((error = reftable_stack_read_ref(data->stack->stack, edit->refname, &ref)) < 0) {
+		error = refdb_reftable_error(error, "failed reading reference");
+		goto out;
+	}
+	*exists = (error == 0);
+	error = 0;
+
+	switch (edit->expect) {
+	case GIT_REFTABLE_EXPECT_ANY:
+		break;
+	case GIT_REFTABLE_EXPECT_ABSENT:
+		holds = !*exists;
+		break;
+	case GIT_REFTABLE_EXPECT_ID:
+		id = *exists ? reftable_ref_record_val1(&ref) : NULL;
+		holds = id && !memcmp(id, edit->expect_id.id, git_oid_size(data->repo->oid_type));
+		break;
+	case GIT_REFTABLE_EXPECT_SYMBOLIC:
+		holds = *exists && ref.value_type == REFTABLE_REF_SYMREF &&
+			!strcmp(ref.value.symref, edit->expect_target);
+		break;
+	}
+
+	if (!holds) {
+		git_error_set(GIT_ERROR_REFERENCE,
+			"old value of reference '%s' does not match", edit->refname);
+		error = GIT_EMODIFIED;
+	}
+
+out:
+	reftable_ref_record_release(&ref);
+	return error;
+}
+
+/* The edits that change a reference, by name, for `data->changes`. */
+static int refdb_reftable_apply_cmp(const void *a, const void *b)
+{
+	return strcmp(((const git_reftable_edit *) a)->refname, ((const git_reftable_edit *) b)->refname);
+}
+
+static int refdb_reftable_apply_key_cmp(const void *name, const void *edit)
+{
+	return strcmp(name, ((const git_reftable_edit *) edit)->refname);
+}
+
+static bool refdb_reftable_apply_deletes(refdb_reftable_apply_data *data, const char *refname)
+{
+	size_t pos;
+
+	if (git_vector_bsearch2(&pos, &data->changes, refdb_reftable_apply_key_cmp, refname) < 0)
+		return false;
+	return ((const git_reftable_edit *) git_vector_get(&data->changes, pos))->change == GIT_REFTABLE_DELETE;
+}
+
+/*
+ * A new reference `a/b` is refused when there is a reference `a` or `a/b/c`
+ * that this batch does not delete, or when the batch makes one.
+ */
+static int refdb_reftable_apply_available(refdb_reftable_apply_data *data, const char *refname)
+{
+	struct reftable_ref_record ref = { 0 };
+	struct reftable_iterator iter = { 0 };
+	const git_reftable_edit *other;
+	git_str buf = GIT_STR_INIT;
+	int error;
+	size_t i;
+
+	if ((error = git_str_printf(&buf, "%s/", refname)) < 0)
+		goto out;
+
+	/* the first one that this batch makes below it, if any */
+	git_vector_bsearch2(&i, &data->changes, refdb_reftable_apply_key_cmp, buf.ptr);
+	for (; (other = git_vector_get(&data->changes, i)) != NULL &&
+	       !git__prefixcmp(other->refname, buf.ptr); i++) {
+		if (other->change == GIT_REFTABLE_DELETE)
+			continue;
+		git_error_set(GIT_ERROR_REFERENCE,
+			"cannot create '%s' and '%s' together", refname, other->refname);
+		error = GIT_EDIRECTORY;
+		goto out;
+	}
+
+	if ((error = reftable_stack_init_ref_iterator(data->stack->stack, &iter)) < 0 ||
+	    (error = reftable_iterator_seek_ref(&iter, buf.ptr)) < 0) {
+		error = refdb_reftable_error(error, "could not check for nested references");
+		goto out;
+	}
+
+	while (1) {
+		if ((error = reftable_iterator_next_ref(&iter, &ref)) < 0) {
+			error = refdb_reftable_error(error, "could not check for nested references");
+			goto out;
+		}
+		if (error > 0 || git__prefixcmp(ref.refname, buf.ptr))
+			break;
+		if (refdb_reftable_apply_deletes(data, ref.refname))
+			continue;
+
+		git_error_set(GIT_ERROR_REFERENCE,
+			"cannot create '%s': '%s' exists", refname, ref.refname);
+		error = GIT_EDIRECTORY;
+		goto out;
+	}
+
+	if ((error = git_str_sets(&buf, refname)) < 0)
+		goto out;
+	while (strchr(buf.ptr, '/')) {
+		git_str_rtruncate_at_char(&buf, '/');
+
+		if ((error = reftable_stack_read_ref(data->stack->stack, buf.ptr, &ref)) < 0) {
+			error = refdb_reftable_error(error, "could not check for nested references");
+			goto out;
+		}
+		if (error == 0 && !refdb_reftable_apply_deletes(data, buf.ptr)) {
+			git_error_set(GIT_ERROR_REFERENCE,
+				"cannot create '%s': '%s' exists", refname, buf.ptr);
+			error = GIT_EDIRECTORY;
+			goto out;
+		}
+	}
+	error = 0;
+
+out:
+	reftable_ref_record_release(&ref);
+	reftable_iterator_destroy(&iter);
+	git_str_dispose(&buf);
+	return error;
+}
+
+static int refdb_reftable_apply_ref(struct reftable_ref_record *out,
+				    refdb_reftable_apply_data *data,
+				    const git_reftable_edit *edit, uint64_t update_index)
+{
+	git_object *object = NULL, *peeled = NULL;
+	size_t id_size = git_oid_size(data->repo->oid_type), len;
+	git_object_t type;
+	git_odb *odb;
+	int error = 0;
+
+	/* the name and the target stay the caller's: the record is not released */
+	out->refname = (char *) edit->refname;
+	out->update_index = update_index;
+
+	switch (edit->change) {
+	case GIT_REFTABLE_DELETE:
+		out->value_type = REFTABLE_REF_DELETION;
+		break;
+	case GIT_REFTABLE_SET_SYMBOLIC:
+		out->value_type = REFTABLE_REF_SYMREF;
+		out->value.symref = (char *) edit->target;
+		break;
+	default:
+		if ((error = git_repository_odb__weakptr(&odb, data->repo)) < 0 ||
+		    (error = git_odb_read_header(&len, &type, odb, &edit->id)) < 0)
+			break;
+		if (type != GIT_OBJECT_TAG) {
+			out->value_type = REFTABLE_REF_VAL1;
+			memcpy(out->value.val1, edit->id.id, id_size);
+			break;
+		}
+		/* a tag's record holds what it points at, too */
+		if ((error = git_object_lookup(&object, data->repo, &edit->id, GIT_OBJECT_TAG)) < 0 ||
+		    (error = git_object_peel(&peeled, object, GIT_OBJECT_ANY)) < 0)
+			break;
+		out->value_type = REFTABLE_REF_VAL2;
+		memcpy(out->value.val2.value, edit->id.id, id_size);
+		memcpy(out->value.val2.target_value, git_object_id(peeled)->id, id_size);
+		break;
+	}
+
+	git_object_free(peeled);
+	git_object_free(object);
+	return error;
+}
+
+typedef git_array_t(struct reftable_log_record) refdb_reftable_logs;
+
+static int refdb_reftable_apply_line(refdb_reftable_logs *logs,
+				     refdb_reftable_apply_data *data,
+				     const char *refname,
+				     const git_reftable_log_line *line, uint64_t key)
+{
+	struct reftable_log_record *record = git_array_alloc(*logs);
+	size_t id_size = git_oid_size(data->repo->oid_type);
+
+	GIT_ERROR_CHECK_ALLOC(record);
+	memset(record, 0, sizeof(*record));
+	record->value_type = REFTABLE_LOG_UPDATE;
+	record->update_index = key;
+	memcpy(record->value.update.old_hash, line->old_id.id, id_size);
+	memcpy(record->value.update.new_hash, line->new_id.id, id_size);
+	record->value.update.time = (uint64_t) line->time;
+	record->value.update.tz_offset = refdb_reftable_zone_from_minutes(line->offset);
+	record->refname = git__strdup(refname);
+	record->value.update.name = git__strdup(line->name ? line->name : "");
+	record->value.update.email = git__strdup(line->email ? line->email : "");
+	record->value.update.message = git__strdup(line->message ? line->message : "");
+
+	if (!record->refname || !record->value.update.name ||
+	    !record->value.update.email || !record->value.update.message)
+		return -1;
+	return 0;
+}
+
+static int refdb_reftable_apply_drop(refdb_reftable_logs *logs, const char *refname, uint64_t key)
+{
+	struct reftable_log_record *record = git_array_alloc(*logs);
+
+	GIT_ERROR_CHECK_ALLOC(record);
+	memset(record, 0, sizeof(*record));
+	record->value_type = REFTABLE_LOG_DELETION;
+	record->update_index = key;
+	record->refname = git__strdup(refname);
+	GIT_ERROR_CHECK_ALLOC(record->refname);
+	return 0;
+}
+
+/* Delete the log of `refname`; with `new_name`, that reference gets it. */
+static int refdb_reftable_apply_whole_log(refdb_reftable_logs *logs,
+					  refdb_reftable_apply_data *data,
+					  const char *refname, const char *new_name)
+{
+	struct reftable_log_record record = { 0 }, *moved;
+	struct reftable_iterator iter = { 0 };
+	int error;
+
+	if ((error = reftable_stack_init_log_iterator(data->stack->stack, &iter)) < 0 ||
+	    (error = reftable_iterator_seek_log(&iter, refname)) < 0) {
+		error = refdb_reftable_error(error, "could not read the reflog");
+		goto out;
+	}
+
+	while (1) {
+		if ((error = reftable_iterator_next_log(&iter, &record)) < 0) {
+			error = refdb_reftable_error(error, "could not read the reflog");
+			goto out;
+		}
+		if (error > 0 || strcmp(record.refname, refname))
+			break;
+		if ((error = refdb_reftable_apply_drop(logs, refname, record.update_index)) < 0)
+			goto out;
+		if (!new_name)
+			continue;
+
+		/* the copy takes the record's strings over */
+		if ((moved = git_array_alloc(*logs)) == NULL) {
+			error = -1;
+			goto out;
+		}
+		*moved = record;
+		memset(&record, 0, sizeof(record));
+		git__free(moved->refname);
+		moved->refname_cap = 0;
+		if ((moved->refname = git__strdup(new_name)) == NULL) {
+			error = -1;
+			goto out;
+		}
+	}
+	error = 0;
+
+out:
+	reftable_log_record_release(&record);
+	reftable_iterator_destroy(&iter);
+	return error;
+}
+
+static int refdb_reftable_apply_logs(refdb_reftable_logs *logs, uint64_t *max_index,
+				     refdb_reftable_apply_data *data,
+				     const git_reftable_edit *edit, uint64_t update_index)
+{
+	uint64_t next = update_index;
+	size_t i;
+	int error;
+
+	if (edit->drop_log &&
+	    (error = refdb_reftable_apply_whole_log(logs, data, edit->refname, NULL)) < 0)
+		return error;
+	if (edit->log_from &&
+	    (error = refdb_reftable_apply_whole_log(logs, data, edit->log_from, edit->refname)) < 0)
+		return error;
+
+	for (i = 0; i < edit->drop_keys_len; i++)
+		if ((error = refdb_reftable_apply_drop(logs, edit->refname, edit->drop_keys[i])) < 0)
+			return error;
+
+	for (i = 0; i < edit->lines_len; i++) {
+		uint64_t key = edit->lines[i].key ? edit->lines[i].key : next++;
+
+		if (edit->lines[i].key >= update_index) {
+			git_error_set(GIT_ERROR_REFERENCE,
+				"'%s' has no log line to replace with that key", edit->refname);
+			return GIT_EINVALID;
+		}
+		if ((error = refdb_reftable_apply_line(logs, data, edit->refname, &edit->lines[i], key)) < 0)
+			return error;
+		if (key > *max_index)
+			*max_index = key;
+	}
+	return 0;
+}
+
+static int refdb_reftable_apply_table(struct reftable_writer *writer, void *payload)
+{
+	refdb_reftable_apply_data *data = payload;
+	uint64_t update_index = reftable_stack_next_update_index(data->stack->stack);
+	uint64_t max_index = update_index;
+	refdb_reftable_logs logs = GIT_ARRAY_INIT;
+	struct reftable_ref_record *refs = NULL;
+	size_t refs_len = 0, i;
+	int error = 0;
+
+	refs = git__calloc(data->edits_len, sizeof(*refs));
+	if (!refs) {
+		error = -1;
+		goto out;
+	}
+
+	for (i = 0; i < data->edits_len; i++) {
+		const git_reftable_edit *edit = &data->edits[i];
+		bool exists;
+
+		if (!refdb_reftable_apply_is_here(data, edit->refname))
+			continue;
+		data->failed = i;
+
+		if ((error = refdb_reftable_apply_expect(data, edit, &exists)) < 0)
+			goto out;
+		if (!exists && (edit->change == GIT_REFTABLE_SET_ID ||
+				edit->change == GIT_REFTABLE_SET_SYMBOLIC) &&
+		    (error = refdb_reftable_apply_available(data, edit->refname)) < 0)
+			goto out;
+		if (edit->change != GIT_REFTABLE_KEEP &&
+		    (exists || edit->change != GIT_REFTABLE_DELETE) &&
+		    (error = refdb_reftable_apply_ref(&refs[refs_len++], data, edit, update_index)) < 0)
+			goto out;
+		if ((error = refdb_reftable_apply_logs(&logs, &max_index, data, edit, update_index)) < 0)
+			goto out;
+	}
+	data->failed = SIZE_MAX;
+
+	if ((error = reftable_writer_set_limits(writer, update_index, max_index)) < 0 ||
+	    (error = reftable_writer_add_refs(writer, refs, refs_len)) < 0 ||
+	    (error = reftable_writer_add_logs(writer, logs.ptr, logs.size)) < 0)
+		error = refdb_reftable_error(error, "failed writing the table");
+
+out:
+	data->error = error;
+	for (i = 0; i < logs.size; i++)
+		reftable_log_record_release(&logs.ptr[i]);
+	git_array_clear(logs);
+	git__free(refs);
+	return error;
+}
+
+int git_reftable_apply(size_t *failed, git_repository *repo,
+		       const git_reftable_edit *edits, size_t edits_len,
+		       const git_reftable_options *options)
+{
+	struct reftable_write_options write_opts = { 0 };
+	struct reftable_addition *additions[2] = { NULL, NULL };
+	refdb_reftable_apply_data data[2];
+	refdb_reftable *backend = NULL;
+	git_refdb *refdb;
+	size_t i, stores = 0, done = 0;
+	int error;
+
+	GIT_ASSERT_ARG(failed);
+	GIT_ASSERT_ARG(repo);
+	GIT_ASSERT_ARG(edits || !edits_len);
+
+	*failed = SIZE_MAX;
+	memset(data, 0, sizeof(data));
+
+	if ((error = git_repository_refdb__weakptr(&refdb, repo)) < 0)
+		return error;
+	if (!refdb->backend || refdb->backend->init != refdb_reftable_init) {
+		git_error_set(GIT_ERROR_REFERENCE, "the repository does not keep its references in reftables");
+		return GIT_ENOTSUPPORTED;
+	}
+	backend = GIT_CONTAINER_OF(refdb->backend, refdb_reftable, parent);
+
+	write_opts.lock_timeout_ms = 100;
+	if (options) {
+		if (options->lock_timeout_ms)
+			write_opts.lock_timeout_ms = options->lock_timeout_ms;
+		write_opts.default_permissions = options->permissions;
+		write_opts.block_size = options->block_size;
+		write_opts.restart_interval = options->restart_interval;
+		write_opts.auto_compaction_factor = options->compaction_factor;
+		write_opts.skip_index_objects = !!options->skip_index_objects;
+	}
+
+	for (i = 0; i < edits_len; i++) {
+		if ((error = refdb_reftable_apply_check(repo, &edits[i])) < 0) {
+			*failed = i;
+			return error;
+		}
+	}
+
+	/* Lock every store before anything is compared: the shared one first. */
+	for (i = 0; i < 2; i++) {
+		refdb_reftable_apply_data *d = &data[stores];
+		size_t j;
+
+		d->repo = repo;
+		d->edits = edits;
+		d->edits_len = edits_len;
+		d->worktree = (i == 1);
+		d->failed = SIZE_MAX;
+
+		if (i == 1 && !git_repository_is_worktree(repo))
+			break;
+		for (j = 0; j < edits_len && !refdb_reftable_apply_is_here(d, edits[j].refname); j++)
+			/* nothing */;
+		if (j == edits_len)
+			continue;
+
+		stores++;
+		if ((error = git_vector_init(&d->changes, 0, refdb_reftable_apply_cmp)) < 0)
+			goto out;
+		for (j = 0; j < edits_len; j++)
+			if (edits[j].change != GIT_REFTABLE_KEEP &&
+			    refdb_reftable_apply_is_here(d, edits[j].refname) &&
+			    (error = git_vector_insert(&d->changes, (void *) &edits[j])) < 0)
+				goto out;
+		git_vector_sort(&d->changes);
+		for (j = 1; j < d->changes.length; j++) {
+			const git_reftable_edit *edit = d->changes.contents[j];
+
+			if (!refdb_reftable_apply_cmp(d->changes.contents[j - 1], edit)) {
+				git_error_set(GIT_ERROR_REFERENCE,
+					"several changes of the reference '%s'", edit->refname);
+				*failed = (size_t) (edit - edits);
+				error = GIT_EINVALID;
+				goto out;
+			}
+		}
+
+		if ((error = refdb_reftable_stack_for(&d->stack, backend,
+				i ? REFDB_REFTABLE_STACK_WORKTREE : REFDB_REFTABLE_STACK_MAIN)) < 0)
+			goto out;
+		if ((error = reftable_stack_addition_new(&additions[stores - 1], d->stack->stack, &write_opts)) < 0) {
+			error = refdb_reftable_error(error, "failed locking the references");
+			goto out;
+		}
+	}
+
+	for (i = 0; i < stores; i++) {
+		if ((error = reftable_addition_add(additions[i], refdb_reftable_apply_table, &data[i])) < 0) {
+			*failed = data[i].failed;
+			error = data[i].error ? data[i].error :
+				refdb_reftable_error(error, "failed writing the table");
+			goto out;
+		}
+	}
+
+	for (i = 0; i < stores; i++) {
+		/*
+		 * A table that is in the list is written, whatever becomes of
+		 * the reload and the merging of tables after it.
+		 */
+		error = reftable_addition_commit(additions[i]);
+		if (error < 0 && !reftable_addition_is_committed(additions[i])) {
+			error = refdb_reftable_error(error, "failed writing the list of tables");
+			if (done)
+				error = GIT_REFTABLE_PARTLY;
+			goto out;
+		}
+		done++;
+	}
+	error = 0;
+
+out:
+	for (i = 0; i < 2; i++) {
+		reftable_addition_destroy(additions[i]);
+		refdb_reftable_return_stack(backend, data[i].stack);
+		git_vector_dispose(&data[i].changes);
+	}
+	return error;
+}
+
+/* A store that no open repository needs to belong to. */
+static int refdb_reftable_open_folder(struct reftable_stack **out, const char *folder, git_oid_t oid_type)
+{
+	struct reftable_stack_options options = { 0 };
+	git_str path = GIT_STR_INIT;
+	int error;
+
+	*out = NULL;
+	options.hash_id = (oid_type == GIT_OID_SHA256) ? REFTABLE_HASH_SHA256 : REFTABLE_HASH_SHA1;
+	options.suppress_deletions = 1;
+
+	if ((error = git_str_joinpath(&path, folder, "reftable")) < 0)
+		return error;
+	error = reftable_new_stack(out, path.ptr, &options);
+	git_str_dispose(&path);
+
+	return refdb_reftable_stack_check(*out, folder, error);
+}
+
+int git_reftable_read(git_oid *id, git_buf *target, const char *folder,
+		      git_oid_t oid_type, const char *refname)
+{
+	struct reftable_stack *stack = NULL;
+	struct reftable_ref_record ref = { 0 };
+	int error;
+
+	GIT_ASSERT_ARG(id);
+	GIT_ASSERT_ARG(target);
+	GIT_ASSERT_ARG(folder);
+	GIT_ASSERT_ARG(refname);
+
+	memset(id, 0, sizeof(*id));
+	id->type = (unsigned char) oid_type;
+
+	if ((error = refdb_reftable_open_folder(&stack, folder, oid_type)) < 0)
+		goto out;
+
+	if ((error = reftable_stack_read_ref(stack, refname, &ref)) < 0) {
+		error = refdb_reftable_error(error, "failed reading reference");
+	} else if (error > 0) {
+		git_error_set(GIT_ERROR_REFERENCE, "reference '%s' not found", refname);
+		error = GIT_ENOTFOUND;
+	} else if (ref.value_type == REFTABLE_REF_SYMREF) {
+		git_str name = GIT_STR_INIT;
+
+		if ((error = git_str_sets(&name, ref.value.symref)) == 0)
+			error = git_buf_fromstr(target, &name);
+		git_str_dispose(&name);
+	} else {
+		error = git_oid_from_raw(id, reftable_ref_record_val1(&ref), oid_type);
+	}
+
+out:
+	reftable_ref_record_release(&ref);
+	if (stack)
+		reftable_stack_destroy(stack);
+	return error;
+}
+
+int git_reftable_read_log(const char *folder, git_oid_t oid_type, const char *refname,
+			  git_reftable_log_cb callback, void *payload)
+{
+	struct reftable_stack *stack = NULL;
+	struct reftable_log_record record = { 0 };
+	struct reftable_iterator iter = { 0 };
+	int error;
+
+	GIT_ASSERT_ARG(folder);
+	GIT_ASSERT_ARG(refname);
+	GIT_ASSERT_ARG(callback);
+
+	if ((error = refdb_reftable_open_folder(&stack, folder, oid_type)) < 0)
+		goto out;
+	if ((error = reftable_stack_init_log_iterator(stack, &iter)) < 0 ||
+	    (error = reftable_iterator_seek_log(&iter, refname)) < 0) {
+		error = refdb_reftable_error(error, "could not read the reflog");
+		goto out;
+	}
+
+	while (1) {
+		git_reftable_log_line line = { 0 };
+
+		if ((error = reftable_iterator_next_log(&iter, &record)) < 0) {
+			error = refdb_reftable_error(error, "could not read the reflog");
+			goto out;
+		}
+		if (error > 0 || strcmp(record.refname, refname))
+			break;
+
+		line.key = record.update_index;
+		line.name = record.value.update.name;
+		line.email = record.value.update.email;
+		line.message = record.value.update.message;
+		line.time = (int64_t) record.value.update.time;
+		line.offset = refdb_reftable_zone_to_minutes(record.value.update.tz_offset);
+		if ((error = git_oid_from_raw(&line.old_id, record.value.update.old_hash, oid_type)) < 0 ||
+		    (error = git_oid_from_raw(&line.new_id, record.value.update.new_hash, oid_type)) < 0)
+			goto out;
+		if ((error = callback(&line, payload)) != 0) {
+			git_error_set_after_callback_function(error, "git_reftable_read_log");
+			goto out;
+		}
+	}
+	error = 0;
+
+out:
+	reftable_log_record_release(&record);
+	reftable_iterator_destroy(&iter);
+	if (stack)
+		reftable_stack_destroy(stack);
+	return error;
+}
+
 static void *reftable_git_malloc(size_t size)
 {
 	return git__allocator.gmalloc(size, __FILE__, __LINE__);
--- a/lib.rs
+++ b/lib.rs
@@ -1965,6 +1965,58 @@
 
     pub free: Option<unsafe extern "C" fn(*mut git_odb_writepack)>,
 }
+
+// Simple Git Desktop: reftable batches (README.md, patch 9; include/git2/sys/refdb_backend.h)
+pub const GIT_REFTABLE_EXPECT_ANY: c_int = 0;
+pub const GIT_REFTABLE_EXPECT_ABSENT: c_int = 1;
+pub const GIT_REFTABLE_EXPECT_ID: c_int = 2;
+pub const GIT_REFTABLE_EXPECT_SYMBOLIC: c_int = 3;
+pub const GIT_REFTABLE_KEEP: c_int = 0;
+pub const GIT_REFTABLE_SET_ID: c_int = 1;
+pub const GIT_REFTABLE_SET_SYMBOLIC: c_int = 2;
+pub const GIT_REFTABLE_DELETE: c_int = 3;
+pub const GIT_REFTABLE_PARTLY: c_int = 1;
+
+#[repr(C)]
+pub struct git_reftable_log_line {
+    pub key: u64,
+    pub old_id: git_oid,
+    pub new_id: git_oid,
+    pub name: *const c_char,
+    pub email: *const c_char,
+    pub message: *const c_char,
+    pub time: i64,
+    pub offset: c_int,
+}
+
+#[repr(C)]
+pub struct git_reftable_edit {
+    pub refname: *const c_char,
+    pub expect: c_int,
+    pub change: c_int,
+    pub expect_id: git_oid,
+    pub id: git_oid,
+    pub expect_target: *const c_char,
+    pub target: *const c_char,
+    pub log_from: *const c_char,
+    pub drop_log: c_int,
+    pub lines: *const git_reftable_log_line,
+    pub lines_len: size_t,
+    pub drop_keys: *const u64,
+    pub drop_keys_len: size_t,
+}
+
+#[repr(C)]
+pub struct git_reftable_options {
+    pub lock_timeout_ms: libc::c_long,
+    pub permissions: c_uint,
+    pub block_size: u32,
+    pub restart_interval: u16,
+    pub compaction_factor: u8,
+    pub skip_index_objects: u8,
+}
+
+pub type git_reftable_log_cb = Option<extern "C" fn(*const git_reftable_log_line, *mut c_void) -> c_int>;
 
 // `mode_t` in the `init` callback; on Windows libgit2 defines it itself as
 // `unsigned short`.
@@ -4794,6 +4846,28 @@
     pub fn git_refdb_set_backend(refdb: *mut git_refdb, backend: *mut git_refdb_backend) -> c_int;
     pub fn git_refdb_compress(refdb: *mut git_refdb) -> c_int;
     pub fn git_refdb_free(refdb: *mut git_refdb);
+    // Simple Git Desktop: README.md, patch 9
+    pub fn git_reftable_apply(
+        failed: *mut size_t,
+        repo: *mut git_repository,
+        edits: *const git_reftable_edit,
+        edits_len: size_t,
+        options: *const git_reftable_options,
+    ) -> c_int;
+    pub fn git_reftable_read(
+        id: *mut git_oid,
+        target: *mut git_buf,
+        folder: *const c_char,
+        oid_type: git_oid_t,
+        refname: *const c_char,
+    ) -> c_int;
+    pub fn git_reftable_read_log(
+        folder: *const c_char,
+        oid_type: git_oid_t,
+        refname: *const c_char,
+        callback: git_reftable_log_cb,
+        payload: *mut c_void,
+    ) -> c_int;
 
     // rebase
     #[deprecated(since = "0.19.0", note = "use `git_rebase_options_init`")]
```

### 10. refdb_reftable.c (the update indices of a written reflog never go backwards)

`git_reflog_write` numbered the entries from the highest index of that log, not from the store's next one, and gave the new
table the lower limit `UINT64_MAX`. When other references had been written since, the store's indices went backwards: the
next Git commits ended with a failed assertion, `git pack-refs` failed, and a later entry took the place of an older one in
HEAD's log. The new entries now start at the store's next index. Reported to libgit2 as issue 7623
(https://github.com/libgit2/libgit2/issues/7623), with this change as the suggested fix; drop this patch when a release has it.

Test: `cargo test -p sgd_core --test native_reftable_library a_written_reflog`.

```diff
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -1662,20 +1662,12 @@
 		goto out;
 	}
 
-	if (updates_nr) {
-		update_index = 0;
-		min_update_index = UINT64_MAX;
-
-		for (i = 0; i < updates_nr; i++) {
-			if (updates[i].update_index > update_index)
-				update_index = updates[i].update_index;
-		}
-
-		update_index++;
-	} else {
-		update_index = reftable_stack_next_update_index(data->stack->stack);
-		min_update_index = reftable_stack_next_update_index(data->stack->stack);
-	}
+	/*
+	 * Simple Git Desktop: the new entries are numbered from the stack's next
+	 * index, never from this log's highest one, which made the indices of the
+	 * store go backwards. See third_party/libgit2-sys/README.md, patch 10.
+	 */
+	min_update_index = update_index = reftable_stack_next_update_index(data->stack->stack);
 
 	reflog_entries = git_reflog_entrycount(data->reflog);
 	updates = git__reallocarray(updates, updates_nr + reflog_entries, sizeof(*updates));
```

### 11. deps/reftable and refdb_reftable.c (a store that cannot be read is never an empty one)

Reported to libgit2 as issue 7622 (https://github.com/libgit2/libgit2/issues/7622): the paths on Windows, not the guard.
When a release has a fix for it, drop the lines of `reftable-system.h` and keep the guard.

**Paths on Windows.** The reftable library calls the C runtime's `open` and `unlink`, which take a path in the system's code
page, while its lock and its renames go through libgit2's functions, which take UTF-8. A `tables.list` it does not find
means "an empty store" to it. So below a folder named `bücher` a repository had no HEAD and no branches, and the next write
replaced its list with one that held only the new table: a fetched tag was then the only reference left. Every function of the library that takes a path was
checked:

| Function | Where | Now |
| --- | --- | --- |
| `open` | `stack.c` (3), `blocksource.c` (1) | `p_open` |
| `unlink` | `stack.c` (8), `system.c` (1) | `p_unlink` |
| `chmod` | `stack.c` (4), only with `default_permissions`, which libgit2 does not set | `p_chmod` |
| `stat`, `opendir`, `readdir`, `closedir` | `stack.c` | were redefined already (`win32-compat.h`, `win32/dir.h`) |
| `p_open`, `p_rename`, `p_unlink` | `system.c` | right already |

`fstat`, `lseek`, `read`, `write`, `close`, `fsync` and the mapping take a descriptor. Only Windows is changed.
Paths over 260 characters do not occur: libgit2 does not open a repository folder longer than 192 characters (patch 8), and the
longest name in a store adds 59.

**The guard**, on every system, for whatever else makes a store unreadable:

- `refdb_reftable_stack_check`: no table was loaded, but `tables.list` is not empty: an error.
- A list that is not empty but names nothing is damaged (`fd_read_lines`).
- A list that is gone although its tables were loaded is an error. The library went on with an empty store: it deleted the table
  files, as no longer listed, and the next write started a new list. Closing a handle did the same; now only tables that a
  list with names in it leaves out are deleted (since patch 18: none).
- A listed table that is missing was reported as `GIT_ENOTFOUND`, which callers read as "no such reference"; it is
  `GIT_ERROR` now.

A stack that could not be read again was not freed either, and its tables stayed mapped; it is freed now.

A repository whose `tables.list` does not exist when the store is opened still counts as empty, as before; patch 13 changes that.

Test: `cargo test -p sgd_core --test native_reftable_library` (needs Git 2.45 or later).

```diff
--- a/libgit2/deps/reftable/reftable-system.h
+++ b/libgit2/deps/reftable/reftable-system.h
@@ -20,6 +20,18 @@
  */
 #ifdef GIT_WIN32
 #  define fstat(fd, st) p_fstat(fd, st)
+
+/*
+ * Simple Git Desktop: the C runtime takes a path in the ANSI code page, but
+ * libgit2's paths are UTF-8. A list or table the runtime does not find below a
+ * path with other letters counts as missing, so the whole store was taken for
+ * an empty one. These are all the functions of this library that take a path
+ * and were not redefined yet (stat(3p) and opendir(3p) are). See
+ * third_party/libgit2-sys/README.md, patch 11.
+ */
+#  define open(path, flags) p_open(path, flags)
+#  define unlink(path) p_unlink(path)
+#  define chmod(path, mode) p_chmod(path, mode)
 #endif
 
 #define fsync(fd) p_fsync(fd)
--- a/libgit2/deps/reftable/stack.c
+++ b/libgit2/deps/reftable/stack.c
@@ -103,6 +103,15 @@
 	buf[size] = 0;
 
 	err = parse_names(buf, size, namesp);
+	/*
+	 * Simple Git Desktop: a list that is not empty but names nothing is
+	 * damaged, not the list of an empty stack. See
+	 * third_party/libgit2-sys/README.md, patch 11.
+	 */
+	if (!err && size && !(*namesp)[0]) {
+		REFTABLE_FREE_AND_NULL(*namesp);
+		err = REFTABLE_FORMAT_ERROR;
+	}
 done:
 	reftable_free(buf);
 	return err;
@@ -185,7 +194,12 @@
 			int try_unlinking = 1;
 
 			reftable_buf_reset(&filename);
-			if (names && !has_name(names, name)) {
+			/*
+			 * Simple Git Desktop: a list that is gone or names
+			 * nothing does not make our tables stale. See
+			 * third_party/libgit2-sys/README.md, patch 11.
+			 */
+			if (names && names[0] && !has_name(names, name)) {
 				if (stack_filename(&filename, st, name) < 0)
 					try_unlinking = 0;
 			}
@@ -392,6 +406,19 @@
 		if (fd < 0) {
 			if (errno != ENOENT) {
 				err = REFTABLE_IO_ERROR;
+				goto out;
+			}
+
+			/*
+			 * Simple Git Desktop: a list that was there when the
+			 * tables were loaded is never removed by a writer, it
+			 * is replaced. Going on with an empty stack would
+			 * delete the tables (as no longer listed) and let the
+			 * next write start a new list. See
+			 * third_party/libgit2-sys/README.md, patch 11.
+			 */
+			if (st->tables_len) {
+				err = REFTABLE_FORMAT_ERROR;
 				goto out;
 			}
 
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -121,6 +121,40 @@
 	}
 }
 
+/*
+ * Simple Git Desktop: a store that cannot be read is an error, never an empty
+ * store and never "this reference does not exist": the caller would go on as if
+ * there were no references, and a write would replace the list of tables. See
+ * third_party/libgit2-sys/README.md, patch 11.
+ */
+static int refdb_reftable_stack_check(struct reftable_stack *stack,
+				      const char *parent_directory, int error)
+{
+	git_str path = GIT_STR_INIT;
+	struct stat st;
+
+	if (error < 0) {
+		error = refdb_reftable_error(error, "failed loading the reference tables");
+		return error == GIT_ENOTFOUND ? GIT_ERROR : error;
+	}
+
+	/* 1 is the first update index there is: no table was loaded */
+	if (reftable_stack_next_update_index(stack) > 1)
+		return 0;
+
+	if (git_str_joinpath(&path, parent_directory, "reftable/tables.list") < 0)
+		return -1;
+
+	if (p_stat(path.ptr, &st) == 0 && st.st_size > 0) {
+		git_error_set(GIT_ERROR_REFERENCE,
+			"failed loading the reference tables: '%s' is not empty, but no table was read", path.ptr);
+		error = GIT_ERROR;
+	}
+
+	git_str_dispose(&path);
+	return error;
+}
+
 static int refdb_reftable_stack_for(refdb_reftable_stack **out,
 				    refdb_reftable *backend, refdb_reftable_stack_t which)
 {
@@ -171,21 +205,27 @@
 
 	stack = git_atomic_swap(*stack_ptr, NULL);
 	if (stack) {
-		if ((error = reftable_stack_reload(stack->stack)) < 0) {
-			error = refdb_reftable_error(error, "failed reloading stack");
-			goto out;
-		}
+		error = reftable_stack_reload(stack->stack);
 	} else {
 		stack = git__calloc(1, sizeof(*stack));
 		GIT_ERROR_CHECK_ALLOC(stack);
 		stack->which = which;
 
-		if ((error = git_str_joinpath(&path, parent_directory, "reftable")) < 0 ||
-		    (error = reftable_new_stack(&stack->stack, path.ptr, &options)) < 0) {
+		if ((error = git_str_joinpath(&path, parent_directory, "reftable")) < 0) {
 			refdb_reftable_stack_free(stack);
-			error = refdb_reftable_error(error, "failed loading stack");
-			goto out;
-		}
+			goto out;
+		}
+		error = reftable_new_stack(&stack->stack, path.ptr, &options);
+	}
+
+	/*
+	 * Simple Git Desktop: a stack that could not be reloaded is freed too
+	 * (it leaked, with its tables mapped). See
+	 * third_party/libgit2-sys/README.md, patch 11.
+	 */
+	if ((error = refdb_reftable_stack_check(stack->stack, parent_directory, error)) < 0) {
+		refdb_reftable_stack_free(stack);
+		goto out;
 	}
 
 	*out = stack;
```

### 12. refdb_reftable.c (time zones, patterns, an iterator's errors)

- **Time zones.** A log record holds the zone as Git writes it, `+0530` as the number 530; libgit2 stored and read minutes, so
  Git showed `+0330` for it, and libgit2 took Git's `+0200` for 3 hours 20 minutes. Both directions are converted: with
  only one of them, a log that libgit2 reads and writes again would change its zones.
- **Patterns.** The search for `refs/heads/*` started at that text instead of at `refs/heads/`, so names that sort before the
  wildcard (`#42`, `(draft)`) were left out. libgit2's pull request 7555 has the same correction (not merged on 2026-12-22);
  this one also adds the `refs/` to the start of a pattern without a slash (`tags*` found nothing).
- **Errors.** `refdb_reftable_iterator_new` returned 0 after every error and set no iterator, which its caller then used:
  a list of references in a damaged store ended the process. Two of its checks also had the comparison inside the
  assignment.

Test: `cargo test -p sgd_core --test native_reftable_library`. When libgit2 takes pull request 7555, keep the rest.

```diff
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -454,6 +454,21 @@
 	return error;
 }
 
+/*
+ * Simple Git Desktop: the records hold a time zone as Git writes it, "+0530" as
+ * the number 530; a signature holds minutes. See
+ * third_party/libgit2-sys/README.md, patch 12.
+ */
+static int16_t refdb_reftable_zone_from_minutes(int minutes)
+{
+	return (int16_t) (minutes / 60 * 100 + minutes % 60);
+}
+
+static int refdb_reftable_zone_to_minutes(int16_t zone)
+{
+	return zone / 100 * 60 + zone % 100;
+}
+
 static int refdb_reftable_log_fill(struct reftable_log_record *out,
 				   const git_signature *who,
 				   const git_oid *old_id,
@@ -470,7 +485,7 @@
 		out->value.update.name = who->name ? git__strdup(who->name) : NULL;
 		out->value.update.email = who->email ? git__strdup(who->email) : NULL;
 		out->value.update.time = who->when.time;
-		out->value.update.tz_offset = who->when.offset;
+		out->value.update.tz_offset = refdb_reftable_zone_from_minutes(who->when.offset);
 	}
 	if (old_id)
 		memcpy(out->value.update.old_hash, old_id->id, GIT_OID_MAX_SIZE);
@@ -761,6 +776,11 @@
 	char *needle = NULL;
 	int error;
 
+	/*
+	 * Simple Git Desktop: the search starts at the pattern's literal start,
+	 * and an error is returned instead of 0 without an iterator. See
+	 * third_party/libgit2-sys/README.md, patch 12.
+	 */
 	it = git__calloc(1, sizeof(*it));
 	GIT_ERROR_CHECK_ALLOC(it);
 	it->backend = backend;
@@ -768,16 +788,22 @@
 	it->parent.next_name = refdb_reftable_iterator_next_name;
 	it->parent.free = refdb_reftable_iterator_free;
 
-	if ((error = refdb_reftable_stack_for(&it->main.stack, backend, REFDB_REFTABLE_STACK_MAIN)) < 0 ||
-	    (error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->main.stack->stack),
-							     &it->main.iter) < 0))
-		goto out;
+	if ((error = refdb_reftable_stack_for(&it->main.stack, backend, REFDB_REFTABLE_STACK_MAIN)) < 0)
+		goto out;
+	if ((error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->main.stack->stack),
+							     &it->main.iter)) < 0) {
+		error = refdb_reftable_error(error, "failed starting to list references");
+		goto out;
+	}
 
 	if (git_repository_is_worktree(backend->repo)) {
-		if ((error = refdb_reftable_stack_for(&it->worktree.stack, backend, REFDB_REFTABLE_STACK_WORKTREE)) < 0 ||
-		    (error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->worktree.stack->stack),
-								     &it->worktree.iter) < 0))
-			goto out;
+		if ((error = refdb_reftable_stack_for(&it->worktree.stack, backend, REFDB_REFTABLE_STACK_WORKTREE)) < 0)
+			goto out;
+		if ((error = reftable_merged_table_init_ref_iterator(reftable_stack_merged_table(it->worktree.stack->stack),
+								     &it->worktree.iter)) < 0) {
+			error = refdb_reftable_error(error, "failed starting to list references");
+			goto out;
+		}
 	}
 
 	if (glob) {
@@ -804,12 +830,14 @@
 			it->glob = git__strdup(glob);
 		} else {
 			git_str pattern = GIT_STR_INIT;
-			if ((git_str_printf(&pattern, "refs/%s", glob)) < 0)
+			if ((error = git_str_printf(&pattern, "refs/%s", glob)) < 0)
 				goto out;
 			it->glob = git_str_detach(&pattern);
 		}
 
-		needle = git__strndup(glob, glob - pos);
+		GIT_ERROR_CHECK_ALLOC(it->glob);
+		/* what comes before the first wildcard, with the "refs/" that may have been added */
+		needle = git__strndup(it->glob, strlen(it->glob) - strlen(pos));
 	} else {
 		it->glob = git__strdup("refs/*");
 		needle = git__strdup("refs/");
@@ -834,7 +862,7 @@
 	if (error < 0 && it)
 		refdb_reftable_iterator_free(&it->parent);
 	git__free(needle);
-	return 0;
+	return error;
 }
 
 typedef struct {
@@ -1549,7 +1577,7 @@
 					       record.value.update.name,
 					       record.value.update.email,
 					       record.value.update.time,
-					       record.value.update.tz_offset)) < 0)
+					       refdb_reftable_zone_to_minutes(record.value.update.tz_offset))) < 0)
 			continue;
 
 		entry = git__calloc(1, sizeof(*entry));
```

### 13. refdb_reftable.c and deps/reftable/stack.c (tables without their list, a list changed in place, HEAD's handle)

- **Tables without their list.** When `tables.list` is gone or has no bytes, but the folder has tables, the store was still taken
  for a new one (patch 11 refuses only a list with something in it, or a list that disappears while a handle has its tables).
  The next write then made a list without them. `refdb_reftable_stack_check` now refuses it. A folder with neither is a new
  store, as before: libgit2 makes repositories that way.
- **A list changed in place.** Where files have inode numbers (Linux, macOS), a handle takes `tables.list` for unchanged as
  long as it is the same file: writers always replace it. This engine keeps handles longer than a Git process lives. A list that
  something else damaged or restored in place was not noticed, and the next write replaced it with the one the handle
  remembered. Now size and times count too; when they differ, the names are compared, as on Windows.
- **HEAD's handle.** In a main worktree the handle for HEAD is taken from the shared store's place, but was put back in the
  worktree's, where nothing looks for it. Each look at HEAD opened the store again, and the first handle stayed open until
  the repository was closed. Then it deleted the tables that the list did not name any more.

Test: `cargo test -p sgd_core --test native_reftable_library` (`tables_whose_list`, `a_list_that_is_lost`, `a_second_look`).

```diff
--- a/libgit2/deps/reftable/stack.c
+++ b/libgit2/deps/reftable/stack.c
@@ -623,9 +623,18 @@
 		 * that it didn't change. This is because we always use
 		 * rename(3P) to update the file and never write to it
 		 * directly.
+		 *
+		 * Simple Git Desktop: a handle is kept for a while here, and a
+		 * list that was damaged or restored in place must not be
+		 * replaced by the one it remembers. So the size and the times
+		 * count too; when they differ, the names are compared. See
+		 * third_party/libgit2-sys/README.md, patch 13.
 		 */
 		if (st->list_st.st_dev == list_st.st_dev &&
-		    st->list_st.st_ino == list_st.st_ino)
+		    st->list_st.st_ino == list_st.st_ino &&
+		    st->list_st.st_size == list_st.st_size &&
+		    st->list_st.st_mtime == list_st.st_mtime &&
+		    st->list_st.st_ctime == list_st.st_ctime)
 			return 0;
 	}
 
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -7,6 +7,7 @@
 
 #include "refdb_reftable.h"
 
+#include "fs_path.h"
 #include "refdb.h"
 #include "reflog.h"
 #include "signature.h"
@@ -121,6 +122,13 @@
 	}
 }
 
+/* Simple Git Desktop: whether a file is a table, for refdb_reftable_stack_check. */
+static int refdb_reftable_is_table(void *payload, git_str *path)
+{
+	GIT_UNUSED(payload);
+	return git__suffixcmp(path->ptr, ".ref") == 0;
+}
+
 /*
  * Simple Git Desktop: a store that cannot be read is an error, never an empty
  * store and never "this reference does not exist": the caller would go on as if
@@ -142,15 +150,27 @@
 	if (reftable_stack_next_update_index(stack) > 1)
 		return 0;
 
-	if (git_str_joinpath(&path, parent_directory, "reftable/tables.list") < 0)
-		return -1;
+	if ((error = git_str_joinpath(&path, parent_directory, "reftable/tables.list")) < 0)
+		goto out;
 
 	if (p_stat(path.ptr, &st) == 0 && st.st_size > 0) {
 		git_error_set(GIT_ERROR_REFERENCE,
 			"failed loading the reference tables: '%s' is not empty, but no table was read", path.ptr);
 		error = GIT_ERROR;
-	}
-
+		goto out;
+	}
+
+	/* a list that is gone or empty next to tables was lost */
+	if ((error = git_str_joinpath(&path, parent_directory, "reftable")) < 0)
+		goto out;
+	if (git_fs_path_isdir(path.ptr) &&
+	    (error = git_fs_path_direach(&path, 0, refdb_reftable_is_table, NULL)) > 0) {
+		git_error_set(GIT_ERROR_REFERENCE,
+			"failed loading the reference tables: '%s' has tables, but no list of them", path.ptr);
+		error = GIT_ERROR;
+	}
+
+out:
 	git_str_dispose(&path);
 	return error;
 }
@@ -195,6 +215,13 @@
 
 		/* fallthru */
 	case REFDB_REFTABLE_STACK_MAIN:
+		/*
+		 * Simple Git Desktop: the handle goes back to where it was
+		 * taken from. Kept as the worktree's, it was never found
+		 * again: each look at HEAD opened the store anew. See
+		 * third_party/libgit2-sys/README.md, patch 13.
+		 */
+		which = REFDB_REFTABLE_STACK_MAIN;
 		stack_ptr = &backend->stack;
 		parent_directory = backend->repo->commondir;
 		break;
```

### 14. transports/httpclient.c, httpclient.h, http.c and winhttp.c (challenges, proxies, closed connections)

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
- **A sign-in this build does not have** (`scheme_is_supported`). The NTLM and Negotiate of upstream's list are stubs outside
  Windows. A server that offered NTLM beside Basic could not be used at all: NTLM was chosen, and refused by libgit2 itself.
  They are left out of the choice now, and when nothing else is offered the message says what was asked for
  (`unsupported_auth`; the app refuses it by name).
- **A connection that the other side closed without a word** (`connection_failed`, `git_http_client_was_closed`). A server or a
  proxy may close a connection it kept open at any time, and that shows only when the next request fails. As in curl, the
  request goes out again on a new connection, when the failed one had been used before and no byte of the answer had come. Only
  for requests that ask: the GETs, and the POST to `git-upload-pack`, whose body `http.c` keeps for it. A failure on a new
  connection, after a part of an answer, or by a timeout is reported as before, and so is one of a CONNECT (curl does not
  repeat it either).
- **What is pushed goes on a new connection** (`new_connection`), and is never sent twice. curl sends a push again when the
  connection was closed, although it cannot know whether the server took it. The price was one more connection for each push;
  patch 51 lets it go out on the connection the list of references has just come on, and it is still sent once only.
- **Another server or another scheme** (a redirect) never reuses a tunnel, and a request without a proxy never the proxy of
  the one before (`setup_hosts`, `http_client_connect`). The sign-in at the proxy is kept while the proxy is the same: its
  address's sign-in is offered once only, so a second 407 would end the operation.
- **An https proxy's certificate** is checked for the proxy's host, by the system only (git2 has no callback for it). When it
  is refused the message says it is the proxy's (`proxy_connect_stream`), so nobody is asked to trust the server's for it.
- **WinHTTP: a proxy that could not be set** (`winhttp_stream_connect`). `error` held the length of the converted address, not
  a failure, when `WinHttpSetOption(WINHTTP_OPTION_PROXY)` failed. The callers look for a negative value only, so the
  request was sent to the server without the proxy, and with WinHTTP's own redirects and sign-in still on. The same for a request
  header (an `http.extraHeader`) and the options after the proxy. All of them return -1 now.
- **WinHTTP: no proxy means none** (`winhttp_connect`). The session was opened with WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, the proxy of
  the machine (`netsh winhttp set proxy`). Git does not read that one, and with no proxy chosen the requests, and the sign-in of
  an http address, could go to it. The session has none now; a chosen proxy is set on each request, as before. Test:
  `native_machine_proxy` (Windows only).
- **WinHTTP: headers of one name** (`winhttp_stream_connect`, `is_first_of_its_name`). Each custom header (`http.extraHeader`)
  replaced the one of its name before it, so a server got the last one only. Git sends all of them. Now only the first one
  replaces what is there, and the others are added. The last diff below. Test: `native_http_settings`
  (`a_server_receives_the_extra_headers_git_sends`); not run on Windows before it was committed.

  The first two for WinHTTP were **not compiled and not run** here: reasoned from the source and from the documentation of `WinHttpSetOption`,
  `WinHttpAddRequestHeaders` and `MultiByteToWideChar`. The Windows CI has to check: it compiles without a warning; the proxy
  tests of `native_transport.rs` and `native_proxy.rs` pass; a proxy WinHTTP refuses (host `a b`, given to libgit2 directly, as
  the engine refuses it first) ends in "failed to set proxy" with no connection to the server; an `http.extraHeader` with a
  line break (the engine refuses that one first, too) ends in "failed to add a header" with no request sent.

Tests: `cargo test -p sgd_core --test native_challenges --test native_proxy`, and with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` `--test native_http_proxy --test native_transport`.

```diff
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -123,6 +123,14 @@ struct git_http_client {
 	         keepalive : 1,
 	         request_chunked : 1;
 
+	/*
+	 * Simple Git Desktop: the request went on a connection that had one
+	 * before it; a part of its answer came; the connection failed before that.
+	 */
+	unsigned reused : 1,
+	         answered : 1,
+	         was_closed : 1;
+
 	/* Temporary buffers to avoid extra mallocs */
 	git_str request_msg;
 	git_str read_buf;
@@ -295,6 +303,16 @@ GIT_INLINE(bool) challenge_matches_scheme(
 	return false;
 }
 
+/*
+ * Simple Git Desktop: NTLM and Negotiate are in the list of schemes whether or
+ * not this libgit2 is built with them. One that it does not have asks for no
+ * credentials, and never stands in the way of another.
+ */
+GIT_INLINE(bool) scheme_is_supported(git_http_auth_scheme *scheme)
+{
+	return scheme->init_context != git_http_auth_dummy;
+}
+
 static git_http_auth_scheme *scheme_for_challenge(const char *challenge)
 {
 	size_t i;
@@ -322,7 +340,9 @@ GIT_INLINE(void) collect_authinfo(
 	git_vector_foreach(challenges, i, challenge) {
 		if ((scheme = scheme_for_challenge(challenge)) != NULL) {
 			*schemetypes |= scheme->type;
-			*credtypes |= scheme->credtypes;
+
+			if (scheme_is_supported(scheme))
+				*credtypes |= scheme->credtypes;
 		}
 	}
 }
@@ -431,19 +451,36 @@ GIT_INLINE(int) stream_write(
 	return git_stream__write_full(server->stream, data, len, 0);
 }
 
+/*
+ * Simple Git Desktop: writing or reading failed. When that is a connection that
+ * was used before, and nothing of the answer had come, the other side most
+ * likely closed it while it was idle (see `git_http_client_was_closed`).
+ */
+static void connection_failed(git_http_client *client, int error)
+{
+	if (client->reused && !client->answered && error != GIT_TIMEOUT)
+		client->was_closed = 1;
+}
+
 GIT_INLINE(int) client_write_request(git_http_client *client)
 {
 	git_stream *stream = client->current_server == PROXY ?
 		             client->proxy.stream : client->server.stream;
+	int error;
+
+	client->answered = 0;
 
 	git_trace(GIT_TRACE_TRACE,
 	          "Sending request:\n%.*s",
 	          (int)client->request_msg.size, client->request_msg.ptr);
 
-	return git_stream__write_full(stream,
+	if ((error = git_stream__write_full(stream,
 				      client->request_msg.ptr,
 	                              client->request_msg.size,
-				      0);
+				      0)) < 0)
+		connection_failed(client, error);
+
+	return error;
 }
 
 static const char *name_for_method(git_http_method method)
@@ -477,7 +514,8 @@ static bool best_scheme_and_challenge(
 		git_vector_foreach(challenges, j, challenge) {
 			git_http_auth_scheme *scheme = &auth_schemes[i];
 
-			if (challenge_matches_scheme(challenge, scheme) &&
+			if (scheme_is_supported(scheme) &&
+			    challenge_matches_scheme(challenge, scheme) &&
 			    (scheme->credtypes & credentials->credtype)) {
 				*scheme_out = scheme;
 				*challenge_out = challenge;
@@ -570,6 +608,14 @@ static int apply_credentials(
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
@@ -709,6 +755,18 @@ static bool use_connect_proxy(git_http_client *client)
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
@@ -727,10 +785,13 @@ static int generate_request(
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
 
@@ -926,7 +987,7 @@ static int setup_hosts(
 	git_http_client *client,
 	git_http_request *request)
 {
-	int ret, diff = 0;
+	int ret, diff = 0, proxy_diff = 0;
 
 	GIT_ASSERT_ARG(client);
 	GIT_ASSERT_ARG(request);
@@ -938,19 +999,34 @@ static int setup_hosts(
 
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
 
@@ -978,6 +1054,29 @@ GIT_INLINE(void) save_early_response(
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
@@ -989,10 +1088,7 @@ static int proxy_connect(
 		git_trace(GIT_TRACE_DEBUG, "Connecting to proxy %s port %s",
 			  client->proxy.url.host, client->proxy.url.port);
 
-		if ((error = server_create_stream(&client->proxy)) < 0 ||
-		    (error = server_connect_stream(&client->proxy,
-			client->opts.proxy_certificate_check_cb,
-			client->opts.proxy_certificate_check_payload)) < 0)
+		if ((error = proxy_connect_stream(client)) < 0)
 			goto done;
 
 		client->proxy_connected = 1;
@@ -1041,6 +1137,19 @@ static int server_connect(git_http_client *client)
 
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
@@ -1079,9 +1188,17 @@ static int http_client_connect(
 
 	/* We're connected to our destination server; no need to reconnect */
 	if (client->connected && client->keepalive &&
-	    (client->state == NONE || client->state == DONE))
+	    (client->state == NONE || client->state == DONE) &&
+	    !request->new_connection) {
+		client->reused = 1;
 		return 0;
+	}
 
+	/* Simple Git Desktop: the tunnel ends at the old connection */
+	if (client->connected)
+		client->proxy_connected = 0;
+
+	client->reused = 0;
 	client->connected = 0;
 	client->request_count = 0;
 
@@ -1104,6 +1221,12 @@ static int http_client_connect(
 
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
@@ -1152,6 +1275,11 @@ GIT_INLINE(int) client_read(git_http_client *client)
 
 	read_len = git_stream_read(stream, buf, max_len);
 
+	if (read_len > 0)
+		client->answered = 1;
+	else
+		connection_failed(client, (int)read_len);
+
 	if (read_len >= 0) {
 		client->read_buf.size += read_len;
 
@@ -1298,6 +1426,8 @@ int git_http_client_send_request(
 	if (client->state == READING_BODY)
 		complete_response_body(client);
 
+	client->was_closed = 0;
+
 	/* If we're waiting for proxy auth, don't sending more requests. */
 	if (client->state == HAS_EARLY_RESPONSE)
 		return 0;
@@ -1348,6 +1478,25 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: true, once, when the last request failed because the
+ * connection it went on, kept from an earlier request, was closed before
+ * anything of the answer came. The next request goes on a new connection.
+ */
+bool git_http_client_was_closed(git_http_client *client)
+{
+	if (!client->was_closed)
+		return false;
+
+	client->was_closed = 0;
+	client->connected = 0;
+	client->proxy_connected = 0;
+	client->keepalive = 0;
+	client->state = NONE;
+	git_str_clear(&client->read_buf);
+	return true;
+}
+
 bool git_http_client_has_response(git_http_client *client)
 {
 	return (client->state == HAS_EARLY_RESPONSE ||
@@ -1395,6 +1544,9 @@ int git_http_client_send_body(
 	}
 
 done:
+	if (error < 0)
+		connection_failed(client, error);
+
 	git_str_dispose(&hdr);
 	return error;
 }
@@ -1451,6 +1603,10 @@ int git_http_client_read_response(
 		git_vector_dispose_deep(&client->proxy.auth_challenges);
 	} else if(client->current_server == SERVER) {
 		git_vector_dispose_deep(&client->server.auth_challenges);
+
+		/* Simple Git Desktop: one answer, from the proxy or through it */
+		if (use_forward_proxy(client))
+			git_vector_dispose_deep(&client->proxy.auth_challenges);
 	}
 
 	client->state = READING_RESPONSE;
--- a/libgit2/src/libgit2/transports/httpclient.h
+++ b/libgit2/src/libgit2/transports/httpclient.h
@@ -46,7 +46,8 @@ typedef struct {
 	/* To POST a payload, either set content_length OR set chunked. */
 	size_t content_length;             /**< Length of the POST body */
 	unsigned chunked : 1,              /**< Post with chunking */
-	         expect_continue : 1;      /**< Use expect/continue negotiation */
+	         expect_continue : 1,      /**< Use expect/continue negotiation */
+	         new_connection : 1;       /**< Simple Git Desktop: not on a used one */
 } git_http_request;
 
 typedef struct {
@@ -122,6 +123,17 @@ extern int git_http_client_send_request(
  */
 extern bool git_http_client_has_response(git_http_client *client);
 
+/*
+ * Simple Git Desktop: whether the last request failed only because the
+ * connection it went on, kept from an earlier request, was closed by the other
+ * side: nothing of the answer came. When true, the client is ready to send the
+ * request again, on a new connection; that attempt never answers true here.
+ *
+ * @param client the client to examine
+ * @return true if the request can be sent again, false otherwise
+ */
+extern bool git_http_client_was_closed(git_http_client *client);
+
 /**
  * Sends the given buffer to the remote as part of the request body.  The
  * request must have specified either a content_length or the chunked flag.
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -45,6 +45,7 @@ typedef struct {
 	const http_service *service;
 	http_state state;
 	unsigned replay_count;
+	git_str body; /* Simple Git Desktop: of a POST that can be sent again */
 } http_stream;
 
 typedef struct {
@@ -176,6 +177,20 @@ static int handle_auth(
 	return error;
 }
 
+/*
+ * Simple Git Desktop: none of the challenges is one that this libgit2 can
+ * answer. The caller tells these messages apart.
+ */
+static int unsupported_auth(const char *server_type, unsigned int schemetypes)
+{
+	if (schemetypes & (GIT_HTTP_AUTH_NTLM | GIT_HTTP_AUTH_NEGOTIATE))
+		git_error_set(GIT_ERROR_HTTP, "%s requires a Windows or Kerberos sign-in that we do not support", server_type);
+	else
+		git_error_set(GIT_ERROR_HTTP, "%s requires authentication that we do not support", server_type);
+
+	return GIT_EAUTH;
+}
+
 GIT_INLINE(int) handle_remote_auth(
 	http_stream *stream,
 	git_http_response *response)
@@ -183,10 +198,8 @@ GIT_INLINE(int) handle_remote_auth(
 	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
 	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;
 
-	if (response->server_auth_credtypes == 0) {
-		git_error_set(GIT_ERROR_HTTP, "server requires authentication that we do not support");
-		return GIT_EAUTH;
-	}
+	if (response->server_auth_credtypes == 0)
+		return unsupported_auth("server", response->server_auth_schemetypes);
 
 	/* Otherwise, prompt for credentials. */
 	return handle_auth(
@@ -205,16 +218,14 @@ GIT_INLINE(int) handle_proxy_auth(
 	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
 	git_remote_connect_options *connect_opts = &transport->owner->connect_opts;
 
-	if (response->proxy_auth_credtypes == 0) {
-		git_error_set(GIT_ERROR_HTTP, "proxy requires authentication that we do not support");
-		return GIT_EAUTH;
-	}
+	if (response->proxy_auth_credtypes == 0)
+		return unsupported_auth("proxy", response->proxy_auth_schemetypes);
 
 	/* Otherwise, prompt for credentials. */
 	return handle_auth(
 		&transport->proxy,
 		SERVER_TYPE_PROXY,
-		response->server_auth_schemetypes,
+		response->proxy_auth_schemetypes, /* Simple Git Desktop: upstream passed the server's */
 		response->proxy_auth_credtypes,
 		connect_opts->proxy_opts.credentials,
 		connect_opts->proxy_opts.payload);
@@ -274,8 +285,11 @@ static int handle_response(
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
@@ -352,6 +366,14 @@ done:
 	return error;
 }
 
+static bool needs_probe(http_stream *stream)
+{
+	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
+
+	return (transport->server.auth_schemetypes == GIT_HTTP_AUTH_NTLM ||
+	        transport->server.auth_schemetypes == GIT_HTTP_AUTH_NEGOTIATE);
+}
+
 static int generate_request(
 	git_net_url *url,
 	git_http_request *request,
@@ -380,6 +402,14 @@ static int generate_request(
 		request->content_type = stream->service->request_type;
 		request->accept = stream->service->response_type;
 		request->expect_continue = git_http__expect_continue;
+
+		/*
+		 * Simple Git Desktop: what is pushed is sent once only. A
+		 * connection that was idle may be closed already, which shows
+		 * only after the request is on its way, so it gets a new one
+		 * (unless the sign-in belongs to the connection).
+		 */
+		request->new_connection = stream->service->chunked && !needs_probe(stream);
 	}
 
 	return 0;
@@ -428,8 +458,15 @@ static int http_stream_read(
 			transport->http_client, &request)) < 0 ||
 		    (error = git_http_client_read_response(
 			    &response, transport->http_client)) < 0 ||
-		    (error = handle_response(&complete, stream, &response, true)) < 0)
+		    (error = handle_response(&complete, stream, &response, true)) < 0) {
+			/* Simple Git Desktop: once more, on a new connection */
+			if (git_http_client_was_closed(transport->http_client)) {
+				git_error_clear();
+				continue;
+			}
+
 			goto done;
+		}
 
 		if (complete)
 			break;
@@ -460,14 +497,6 @@ done:
 	return error;
 }
 
-static bool needs_probe(http_stream *stream)
-{
-	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
-
-	return (transport->server.auth_schemetypes == GIT_HTTP_AUTH_NTLM ||
-	        transport->server.auth_schemetypes == GIT_HTTP_AUTH_NEGOTIATE);
-}
-
 static int send_probe(http_stream *stream)
 {
 	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
@@ -530,6 +559,11 @@ static int http_stream_write(
 	git_http_response response = {0};
 	int error;
 
+	if (!stream->service->chunked && buffer != stream->body.ptr &&
+	    (error = git_str_set(&stream->body, buffer, len)) < 0)
+		return error;
+
+again:
 	while (stream->state == HTTP_STATE_NONE &&
 	       stream->replay_count < GIT_HTTP_REPLAY_MAX) {
 
@@ -552,8 +586,15 @@ static int http_stream_write(
 		/* Send the regular POST request. */
 		if ((error = generate_request(&url, &request, stream, len)) < 0 ||
 		    (error = git_http_client_send_request(
-			transport->http_client, &request)) < 0)
+			transport->http_client, &request)) < 0) {
+			/* Simple Git Desktop: once more, on a new connection */
+			if (git_http_client_was_closed(transport->http_client)) {
+				git_error_clear();
+				continue;
+			}
+
 			goto done;
+		}
 
 		if (request.expect_continue &&
 		    git_http_client_has_response(transport->http_client)) {
@@ -585,6 +626,13 @@ static int http_stream_write(
 
 	error = git_http_client_send_body(transport->http_client, buffer, len);
 
+	if (error < 0 && !stream->service->chunked &&
+	    git_http_client_was_closed(transport->http_client)) {
+		git_error_clear();
+		stream->state = HTTP_STATE_NONE;
+		goto again;
+	}
+
 done:
 	git_http_response_dispose(&response);
 	git_net_url_dispose(&url);
@@ -611,7 +659,24 @@ static int http_stream_read_response(
 	*out_len = 0;
 
 	if (stream->state == HTTP_STATE_SENDING_REQUEST) {
-		if ((error = git_http_client_read_response(&response, client)) < 0 ||
+		error = git_http_client_read_response(&response, client);
+
+		/*
+		 * Simple Git Desktop: once more, on a new connection. The
+		 * request asks for objects: sending it again changes nothing.
+		 */
+		if (error < 0 && !stream->service->chunked &&
+		    git_http_client_was_closed(client)) {
+			git_error_clear();
+			stream->state = HTTP_STATE_NONE;
+
+			if ((error = http_stream_write(s, stream->body.ptr, stream->body.size)) < 0)
+				goto done;
+
+			error = git_http_client_read_response(&response, client);
+		}
+
+		if (error < 0 ||
 		    (error = handle_response(&complete, stream, &response, false)) < 0)
 		    goto done;
 
@@ -634,6 +699,7 @@ done:
 static void http_stream_free(git_smart_subtransport_stream *stream)
 {
 	http_stream *s = GIT_CONTAINER_OF(stream, http_stream, parent);
+	git_str_dispose(&s->body);
 	git__free(s);
 }
 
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
 
@@ -1040,10 +1051,15 @@ static int winhttp_connect(
 		goto on_error;
 	}
 
-	/* Establish session */
+	/*
+	 * Establish session. Simple Git Desktop: without a proxy unless the caller
+	 * names one, which every request then sets (`winhttp_stream_connect`). With
+	 * upstream's WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, "no proxy" meant the one of
+	 * the machine (`netsh winhttp set proxy`), which Git does not read.
+	 */
 	t->session = WinHttpOpen(
 		wide_ua,
-		WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
+		WINHTTP_ACCESS_TYPE_NO_PROXY,
 		WINHTTP_NO_PROXY_NAME,
 		WINHTTP_NO_PROXY_BYPASS,
 		0);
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

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -426,6 +426,22 @@ static int apply_credentials(
 	return error;
 }
 
+/* Simple Git Desktop: whether no custom header before this one has its name */
+static bool is_first_of_its_name(const git_strarray *headers, size_t which)
+{
+	const char *header = headers->strings[which];
+	size_t i, len = strcspn(header, ":");
+
+	for (i = 0; i < which; i++) {
+		if (headers->strings[i] &&
+		    strcspn(headers->strings[i], ":") == len &&
+		    !git__strncasecmp(headers->strings[i], header, len))
+			return false;
+	}
+
+	return true;
+}
+
 static int winhttp_stream_connect(winhttp_stream *s)
 {
 	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
@@ -648,8 +664,15 @@ static int winhttp_stream_connect(winhttp_stream *s)
 			if ((error = git_utf8_to_16_alloc(&custom_header_wide, git_str_cstr(&buf))) < 0)
 				goto on_error;
 
+			/*
+			 * Simple Git Desktop: the first one of its name replaces what
+			 * is there, the others are added. Upstream replaced the ones
+			 * before it, and only the last one of a name was sent.
+			 */
 			if (!WinHttpAddRequestHeaders(s->request, custom_header_wide, (ULONG)-1L,
-				WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)) {
+				WINHTTP_ADDREQ_FLAG_ADD |
+				(is_first_of_its_name(&t->owner->connect_opts.custom_headers, i) ?
+					WINHTTP_ADDREQ_FLAG_REPLACE : 0))) {
 				git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
 				git__free(custom_header_wide);
 				/* Simple Git Desktop: it holds the header's length (see the proxy above) */
```

### 15. index.c (an index extension that libgit2 does not know is not written back)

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
+		 * See third_party/libgit2-sys/README.md, patch 15.
+		 */
 	} else {
 		/* we cannot handle non-ignorable extensions */
 		git_error_set(GIT_ERROR_INDEX, "unsupported mandatory extension: '%.4s'", dest.signature);
```

### 16. merge_file.c, include/git2/merge.h and lib.rs (Git's diff for a merge, and an empty file's label)

Git's merge has compared contents with the histogram diff since `ort`; libgit2 knows Myers' and the patience diff only.
Near repeated lines (closing braces, blank lines) the result differs: a conflict laid out in another way, a conflict
where Git merges, a merge where Git reports a conflict, and a clean merge with another text. The code of the histogram
diff is in libgit2's xdiff already. A new flag, `GIT_MERGE_FILE_DIFF_HISTOGRAM`, passes it on; `git_merge_trees` and its
text driver hand the flags of a merge down as they are, the merge of several merge bases included. Nothing changes
without the flag. The app sets it, or what `diff.algorithm` says, as Git's merge, cherry-pick and stash apply do
(`Algorithm` in `crates/sgd_core/src/native_write/merge_compute.rs`).

Also, a side or a base that is an empty file kept no label at its conflict marker (`<<<<<<<` alone); Git writes it.

git2 gets `histogram()` on `MergeOptions` and `MergeFileOptions` (`third_party/git2/PATCHED.md`).

Tests: `cargo test -p sgd_core --test native_merge_algorithm`.

```diff
--- a/lib.rs
+++ b/lib.rs
@@ -1754,6 +1754,7 @@ git_enum! {
         GIT_MERGE_FILE_DIFF_MINIMAL = 1 << 7,
         GIT_MERGE_FILE_STYLE_ZDIFF3 = 1 << 8,
         GIT_MERGE_FILE_ACCEPT_CONFLICTS = 1 << 9,
+        GIT_MERGE_FILE_DIFF_HISTOGRAM = 1 << 10,
     }
 }
 
--- a/libgit2/include/git2/merge.h
+++ b/libgit2/include/git2/merge.h
@@ -183,7 +183,13 @@ typedef enum {
 	 * changed; keep the conflict markers in the file and accept
 	 * that as the merge result.
 	 */
-	GIT_MERGE_FILE_ACCEPT_CONFLICTS = (1 << 9)
+	GIT_MERGE_FILE_ACCEPT_CONFLICTS = (1 << 9),
+
+	/**
+	 * Use the "histogram diff" algorithm, as Git's merge does.
+	 * Simple Git Desktop: third_party/libgit2-sys/README.md, patch 16.
+	 */
+	GIT_MERGE_FILE_DIFF_HISTOGRAM = (1 << 10)
 } git_merge_file_flag_t;
 
 /** Default size for conflict markers */
--- a/libgit2/src/libgit2/merge_file.c
+++ b/libgit2/src/libgit2/merge_file.c
@@ -92,23 +92,30 @@ static int merge_file__xdiff(
 		goto done;
 	}
 
-	if (ancestor && ancestor->size) {
+	/* Simple Git Desktop: an empty file keeps its label (patch 16). */
+	if (ancestor)
 		xmparam.ancestor = (options.ancestor_label) ?
 			options.ancestor_label : ancestor->path;
+
+	if (ancestor && ancestor->size) {
 		ancestor_mmfile.ptr = (char *)ancestor->ptr;
 		ancestor_mmfile.size = (long)ancestor->size;
 	}
 
-	if (ours && ours->size) {
+	if (ours)
 		xmparam.file1 = (options.our_label) ?
 			options.our_label : ours->path;
+
+	if (ours && ours->size) {
 		our_mmfile.ptr = (char *)ours->ptr;
 		our_mmfile.size = (long)ours->size;
 	}
 
-	if (theirs && theirs->size) {
+	if (theirs)
 		xmparam.file2 = (options.their_label) ?
 			options.their_label : theirs->path;
+
+	if (theirs && theirs->size) {
 		their_mmfile.ptr = (char *)theirs->ptr;
 		their_mmfile.size = (long)theirs->size;
 	}
@@ -138,6 +145,10 @@ static int merge_file__xdiff(
 	if (options.flags & GIT_MERGE_FILE_DIFF_PATIENCE)
 		xmparam.xpp.flags |= XDF_PATIENCE_DIFF;
 
+	/* Simple Git Desktop: third_party/libgit2-sys/README.md, patch 16. */
+	if (options.flags & GIT_MERGE_FILE_DIFF_HISTOGRAM)
+		xmparam.xpp.flags |= XDF_HISTOGRAM_DIFF;
+
 	if (options.flags & GIT_MERGE_FILE_DIFF_MINIMAL)
 		xmparam.xpp.flags |= XDF_NEED_MINIMAL;
 
```

### 17. streams/openssl.c and stream.h (a timeout over TLS)

`ssl_set_error` answers -1 for whatever goes wrong below OpenSSL, so over https a server that never answers was "SSL error: syscall
failure" and not a timeout. The app then said the wrong thing, and patch 14, which sends a request again when a used connection
was closed, took the timeout for that and sent it twice. The BIO keeps what the socket failed with, and `openssl_connect`,
`openssl_read` and `openssl_write` return `GIT_TIMEOUT` for it, with the socket's own message (`openssl_failed`).
`git_stream__write_full` made -1 of every code; a timeout stays one. SecureTransport (`streams/stransport.c`, which this build
does not compile: macOS has OpenSSL too) passes the code on by itself, except from its handshake; found by reading only.

Tests: `native_g2` with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` (a server that never answers the handshake, or a POST).

```diff
--- a/libgit2/src/libgit2/stream.h
+++ b/libgit2/src/libgit2/stream.h
@@ -61,8 +61,9 @@ GIT_INLINE(int) git_stream__write_full(git_stream *st, const char *data, size_t
 
 	while (total_written < len) {
 		ssize_t written = git_stream_write(st, data + total_written, len - total_written, flags);
+		/* Simple Git Desktop: a timeout stays one */
 		if (written <= 0)
-			return -1;
+			return written == GIT_TIMEOUT ? GIT_TIMEOUT : -1;
 
 		total_written += written;
 	}
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -241,6 +241,17 @@ int git_openssl_set_locking(void)
 #endif
 
 
+typedef struct {
+	git_stream parent;
+	git_stream *io;
+	int owned;
+	bool connected;
+	char *host;
+	SSL *ssl;
+	git_cert_x509 cert_info;
+	int io_error; /* Simple Git Desktop: what `io` failed with last */
+} openssl_stream;
+
 static int bio_create(BIO *b)
 {
 	BIO_set_init(b, 1);
@@ -261,15 +272,24 @@ static int bio_destroy(BIO *b)
 
 static int bio_read(BIO *b, char *buf, int len)
 {
-	git_stream *io = (git_stream *) BIO_get_data(b);
+	openssl_stream *st = (openssl_stream *) BIO_get_data(b);
+	int ret = (int) git_stream_read(st->io, buf, len);
+
+	if (ret < 0)
+		st->io_error = ret;
 
-	return (int) git_stream_read(io, buf, len);
+	return ret;
 }
 
 static int bio_write(BIO *b, const char *buf, int len)
 {
-	git_stream *io = (git_stream *) BIO_get_data(b);
-	return (int) git_stream_write(io, buf, len, 0);
+	openssl_stream *st = (openssl_stream *) BIO_get_data(b);
+	int ret = (int) git_stream_write(st->io, buf, len, 0);
+
+	if (ret < 0)
+		st->io_error = ret;
+
+	return ret;
 }
 
 static long bio_ctrl(BIO *b, int cmd, long num, void *ptr)
@@ -620,15 +640,17 @@ cleanup:
 	return error;
 }
 
-typedef struct {
-	git_stream parent;
-	git_stream *io;
-	int owned;
-	bool connected;
-	char *host;
-	SSL *ssl;
-	git_cert_x509 cert_info;
-} openssl_stream;
+/*
+ * Simple Git Desktop: `ssl_set_error` answers -1 for whatever went wrong. A
+ * timeout of the socket below keeps its code and its message.
+ */
+static int openssl_failed(openssl_stream *st, int ret)
+{
+	if (st->io_error == GIT_TIMEOUT)
+		return GIT_TIMEOUT;
+
+	return ssl_set_error(st->ssl, ret);
+}
 
 static int openssl_connect(git_stream *stream)
 {
@@ -642,7 +664,7 @@ static int openssl_connect(git_stream *stream)
 	bio = BIO_new(git_stream_bio_method);
 	GIT_ERROR_CHECK_ALLOC(bio);
 
-	BIO_set_data(bio, st->io);
+	BIO_set_data(bio, st);
 	SSL_set_bio(st->ssl, bio, bio);
 
 	/* specify the host in case SNI is needed */
@@ -650,8 +672,10 @@ static int openssl_connect(git_stream *stream)
 	SSL_set_tlsext_host_name(st->ssl, st->host);
 #endif
 
+	st->io_error = 0;
+
 	if ((ret = SSL_connect(st->ssl)) <= 0)
-		return ssl_set_error(st->ssl, ret);
+		return openssl_failed(st, ret);
 
 	st->connected = true;
 
@@ -713,8 +737,10 @@ static ssize_t openssl_write(git_stream *stream, const char *data, size_t data_l
 
 	GIT_UNUSED(flags);
 
+	st->io_error = 0;
+
 	if ((ret = SSL_write(st->ssl, data, len)) <= 0)
-		return ssl_set_error(st->ssl, ret);
+		return openssl_failed(st, ret);
 
 	return ret;
 }
@@ -724,8 +750,10 @@ static ssize_t openssl_read(git_stream *stream, void *data, size_t len)
 	openssl_stream *st = (openssl_stream *) stream;
 	int ret;
 
+	st->io_error = 0;
+
 	if ((ret = SSL_read(st->ssl, data, len)) <= 0)
-		return ssl_set_error(st->ssl, ret);
+		return openssl_failed(st, ret);
 
 	return ret;
 }
```

### 18. deps/reftable/stack.c (a handle that reads deletes no table)

A handle that looked at `tables.list` again deleted every table it had loaded that the list did not name any more, and so did
closing a handle. Git 2.56.1 has the same two loops, on every system, without a lock. They are for Windows, where the process
that replaces a table cannot delete it while another one has it open. But a damaged list looks the same as a new one:

- An empty list (truncated in place, or replaced by an empty file) while a handle was open: all tables were deleted, with
  every branch, tag and reflog, and the empty folder then passed for a new store.
- A list without one of its lines: that table was deleted. With a damaged name: the look was an error, and closing the handle
  deleted the table.

Now neither deletes anything, and an empty list is an error for a handle that has tables, also if a writer left it: a store has
`HEAD` at least, so no compaction empties it. (A handle opened afterwards refuses an empty list beside tables: patch 13.)

What stays behind: nothing on Linux and macOS, where the process that replaces tables deletes them itself. On Windows, a replaced
table that was open elsewhere at that moment. Nothing reads it, and `git pack-refs` (part of `git gc`) deletes it under the
lock of the list (`reftable_stack_clean`, which libgit2 does not call).

What stays undetected: a list that lacks a whole line is a valid list. The references of that table are missing, for Git as
well, until the line is back; its table is no longer deleted by looking.

Test: `cargo test -p sgd_core --test native_reftable_library` (`a_list_that_is_emptied`, `a_reader_deletes`).

```diff
--- a/libgit2/deps/reftable/stack.c
+++ b/libgit2/deps/reftable/stack.c
@@ -156,22 +156,15 @@
 	return st->merged;
 }
 
-static int has_name(char **names, const char *name)
-{
-	while (*names) {
-		if (!strcmp(*names, name))
-			return 1;
-		names++;
-	}
-	return 0;
-}
-
-/* Close and free the stack */
+/*
+ * Close and free the stack.
+ *
+ * Simple Git Desktop: no table is deleted here, whatever the list says. The
+ * process that replaced a table deletes it, and reftable_stack_clean() what
+ * stayed. See third_party/libgit2-sys/README.md, patch 18.
+ */
 void reftable_stack_destroy(struct reftable_stack *st)
 {
-	char **names = NULL;
-	int err = 0;
-
 	if (!st)
 		return;
 
@@ -180,38 +173,9 @@
 		st->merged = NULL;
 	}
 
-	if (st->list_file)
-		err = read_lines(st->list_file, &names);
-	if (err < 0) {
-		REFTABLE_FREE_AND_NULL(names);
-	}
-
 	if (st->tables) {
-		struct reftable_buf filename = REFTABLE_BUF_INIT;
-
-		for (size_t i = 0; i < st->tables_len; i++) {
-			const char *name = reftable_table_name(st->tables[i]);
-			int try_unlinking = 1;
-
-			reftable_buf_reset(&filename);
-			/*
-			 * Simple Git Desktop: a list that is gone or names
-			 * nothing does not make our tables stale. See
-			 * third_party/libgit2-sys/README.md, patch 11.
-			 */
-			if (names && names[0] && !has_name(names, name)) {
-				if (stack_filename(&filename, st, name) < 0)
-					try_unlinking = 0;
-			}
+		for (size_t i = 0; i < st->tables_len; i++)
 			reftable_table_decref(st->tables[i]);
-
-			if (try_unlinking && filename.len) {
-				/* On Windows, can only unlink after closing. */
-				unlink(filename.buf);
-			}
-		}
-
-		reftable_buf_release(&filename);
 		st->tables_len = 0;
 		REFTABLE_FREE_AND_NULL(st->tables);
 	}
@@ -224,7 +188,6 @@
 	REFTABLE_FREE_AND_NULL(st->list_file);
 	REFTABLE_FREE_AND_NULL(st->reftable_dir);
 	reftable_free(st);
-	free_names(names);
 }
 
 static struct reftable_table **stack_copy_tables(struct reftable_stack *st,
@@ -331,23 +294,17 @@
 		goto done;
 
 	/*
-	 * Close the old, non-reused tables and proactively try to unlink
-	 * them. This is done for systems like Windows, where the underlying
-	 * file of such an open table wouldn't have been possible to be
-	 * unlinked by the compacting process.
+	 * Close the old, non-reused tables.
+	 *
+	 * Simple Git Desktop: they were deleted here too, for systems like
+	 * Windows, where the compacting process cannot delete a file that is
+	 * open elsewhere. But a list that lost a name to damage looks the same,
+	 * and then the table is still needed. See
+	 * third_party/libgit2-sys/README.md, patch 18.
 	 */
-	for (i = 0; i < cur_len; i++) {
-		if (cur[i]) {
-			const char *name = reftable_table_name(cur[i]);
-
-			err = stack_filename(&table_path, st, name);
-			if (err < 0)
-				goto done;
-
+	for (i = 0; i < cur_len; i++)
+		if (cur[i])
 			reftable_table_decref(cur[i]);
-			unlink(table_path.buf);
-		}
-	}
 
 	/* Update the stack to point to the new tables. */
 	if (st->merged)
@@ -431,6 +388,16 @@
 			err = fd_read_lines(fd, &names);
 			if (err < 0)
 				goto out;
+
+			/*
+			 * Simple Git Desktop: nor does a list lose all its
+			 * names: a store has HEAD at least. See
+			 * third_party/libgit2-sys/README.md, patch 18.
+			 */
+			if (st->tables_len && !names[0]) {
+				err = REFTABLE_FORMAT_ERROR;
+				goto out;
+			}
 		}
 
 		err = reftable_stack_reload_once(st, (const char **) names, reuse_open);
```

### 19. refdb.c, refdb.h, refdb_fs.c, refdb_reftable.c and transaction.c (an existing reflog always gets its line)

In Git `core.logAllRefUpdates` says which logs are made; a log that exists gets every line. libgit2 differed in two ways:

- With `false`, and in a bare repository without the setting, it wrote no line at all.
- HEAD's line, when its branch moves, was written only if the branch's was. Git asks for each log by itself: HEAD's log gets
  the line although the branch has none.

HEAD is therefore looked at for every reference that is written, also a tag, but only once in a transaction, as in Git: a
fetch of 5,000 new tags opens 5,055 files (5,053 before this patch; 15,053 if every tag looked at HEAD). That HEAD's branch cannot be read stops only a
write that needs it, no longer one of another reference.

Not changed: in a linked worktree of a reftable repository a single write puts HEAD's line in the main worktree's log. The
batch of patch 9 does it as Git does.

Test: `cargo test -p sgd_core --test native_reflog_setting` (both stores; main, linked and bare; the setting unset, `false`,
`true` and `always`; branches, HEAD, remote-tracking branches and tags with and without a log).

```diff
--- a/libgit2/src/libgit2/refdb.c
+++ b/libgit2/src/libgit2/refdb.c
@@ -324,7 +324,7 @@ int git_refdb_reflog_read(git_reflog **out, git_refdb *db,  const char *name)
 
 int git_refdb_should_write_reflog(int *out, git_refdb *db, const git_reference *ref)
 {
-	int error, logall;
+	int error, logall, has_log;
 
 	error = git_repository__configmap_lookup(&logall, db->repo, GIT_CONFIGMAP_LOGALLREFUPDATES);
 	if (error < 0)
@@ -334,17 +334,25 @@ int git_refdb_should_write_reflog(int *out, git_refdb *db, const git_reference *
 	if (logall == GIT_LOGALLREFUPDATES_UNSET)
 		logall = !git_repository_is_bare(db->repo);
 
+	/*
+	 * Simple Git Desktop: as in Git, a log that exists gets every line; the
+	 * setting only says which logs are made. "false" wrote none at all.
+	 * See third_party/libgit2-sys/README.md, patch 19.
+	 */
+	if ((has_log = git_refdb_has_log(db, ref->name)) < 0)
+		return has_log;
+
 	*out = 0;
 	switch (logall) {
 	case GIT_LOGALLREFUPDATES_FALSE:
-		*out = 0;
+		*out = has_log;
 		break;
 
 	case GIT_LOGALLREFUPDATES_TRUE:
 		/* Only write if it already has a log,
 		 * or if it's under heads/, remotes/ or notes/
 		 */
-		*out = git_refdb_has_log(db, ref->name) ||
+		*out = has_log ||
 			!git__prefixcmp(ref->name, GIT_REFS_HEADS_DIR) ||
 			!git__strcmp(ref->name, GIT_HEAD_REF) ||
 			!git__prefixcmp(ref->name, GIT_REFS_REMOTES_DIR) ||
@@ -380,8 +388,10 @@ int git_refdb_should_write_head_reflog(int *out, git_refdb *db, const git_refere
 
 	/* Go down the symref chain until we find the branch */
 	if ((error = git_refdb_resolve(&resolved, db, git_reference_symbolic_target(head), -1)) < 0) {
-		if (error != GIT_ENOTFOUND)
-			goto out;
+		/*
+		 * Simple Git Desktop: asked for every reference now, so a branch
+		 * that cannot be read must not stop the others (patch 19).
+		 */
 		error = 0;
 		name = git_reference_symbolic_target(head);
 	} else if (git_reference_type(resolved) == GIT_REFERENCE_SYMBOLIC) {
@@ -393,7 +403,8 @@ int git_refdb_should_write_head_reflog(int *out, git_refdb *db, const git_refere
 	if (strcmp(name, ref->name))
 		goto out;
 
-	*out = 1;
+	/* HEAD's log is asked for by itself, not with the branch's (patch 19) */
+	error = git_refdb_should_write_reflog(out, db, head);
 
 out:
 	git_reference_free(resolved);
--- a/libgit2/src/libgit2/refdb.h
+++ b/libgit2/src/libgit2/refdb.h
@@ -108,6 +108,13 @@ int git_refdb_reflog_write(git_reflog *reflog);
  * @param ref The reference one wants to check.
  * @return `0` on success, a negative error code otherwise.
  */
+/*
+ * Simple Git Desktop: `update_reflog` of `git_refdb_unlock` for a reference
+ * that is known not to be HEAD's branch, so that nobody needs to look at HEAD.
+ * See third_party/libgit2-sys/README.md, patch 19.
+ */
+#define GIT_REFDB_REFLOG_NOT_HEAD 2
+
 int git_refdb_should_write_reflog(int *out, git_refdb *db, const git_reference *ref);
 
 /**
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -1750,12 +1750,14 @@ static int refdb_fs_backend__write_tail(
 		    (error = git_refdb_should_write_reflog(&should_write, refdb, ref)) < 0)
 			goto on_error;
 
-		if (should_write) {
-			if ((error = reflog_append(backend, ref, NULL, NULL, who, message)) < 0)
-				goto on_error;
-			if ((error = maybe_append_head(backend, ref, who, message)) < 0)
-				goto on_error;
-		}
+		if (should_write &&
+		    (error = reflog_append(backend, ref, NULL, NULL, who, message)) < 0)
+			goto on_error;
+
+		/* Simple Git Desktop: also when the branch has no log (README.md, patch 19) */
+		if (update_reflog != GIT_REFDB_REFLOG_NOT_HEAD &&
+		    (error = maybe_append_head(backend, ref, who, message)) < 0)
+			goto on_error;
 	}
 
 	return loose_commit(file, ref);
--- a/libgit2/src/libgit2/refdb_reftable.c
+++ b/libgit2/src/libgit2/refdb_reftable.c
@@ -914,7 +914,7 @@ static int refdb_reftable_write_table(struct reftable_writer *writer, void *cb_d
 	struct reftable_ref_record ref_record = { 0 };
 	const char *new_target = NULL;
 	const git_oid *new_id = NULL;
-	int error, write_reflog;
+	int error, write_reflog, write_head_reflog;
 	uint64_t update_index;
 	size_t logs_nr = 0, i;
 	git_refdb *refdb;
@@ -1012,8 +1012,13 @@ static int refdb_reftable_write_table(struct reftable_writer *writer, void *cb_d
 		goto out;
 	}
 
-	if (write_reflog) {
-		int write_head_reflog = 0;
+	/* Simple Git Desktop: HEAD's line does not depend on the branch's (README.md, patch 19) */
+	if ((error = git_refdb_should_write_head_reflog(&write_head_reflog, refdb, data->ref)) < 0) {
+		data->error = error;
+		goto out;
+	}
+
+	if (write_reflog || write_head_reflog) {
 		git_oid old_id, new_id;
 
 		git_oid_clear(&old_id, data->backend->repo->oid_type);
@@ -1043,12 +1048,6 @@ static int refdb_reftable_write_table(struct reftable_writer *writer, void *cb_d
 			git_oid_cpy(&new_id, git_reference_target(data->ref));
 		}
 
-		if (write_reflog &&
-		    (error = git_refdb_should_write_head_reflog(&write_head_reflog, refdb, data->ref)) < 0) {
-			data->error = error;
-			goto out;
-		}
-
 		if (write_reflog &&
 		    (error = refdb_reftable_log_fill(&log_records[logs_nr++], data->who, &old_id, &new_id,
 						     data->ref->name, data->message, update_index)) < 0) {
--- a/libgit2/src/libgit2/transaction.c
+++ b/libgit2/src/libgit2/transaction.c
@@ -298,7 +298,48 @@ int git_transaction_set_reflog(git_transaction *tx, const char *refname, const g
 	return 0;
 }
 
-static int update_target(git_refdb *db, transaction_node *node)
+/*
+ * Simple Git Desktop: the branch HEAD names, read once for the transaction as
+ * Git does. NULL when it has to be asked for each reference: a single one, or
+ * a transaction that changes HEAD or a link itself.
+ * See third_party/libgit2-sys/README.md, patch 19.
+ */
+static char *branch_of_head(git_transaction *tx)
+{
+	transaction_node *node;
+	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
+	git_reference *head = NULL, *branch = NULL;
+	const char *name = GIT_HEAD_REF;
+	char *out = NULL;
+	size_t sets = 0;
+
+	while (git_transaction_nodemap_iterate(&iter, NULL, &node, &tx->locks) == 0) {
+		if (node->ref_type == GIT_REFERENCE_SYMBOLIC || !strcmp(node->name, GIT_HEAD_REF))
+			return NULL;
+		if (node->ref_type == GIT_REFERENCE_DIRECT)
+			sets++;
+	}
+
+	if (sets < 2 || git_refdb_lookup(&head, tx->db, GIT_HEAD_REF) < 0)
+		goto out;
+
+	if (git_reference_type(head) == GIT_REFERENCE_SYMBOLIC) {
+		name = git_reference_symbolic_target(head);
+		/* a link to a link: leave it to the look at each reference */
+		if (git_refdb_lookup(&branch, tx->db, name) == 0 &&
+		    git_reference_type(branch) == GIT_REFERENCE_SYMBOLIC)
+			goto out;
+	}
+
+	out = git__strdup(name);
+
+out:
+	git_reference_free(branch);
+	git_reference_free(head);
+	return out;
+}
+
+static int update_target(git_refdb *db, transaction_node *node, const char *head_branch)
 {
 	git_reference *ref;
 	int error, update_reflog;
@@ -313,6 +354,8 @@ static int update_target(git_refdb *db, transaction_node *node)
 
 	GIT_ERROR_CHECK_ALLOC(ref);
 	update_reflog = node->reflog == NULL;
+	if (update_reflog && head_branch && strcmp(node->name, head_branch))
+		update_reflog = GIT_REFDB_REFLOG_NOT_HEAD;
 
 	if (node->remove) {
 		error =  git_refdb_unlock(db, node->payload, 2, false, ref, NULL, NULL);
@@ -334,6 +377,7 @@ int git_transaction_commit(git_transaction *tx)
 {
 	transaction_node *node;
 	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
+	char *head_branch;
 	int error = 0;
 
 	GIT_ASSERT_ARG(tx);
@@ -346,25 +390,30 @@ int git_transaction_commit(git_transaction *tx)
 		return error;
 	}
 
+	head_branch = branch_of_head(tx);
+
 	while (git_transaction_nodemap_iterate(&iter, NULL, &node, &tx->locks) == 0) {
 		if (node->reflog) {
 			if ((error = tx->db->backend->reflog_write(tx->db->backend, node->reflog)) < 0)
-				return error;
+				goto out;
 		}
 
 		if (node->ref_type == GIT_REFERENCE_INVALID) {
 			/* ref was locked but not modified */
-			if ((error = git_refdb_unlock(tx->db, node->payload, false, false, NULL, NULL, NULL)) < 0) {
-				return error;
-			}
+			if ((error = git_refdb_unlock(tx->db, node->payload, false, false, NULL, NULL, NULL)) < 0)
+				goto out;
 			node->committed = true;
 		} else {
-			if ((error = update_target(tx->db, node)) < 0)
-				return error;
+			if ((error = update_target(tx->db, node, head_branch)) < 0)
+				goto out;
 		}
 	}
 
-	return 0;
+	error = 0;
+
+out:
+	git__free(head_branch);
+	return error;
 }
 
 void git_transaction_free(git_transaction *tx)
```

### 20. deps/reftable/system.c (a list that cannot be replaced leaves no lock)

A write puts the new list of tables in `tables.list.lock` and renames it to `tables.list`. When that rename failed, the lock was
let go of but its file stayed: the write was refused, as it should be, and so was every later one, by libgit2 and by Git, until
somebody deleted the file. On Windows it is enough that another program has `tables.list` open without sharing its deletion. Git
deletes the lock in this case; now libgit2 does too. It is always our own: it was created with `O_EXCL` by the same handle. The
merging of tables uses the same function. The new table was already deleted when the list could not be replaced, and so was the
temporary file when a table could not be renamed.

Test: `cargo test -p sgd_core --test native_reftable_batch` (`a_list_that_cannot_be_replaced_leaves_nothing_behind`; on Windows
`a_batch_that_stops_between_the_stores_says_what_is_written`).

```diff
--- a/libgit2/deps/reftable/system.c
+++ b/libgit2/deps/reftable/system.c
@@ -214,8 +214,15 @@ int flock_commit(struct reftable_flock *l)
 	if (!flock)
 		return REFTABLE_API_ERROR;
 
-	if ((ret = p_rename(flock->lock_path, flock->target_path)) < 0)
+	/*
+	 * Simple Git Desktop: as Git does, a lock that could not take the
+	 * file's place is deleted. It stayed, and every later write was refused.
+	 * See third_party/libgit2-sys/README.md, patch 20.
+	 */
+	if ((ret = p_rename(flock->lock_path, flock->target_path)) < 0) {
+		p_unlink(flock->lock_path);
 		goto out;
+	}
 
 out:
 	libgit2_flock_release(l);
```

### 21. revwalk.c (the starting points of a fetch's negotiation are sorted once)

Before a fetch asks for a pack, libgit2 tells the server which commits are there, beginning with the newest reference. It put the
commit of every reference into a list in the order of the dates by going through the list each time, one entry for each
reference, also when many are at the same commit, and it looked each reference up a second time. With 20,000 references that took
longer than all the rest of a fetch of one commit. Now the commits are collected and sorted once, by the same comparison and with
the same order among equal dates, so the server is told the same as before. Only `git_revwalk__push_glob` with `insert_by_date`
sorts (the negotiation is its only caller); every glob saves the second look-up, but for symbolic references.

Test: `cargo test -p sgd_core --test native_transport` (`a_fetch_tells_the_server_its_newest_commits_first`, with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`: the order is the one it was). What it saves: `native_network_costs`.

```diff
--- a/libgit2/src/libgit2/revwalk.c
+++ b/libgit2/src/libgit2/revwalk.c
@@ -140,6 +140,44 @@ int git_revwalk__push_ref(git_revwalk *walk, const char *refname, const git_revw
 	return git_revwalk__push_commit(walk, &oid, opts);
 }
 
+/*
+ * Simple Git Desktop: puts the starting points in the order of their dates, the
+ * newest first and those of one date as they were pushed, which is where
+ * insert_by_date puts them one by one. See third_party/libgit2-sys/README.md,
+ * patch 21.
+ */
+static int sort_user_input_by_date(git_revwalk *walk)
+{
+	git_vector commits = GIT_VECTOR_INIT;
+	git_commit_list *list;
+	size_t i;
+	int error;
+
+	if (!walk->user_input)
+		return 0;
+
+	if ((error = git_vector_init(&commits, 0, git_commit_list_time_cmp)) < 0)
+		return error;
+
+	for (list = walk->user_input; list; list = list->next) {
+		if ((error = git_commit_list_parse(walk, list->item)) < 0 ||
+		    (error = git_vector_insert(&commits, list->item)) < 0)
+			goto out;
+	}
+
+	/* The last one pushed is the first of the list; the sort is stable. */
+	git_vector_reverse(&commits);
+	git_vector_set_sorted(&commits, 0);
+	git_vector_sort(&commits);
+
+	for (i = 0, list = walk->user_input; list; list = list->next, i++)
+		list->item = git_vector_get(&commits, i);
+
+out:
+	git_vector_dispose(&commits);
+	return error;
+}
+
 int git_revwalk__push_glob(git_revwalk *walk, const char *glob, const git_revwalk__push_options *given_opts)
 {
 	git_revwalk__push_options opts = GIT_REVWALK__PUSH_OPTIONS_INIT;
@@ -148,6 +186,7 @@ int git_revwalk__push_glob(git_revwalk *walk, const char *glob, const git_revwal
 	git_reference *ref;
 	git_reference_iterator *iter;
 	size_t wildcard;
+	bool by_date;
 
 	GIT_ASSERT_ARG(walk);
 	GIT_ASSERT_ARG(glob);
@@ -170,9 +209,22 @@ int git_revwalk__push_glob(git_revwalk *walk, const char *glob, const git_revwal
 	if ((error = git_reference_iterator_glob_new(&iter, walk->repo, buf.ptr)) < 0)
 		goto out;
 
+	/*
+	 * Simple Git Desktop: with insert_by_date each commit was put into the list
+	 * by going through it, and each reference was looked up a second time: with
+	 * many references that took longer than the rest of a fetch. See
+	 * third_party/libgit2-sys/README.md, patch 21.
+	 */
+	by_date = opts.insert_by_date && !walk->user_input;
+	if (by_date)
+		opts.insert_by_date = 0;
+
 	opts.from_glob = true;
 	while ((error = git_reference_next(&ref, iter)) == 0) {
-		error = git_revwalk__push_ref(walk, git_reference_name(ref), &opts);
+		if (git_reference_type(ref) == GIT_REFERENCE_DIRECT)
+			error = git_revwalk__push_commit(walk, git_reference_target(ref), &opts);
+		else
+			error = git_revwalk__push_ref(walk, git_reference_name(ref), &opts);
 		git_reference_free(ref);
 		if (error < 0)
 			break;
@@ -180,7 +232,7 @@ int git_revwalk__push_glob(git_revwalk *walk, const char *glob, const git_revwal
 	git_reference_iterator_free(iter);
 
 	if (error == GIT_ITEROVER)
-		error = 0;
+		error = by_date ? sort_user_input_by_date(walk) : 0;
 out:
 	git_str_dispose(&buf);
 	return error;
```

### 22. util/win32/posix_w32.c (a file that is being read can be replaced)

On Windows a file can only be renamed over or deleted if everybody who has it open allows it. libgit2 opened files without
allowing it (`git_win32__createfile_sharemode`: reading and writing). Git allows it for every existing file it opens
(`mingw_open_existing` in `compat/mingw.c`), and its own renames count on that: while libgit2 read `tables.list`, `HEAD`,
`packed-refs` or a branch, a Git that put its lock in the place of that file failed, after five short waits (71 ms together).
Now libgit2 allows it for the files it opens without creating or emptying them, and for a file it appends to (a reflog; Git:
`mingw_open_append`). New files, a lock among them, stay as they were, in Git too.

Not changed: `p_rename` calls `MoveFileExW`, where Git asks for a rename with POSIX semantics. So a write of libgit2 can still
fail while a Git reads the file. That one is refused with an error and changes nothing.

Tests, on Windows: `cargo test -p sgd_core --test native_reftable_safety` (`a_file_that_is_being_read_can_be_replaced`; for the
append `a_log_that_is_appended_to_can_be_replaced`, which has not run on Windows yet: until it has, the append is not proven).

```diff
--- a/libgit2/src/util/win32/posix_w32.c
+++ b/libgit2/src/util/win32/posix_w32.c
@@ -484,6 +484,16 @@ GIT_INLINE(void) open_opts_from_posix(struct open_opts *opts, int flags, mode_t
 
 	opts->sharing = (DWORD)git_win32__createfile_sharemode;
 
+	/*
+	 * Simple Git Desktop: as Git does, let others replace or delete an
+	 * existing file, or one that is appended to (a reflog), while it is
+	 * open here. Without it a Git that renames its lock over a file that
+	 * is just being read fails.
+	 * See third_party/libgit2-sys/README.md, patch 22.
+	 */
+	if (!(flags & (O_CREAT | O_TRUNC)) || (flags & O_APPEND))
+		opts->sharing |= FILE_SHARE_DELETE;
+
 	switch (flags & (O_CREAT | O_TRUNC | O_EXCL)) {
 	case O_CREAT | O_EXCL:
 	case O_CREAT | O_TRUNC | O_EXCL:
```

### 23. streams/socket.c (small requests are sent at once)

libgit2 writes the head of a POST and its body in two calls. The system holds the second one back until the server has
acknowledged the first (Nagle's algorithm), which a server may put off for 40 ms and more, so a fetch of one commit, which
sends two such requests, took twice as long as Git's. The socket has `TCP_NODELAY` now, as curl gives it to Git's. It is set for every
connection of libgit2's own (HTTP, and TLS and SSH over it; on Windows HTTP goes through WinHTTP, not through this file). A
system that refuses the option only loses the time.

Test: `cargo test -p sgd_core --test native_transport` (`a_connection_sends_small_requests_at_once`, with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; Linux and macOS). What it saves: `native_network_costs`.

```diff
--- a/libgit2/src/libgit2/streams/socket.c
+++ b/libgit2/src/libgit2/streams/socket.c
@@ -221,6 +221,20 @@ static int socket_connect(git_stream *stream)
 		if (s == INVALID_SOCKET)
 			continue;
 
+		/*
+		 * Simple Git Desktop: a request goes out in several small
+		 * writes (its head, then its body). Without this the second
+		 * one waits until the server has acknowledged the first,
+		 * which a server may put off for 40 ms and more. (curl sets
+		 * it for Git, too. A failure only costs time.)
+		 * See third_party/libgit2-sys/README.md, patch 23.
+		 */
+		{
+			int nodelay = 1;
+			(void)setsockopt(s, IPPROTO_TCP, TCP_NODELAY,
+			                 (const char *)&nodelay, sizeof(nodelay));
+		}
+
 		error = connect_with_timeout(s, p->ai_addr,
 				(socklen_t)p->ai_addrlen,
 				st->parent.connect_timeout);
```

### 25. streams/openssl.c (the certificates are read by the first connection that needs them)

libgit2 made OpenSSL's context when the library started, and with it read the file with all authorities of the system
(`SSL_CTX_set_default_verify_paths`: `SSL_CERT_FILE`, which the git2 crate sets to the system's file when it is not set). The
first repository a process opened paid about 40 ms for that, without any network. Upstream puts this off when it loads OpenSSL
dynamically: `openssl_ensure_initialized` does it once, under a mutex, and everything that uses the context calls it first (a
new TLS connection, one over an existing stream such as a proxy's, the options that add authorities). That holds for the linked
OpenSSL now, too.

What is checked does not change: the same places are read, and a connection is only made with a complete context. When it cannot
be made the connection fails with "could not initialize openssl", and the next one tries again. A file that is missing or damaged
makes nothing trusted, as before. A shut-down library makes a new context when it is started again. Linux and macOS (there the
system judges a certificate, and only OpenSSL's own start moves); Windows has WinHTTP and does not compile this file.

Test: `cargo test -p sgd_core --test native_first_https`, with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`: the first connection of a
process, alone and six at once. What it saves: `the_first_repository_a_process_opens` in the same file (ignored, Linux).

```diff
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -51,6 +51,15 @@ SSL_CTX *git__ssl_ctx;
 static BIO_METHOD *git_stream_bio_method;
 static int init_bio_method(void);
 
+/*
+ * OpenSSL is initialized when it's first used, as that reads the
+ * certificates of the system. `openssl_ensure_initialized` does the
+ * work under a mutex. (Simple Git Desktop: upstream does so only when
+ * it loads OpenSSL dynamically.)
+ */
+git_mutex openssl_mutex;
+bool openssl_initialized;
+
 #ifdef GIT_HTTPS_APPLE_SECTRUST
 /* Whether the application chose where to find certificates */
 static bool custom_cert_locations;
@@ -71,6 +80,9 @@ static void shutdown_ssl(void)
 		SSL_CTX_free(git__ssl_ctx);
 		git__ssl_ctx = NULL;
 	}
+
+	/* Simple Git Desktop: a library started again makes a new context */
+	openssl_initialized = false;
 }
 
 #ifdef VALGRIND
@@ -185,36 +197,27 @@ error:
 	return -1;
 }
 
-/*
- * When we use dynamic loading, we defer OpenSSL initialization until
- * it's first used.  `openssl_ensure_initialized` will do the work
- * under a mutex.
- */
-git_mutex openssl_mutex;
-bool openssl_initialized;
-
 int git_openssl_stream_global_init(void)
 {
-#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
-	return openssl_init();
-#else
 	if (git_mutex_init(&openssl_mutex) != 0)
 		return -1;
 
 	return 0;
-#endif
 }
 
 static int openssl_ensure_initialized(void)
 {
-#ifdef GIT_HTTPS_OPENSSL_DYNAMIC
 	int error = 0;
 
-	if (git_mutex_lock(&openssl_mutex) != 0)
+	if (git_mutex_lock(&openssl_mutex) != 0) {
+		git_error_set(GIT_ERROR_THREAD, "could not lock the start of openssl");
 		return -1;
+	}
 
 	if (!openssl_initialized) {
+#ifdef GIT_HTTPS_OPENSSL_DYNAMIC
 		if ((error = git_openssl_stream_dynamic_init()) == 0)
+#endif
 			error = openssl_init();
 
 		openssl_initialized = !error;
@@ -222,10 +225,6 @@ static int openssl_ensure_initialized(void)
 
 	error |= git_mutex_unlock(&openssl_mutex);
 	return error;
-
-#else
-	return 0;
-#endif
 }
 
 #if !defined(GIT_HTTPS_OPENSSL_LEGACY) && !defined(GIT_HTTPS_OPENSSL_DYNAMIC)
```

### 27. deps/reftable/system.c (a table that is open can be deleted)

libgit2 maps every table of a reftable store, and the app keeps a handle for a while. On Windows a file that is mapped cannot be
deleted. Git merges tables after a write and tries once to delete the old ones (it is built with
`MINGW_DONT_HANDLE_IN_USE_ERROR` for that: no pauses, no question), so it was not held up, but each table a handle of the app had
mapped stayed behind, until a `git pack-refs` or `git gc` found it unmapped. Now a table is read into memory on Windows and its file
closed, as libgit2 does with `packed-refs`. A file that is shorter than its size said is an error. A table of more than 64 MB is
still mapped: a copy for each handle would cost more than the file that stays. On other systems nothing changes, except that a
mapping that fails no longer leaks a few bytes.

(24 and 26 are on other branches.)

Test: `cargo test -p sgd_core --test native_reftable_reads` (`git_leaves_no_old_table_beside_an_open_engine`). Only a run on Windows
can fail without the patch.

```diff
--- a/libgit2/deps/reftable/system.c
+++ b/libgit2/deps/reftable/system.c
@@ -236,16 +236,61 @@ uint64_t reftable_time_ms(void)
 	return git_time_monotonic();
 }
 
+/*
+ * Simple Git Desktop: on Windows a file that is mapped cannot be deleted, and a
+ * handle is kept for a while here. Git merges tables after a write and tries
+ * once to delete the old ones, so each table that was mapped stayed behind.
+ * Now a table is read into memory there, as libgit2 does with packed-refs. A
+ * larger one than this is still mapped: a copy for each handle would cost more
+ * than a file that the next "git pack-refs" deletes.
+ * See third_party/libgit2-sys/README.md, patch 27.
+ */
+#ifdef GIT_WIN32
+# define REFTABLE_READ_UP_TO ((size_t)64 * 1024 * 1024)
+#else
+# define REFTABLE_READ_UP_TO ((size_t)0)
+#endif
+
+static int read_whole_table(struct reftable_mmap *out, int fd, size_t len)
+{
+	unsigned char *data = git__malloc(len);
+	size_t done = 0;
+
+	if (!data)
+		return REFTABLE_OUT_OF_MEMORY_ERROR;
+
+	while (done < len) {
+		ssize_t got = p_read(fd, data + done, len - done);
+
+		/* an error, or the file is shorter than its size said */
+		if (got <= 0) {
+			git__free(data);
+			return REFTABLE_IO_ERROR;
+		}
+		done += (size_t)got;
+	}
+
+	out->priv = NULL;
+	out->data = data;
+	out->size = len;
+	return 0;
+}
+
 int reftable_mmap(struct reftable_mmap *out, int fd, size_t len)
 {
 	git_map *mmap;
 
+	if (len > 0 && len <= REFTABLE_READ_UP_TO)
+		return read_whole_table(out, fd, len);
+
 	mmap = git__malloc(sizeof(*mmap));
 	if (!mmap)
 		return REFTABLE_OUT_OF_MEMORY_ERROR;
 
-	if (p_mmap(mmap, len, GIT_PROT_READ, GIT_MAP_PRIVATE, fd, 0) < 0)
+	if (p_mmap(mmap, len, GIT_PROT_READ, GIT_MAP_PRIVATE, fd, 0) < 0) {
+		git__free(mmap);
 		return REFTABLE_IO_ERROR;
+	}
 
 	out->priv = mmap;
 	out->data = mmap->data;
@@ -258,6 +303,12 @@ int reftable_munmap(struct reftable_mmap *mmap)
 {
 	git_map *map = mmap->priv;
 
+	if (!map) {
+		git__free(mmap->data);
+		memset(mmap, 0, sizeof(*mmap));
+		return 0;
+	}
+
 	if (p_munmap(map) < 0)
 		return REFTABLE_IO_ERROR;
 	git__free(map);
```

### 28. util/filebuf.c and filebuf.h (a lock file becomes its file in one step)

libgit2 put a finished lock file in place with a link and then removed the lock's name (`p_rename` in `util/posix.c`; when the
link fails, because the file is there or the file system has no links, it renames). A process that ended between the two left the new file and its lock, and every
later change of that file was refused as locked. Git renames every lock file (`rename_tempfile`), and so does this now: references,
`HEAD`, `packed-refs`, the configuration, the index. A file that is committed at another name than it was opened for (a loose
object, a pack's index) keeps `p_rename`, and so does a pack. Windows is unchanged: `p_rename` is one rename there. It is also one
call less for each new reference (on a network folder 0.29 instead of 0.53 ms).

Test: `cargo test -p sgd_core --test native_replaced_files` (`a_lock_never_stays_beside_the_file_it_became`: Linux on x86-64, the
process is ended at that system call).

```diff
--- a/libgit2/src/util/filebuf.c
+++ b/libgit2/src/util/filebuf.c
@@ -382,6 +382,7 @@ int git_filebuf_open_withsize(git_filebuf *file, const char *path, int flags, mo
 			goto cleanup;
 
 		file->created_lock = true;
+		file->plain_rename = true;
 	}
 
 	return 0;
@@ -414,6 +415,7 @@ int git_filebuf_commit_at(git_filebuf *file, const char *path)
 	git__free(file->path_original);
 	file->path_original = git__strdup(path);
 	GIT_ERROR_CHECK_ALLOC(file->path_original);
+	file->plain_rename = false;
 
 	return git_filebuf_commit(file);
 }
@@ -444,7 +446,15 @@ int git_filebuf_commit(git_filebuf *file)
 
 	file->fd = -1;
 
+#ifdef GIT_WIN32
+	/* (p_rename is one rename here) */
 	if (p_rename(file->path_lock, file->path_original) < 0) {
+#else
+	/* Simple Git Desktop: README.md, patch 28 */
+	if ((file->plain_rename ?
+	     rename(file->path_lock, file->path_original) :
+	     p_rename(file->path_lock, file->path_original)) < 0) {
+#endif
 		git_error_set(GIT_ERROR_OS, "failed to rename lockfile to '%s'", file->path_original);
 		goto on_error;
 	}
--- a/libgit2/src/util/filebuf.h
+++ b/libgit2/src/util/filebuf.h
@@ -52,6 +52,13 @@ struct git_filebuf {
 	bool did_rename;
 	bool do_not_buffer;
 	bool do_fsync;
+	/*
+	 * Simple Git Desktop: put a lock file in place with one rename, as Git
+	 * does, not with a link and an unlink (README.md, patch 28). A file
+	 * that's committed at another name (an object, a pack's index) keeps
+	 * p_rename.
+	 */
+	bool plain_rename;
 	int last_error;
 };
 
```

### 29. fetch.c, refdb_fs.c and util/futils.c (many new references)

Three things upstream did once for every reference of a fetch:

- `mark_local` looked for each object a remote reference names, and for every one that is missing it read the folder of the packs
  again. Now only the first missing one does.
- `refdb_fs_backend__write_tail` read the old value of a reference to see whether it changes, and `reflog_append` read it once more. It is handed over now.
- `git_futils_creat_locked_withpath` looked at the folder of a lock before it made the lock. Now it does so only when the lock cannot be made.

What is written is the same. Tests: `native_clone_shape`, `native_fetch_differences`; what it saves:
`native_network_costs` (`a_fetch_of_many_new_references`).

```diff
--- a/libgit2/src/libgit2/fetch.c
+++ b/libgit2/src/libgit2/fetch.c
@@ -54,6 +54,7 @@ static int mark_local(git_remote *remote)
 	git_remote_head *head;
 	git_odb *odb;
 	size_t i;
+	bool refreshed = false;
 
 	if (git_repository_odb__weakptr(&odb, remote->repo) < 0)
 		return -1;
@@ -63,11 +64,20 @@ static int mark_local(git_remote *remote)
 		   However if we are unshallowing or changing history
 		   depth, we need to ask for it even though the head
 		   exists locally. */
+		/*
+		 * Simple Git Desktop: the first object that is missing makes
+		 * the object store look for new packs, as before. The others
+		 * do not look again: upstream read the folder of the packs
+		 * once for every reference a clone or a fetch is new to.
+		 */
 		if (remote->nego.depth == GIT_FETCH_DEPTH_FULL &&
-		    git_odb_exists(odb, &head->oid))
+		    git_odb_exists_ext(odb, &head->oid,
+			refreshed ? GIT_ODB_LOOKUP_NO_REFRESH : 0)) {
 			head->local = 1;
-		else
+		} else {
 			remote->need_pack = 1;
+			refreshed = true;
+		}
 	}
 
 	return 0;
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -1599,8 +1599,14 @@ cleanup:
 
 static int reflog_append(refdb_fs_backend *backend, const git_reference *ref, const git_oid *old, const git_oid *new, const git_signature *author, const char *message);
 
+/*
+ * Simple Git Desktop: `found` (may be NULL) gets what the reference is, when it
+ * is a direct one, and is cleared when there is none. It's left alone when it
+ * is symbolic (README.md, patch 29).
+ */
 static int cmp_old_ref(int *cmp, git_refdb_backend *backend, const char *name,
-	const git_oid *old_id, const char *old_target)
+	const git_oid *old_id, const char *old_target,
+	git_oid *found, bool *has_found)
 {
 	int error = 0;
 	git_reference *old_ref = NULL;
@@ -1611,11 +1617,22 @@ static int cmp_old_ref(int *cmp, git_refdb_backend *backend, const char *name,
 		return 0;
 
 	if ((error = refdb_fs_backend__lookup(&old_ref, backend, name)) < 0) {
+		if (error == GIT_ENOTFOUND && found) {
+			refdb_fs_backend *fs = GIT_CONTAINER_OF(backend, refdb_fs_backend, parent);
+
+			git_oid_clear(found, fs->oid_type);
+			*has_found = true;
+		}
 		if (error == GIT_ENOTFOUND && old_id && git_oid_is_zero(old_id))
 			return 0;
 		goto out;
 	}
 
+	if (found && old_ref->type == GIT_REFERENCE_DIRECT) {
+		git_oid_cpy(found, &old_ref->target.oid);
+		*has_found = true;
+	}
+
 	/* If the types don't match, there's no way the values do */
 	if (old_id && old_ref->type != GIT_REFERENCE_DIRECT) {
 		*cmp = -1;
@@ -1718,8 +1735,10 @@ static int refdb_fs_backend__write_tail(
 	int error = 0, cmp = 0, should_write;
 	const char *new_target = NULL;
 	const git_oid *new_id = NULL;
+	git_oid was = GIT_OID_NONE;
+	bool has_was = false;
 
-	if ((error = cmp_old_ref(&cmp, _backend, ref->name, old_id, old_target)) < 0)
+	if ((error = cmp_old_ref(&cmp, _backend, ref->name, old_id, old_target, NULL, NULL)) < 0)
 		goto on_error;
 
 	if (cmp) {
@@ -1733,7 +1752,7 @@ static int refdb_fs_backend__write_tail(
 	else
 		new_id = &ref->target.oid;
 
-	error = cmp_old_ref(&cmp, _backend, ref->name, new_id, new_target);
+	error = cmp_old_ref(&cmp, _backend, ref->name, new_id, new_target, &was, &has_was);
 	if (error < 0 && error != GIT_ENOTFOUND)
 		goto on_error;
 
@@ -1751,7 +1770,9 @@ static int refdb_fs_backend__write_tail(
 			goto on_error;
 
 		if (should_write &&
-		    (error = reflog_append(backend, ref, NULL, NULL, who, message)) < 0)
+		    (error = reflog_append(backend, ref,
+			(has_was && ref->type == GIT_REFERENCE_DIRECT) ? &was : NULL,
+			NULL, who, message)) < 0)
 			goto on_error;
 
 		/* Simple Git Desktop: also when the branch has no log (README.md, patch 19) */
@@ -1871,7 +1892,7 @@ static int refdb_fs_backend__delete_tail(
 	int error = 0, cmp = 0;
 	bool packed_deleted = 0;
 
-	error = cmp_old_ref(&cmp, _backend, ref_name, old_id, old_target);
+	error = cmp_old_ref(&cmp, _backend, ref_name, old_id, old_target, NULL, NULL);
 	if (error < 0)
 		goto cleanup;
 
--- a/libgit2/src/util/futils.c
+++ b/libgit2/src/util/futils.c
@@ -89,6 +89,15 @@ int git_futils_creat_locked(const char *path, const mode_t mode)
 
 int git_futils_creat_locked_withpath(const char *path, const mode_t dirmode, const mode_t mode)
 {
+	/*
+	 * Simple Git Desktop: the folder is nearly always there, so look at it
+	 * only when the file can't be made (README.md, patch 29).
+	 */
+	int fd = git_futils_creat_locked(path, mode);
+
+	if (fd >= 0 || fd == GIT_ELOCKED)
+		return fd;
+
 	if (git_futils_mkpath2file(path, dirmode) < 0)
 		return -1;
 
```

### 30. streams/socket.c and socket.h, stream.h, streams/openssl.c, transports/httpclient.c and ssh_libssh2.c (Cancel ends a wait)

libgit2 asks its caller only when something has arrived. With a server that says nothing a person's Cancel had no effect until
the read timeout, two minutes. A process that waits for a server now asks a callback of the application
(`git_server_wait_set_callback`, one function for the process) before each read and write and after every 50 ms of waiting. It
is asked on the thread that waits, so the application knows which operation is meant and stops no other. A wait it ends fails
with `GIT_EUSER`, which TLS and HTTP pass on; it is no connection that the other side closed, so patch 14 does not send the
request again. The limits stay as they were.

- A name is looked up in a thread of its own, as nothing ends `getaddrinfo`. Who cancels leaves it behind; it frees what it
  has when it is done. An address in numbers needs none.
- TLS needs nothing of its own: OpenSSL reads and writes through the same socket.
- libssh2 waits by itself. It gets 50 ms as its timeout, and the call it gave up is made again, as after
  `LIBSSH2_ERROR_EAGAIN`; the limit is counted here. This holds for the handshake, the sign-in, the channel and the transfer.
  What libssh2 says to an SSH agent is not covered.
- Without a callback everything waits as before. WinHTTP (http and https on Windows) is patch 44.

Tests: `cargo test -p sgd_core --test native_cancel_waits --test native_silent_server`, with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

```diff
--- a/libgit2/src/libgit2/stream.h
+++ b/libgit2/src/libgit2/stream.h
@@ -61,9 +61,10 @@ GIT_INLINE(int) git_stream__write_full(git_stream *st, const char *data, size_t
 
 	while (total_written < len) {
 		ssize_t written = git_stream_write(st, data + total_written, len - total_written, flags);
-		/* Simple Git Desktop: a timeout stays one */
+		/* Simple Git Desktop: a timeout stays one, a cancel too */
 		if (written <= 0)
-			return written == GIT_TIMEOUT ? GIT_TIMEOUT : -1;
+			return (written == GIT_TIMEOUT || written == GIT_EUSER) ?
+				(int)written : -1;
 
 		total_written += written;
 	}
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -645,8 +645,8 @@ cleanup:
  */
 static int openssl_failed(openssl_stream *st, int ret)
 {
-	if (st->io_error == GIT_TIMEOUT)
-		return GIT_TIMEOUT;
+	if (st->io_error == GIT_TIMEOUT || st->io_error == GIT_EUSER)
+		return st->io_error;
 
 	return ssl_set_error(st->ssl, ret);
 }
--- a/libgit2/src/libgit2/streams/socket.c
+++ b/libgit2/src/libgit2/streams/socket.c
@@ -35,6 +35,30 @@
 int git_socket_stream__connect_timeout = 0;
 int git_socket_stream__timeout = 0;
 
+/* Simple Git Desktop: see socket.h, and README.md, patch 30 */
+static git_server_wait_cb server_wait_callback;
+
+void git_server_wait_set_callback(git_server_wait_cb callback)
+{
+	server_wait_callback = callback;
+}
+
+bool git_server_wait__asks(void)
+{
+	return server_wait_callback != NULL;
+}
+
+int git_server_wait__check(uint64_t waited, int limit)
+{
+	if (server_wait_callback &&
+	    server_wait_callback(GIT_SERVER_WAIT_STOP, 0)) {
+		git_error_set(GIT_ERROR_NET, "the wait for the server was cancelled");
+		return GIT_EUSER;
+	}
+
+	return (limit > 0 && waited >= (uint64_t)limit) ? GIT_TIMEOUT : 0;
+}
+
 #ifdef GIT_WIN32
 static void net_set_error(const char *str)
 {
@@ -137,8 +161,9 @@ static int connect_with_timeout(
 	socklen_t address_len,
 	int timeout)
 {
+	uint64_t start = git_time_monotonic();
 	struct pollfd fd;
-	int error;
+	int error, stop = 0;
 
 	if (timeout && (error = set_nonblocking(socket)) < 0)
 		return error;
@@ -152,10 +177,19 @@ static int connect_with_timeout(
 	fd.events = POLLOUT;
 	fd.revents = 0;
 
-	error = p_poll(&fd, 1, timeout);
+	/* Simple Git Desktop: in slices, as in `wait_for_socket` */
+	do {
+		int slice = git_server_wait__asks() ? GIT_SERVER_WAIT_SLICE : timeout;
+
+		if (timeout > 0 && slice > timeout)
+			slice = timeout;
+
+		error = p_poll(&fd, 1, slice);
+	} while (error == 0 && (stop = git_server_wait__check(
+			git_time_monotonic() - start, timeout)) == 0);
 
 	if (error == 0) {
-		return GIT_TIMEOUT;
+		return stop;
 	} else if (error != 1) {
 		return -1;
 	} else if ((fd.revents & (POLLPRI | POLLHUP | POLLERR))) {
@@ -170,19 +204,132 @@ static int connect_with_timeout(
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: a name lookup can take the system many seconds, and
+ * nothing ends it. It gets a thread of its own, which is left to itself when
+ * the wait is cancelled; whoever of the two is done last frees what they share.
+ */
+typedef struct {
+	git_thread thread;
+	git_atomic32 done, owners;
+	char *host, *port;
+	struct addrinfo hints, *info;
+	int error;
+} name_lookup;
+
+static void name_lookup_release(name_lookup *lookup)
+{
+	if (git_atomic32_dec(&lookup->owners) > 0)
+		return;
+
+	if (lookup->info)
+		p_freeaddrinfo(lookup->info);
+
+	git__free(lookup->host);
+	git__free(lookup->port);
+	git__free(lookup);
+}
+
+static void *name_lookup_run(void *payload)
+{
+	name_lookup *lookup = payload;
+
+	lookup->error = p_getaddrinfo(lookup->host, lookup->port,
+		&lookup->hints, &lookup->info);
+
+	git_atomic32_set(&lookup->done, 1);
+	name_lookup_release(lookup);
+	return NULL;
+}
+
+static void name_lookup_pause(int milliseconds)
+{
+#ifdef GIT_WIN32
+	Sleep(milliseconds);
+#else
+	struct timeval pause = { 0, milliseconds * 1000 };
+	select(0, NULL, NULL, NULL, &pause);
+#endif
+}
+
+/* As p_getaddrinfo; or GIT_EUSER in `stop`. */
+static int look_up(
+	struct addrinfo **info,
+	int *stop,
+	const char *host,
+	const char *port,
+	struct addrinfo *hints)
+{
+	struct addrinfo numeric = *hints;
+	uint64_t start = git_time_monotonic();
+	name_lookup *lookup;
+	int error;
+
+	*stop = 0;
+
+	/* An address in numbers needs no lookup. */
+	numeric.ai_flags |= AI_NUMERICHOST;
+
+	if (!git_server_wait__asks() ||
+	    p_getaddrinfo(host, port, &numeric, info) == 0 ||
+	    (lookup = git__calloc(1, sizeof(name_lookup))) == NULL)
+		return *info ? 0 : p_getaddrinfo(host, port, hints, info);
+
+	lookup->hints = *hints;
+	lookup->host = git__strdup(host);
+	lookup->port = git__strdup(port);
+	git_atomic32_set(&lookup->owners, 2);
+
+	if (!lookup->host || !lookup->port ||
+	    git_thread_create(&lookup->thread, name_lookup_run, lookup) != 0) {
+		git_atomic32_set(&lookup->owners, 1);
+		name_lookup_release(lookup);
+		return p_getaddrinfo(host, port, hints, info);
+	}
+
+	/* nobody waits for its end */
+#ifdef GIT_WIN32
+	CloseHandle(lookup->thread.thread);
+#else
+	pthread_detach(lookup->thread.thread);
+#endif
+
+	while (!git_atomic32_get(&lookup->done)) {
+		uint64_t waited = git_time_monotonic() - start;
+
+		if ((*stop = git_server_wait__check(waited, 0)) != 0) {
+			name_lookup_release(lookup);
+			return 0;
+		}
+
+		name_lookup_pause(waited < 50 ? 1 : 10);
+	}
+
+	error = lookup->error;
+	*info = lookup->info;
+	lookup->info = NULL;
+	name_lookup_release(lookup);
+	return error;
+}
+
 static int socket_connect(git_stream *stream)
 {
 	git_socket_stream *st = (git_socket_stream *) stream;
 	GIT_SOCKET s = INVALID_SOCKET;
 	struct addrinfo *info = NULL, *p;
 	struct addrinfo hints;
-	int error;
+	int error, stop;
 
 	memset(&hints, 0x0, sizeof(struct addrinfo));
 	hints.ai_socktype = SOCK_STREAM;
 	hints.ai_family = AF_UNSPEC;
 
-	if ((error = p_getaddrinfo(st->host, st->port, &hints, &info)) != 0) {
+	error = look_up(&info, &stop, st->host, st->port, &hints);
+
+	if (stop)
+		return stop;
+
+	if (error != 0) {
 		git_error_set(GIT_ERROR_NET,
 			   "failed to resolve address for %s: %s",
 			   st->host, p_gai_strerror(error));
@@ -246,12 +393,15 @@ static int socket_connect(git_stream *stream)
 		close_socket(s);
 		s = INVALID_SOCKET;
 
-		if (error == GIT_TIMEOUT)
+		if (error == GIT_TIMEOUT || error == GIT_EUSER)
 			break;
 	}
 
 	/* Oops, we couldn't connect to any address */
 	if (s == INVALID_SOCKET) {
+		if (error == GIT_EUSER)
+			goto done;
+
 		if (error == GIT_TIMEOUT)
 			git_error_set(GIT_ERROR_NET, "failed to connect to %s: Operation timed out", st->host);
 		else
@@ -272,6 +422,36 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: waits until the socket is ready for `events`: 1 when it
+ * is, GIT_TIMEOUT or GIT_EUSER when the wait is over, -1 for a failure. The
+ * wait is cut in slices, so that whoever waits can stop it.
+ */
+static int wait_for_socket(git_socket_stream *st, short events)
+{
+	uint64_t start = git_time_monotonic();
+	int limit = st->parent.timeout, slice, error;
+	struct pollfd fd;
+
+	while (true) {
+		slice = git_server_wait__asks() ? GIT_SERVER_WAIT_SLICE : limit;
+
+		if (limit > 0 && slice > limit)
+			slice = limit;
+
+		fd.fd = st->s;
+		fd.events = events;
+		fd.revents = 0;
+
+		if ((error = p_poll(&fd, 1, slice)) != 0)
+			return error;
+
+		if ((error = git_server_wait__check(
+				git_time_monotonic() - start, limit)) < 0)
+			return error;
+	}
+}
+
 static ssize_t socket_write(
 	git_stream *stream,
 	const char *data,
@@ -279,28 +459,29 @@ static ssize_t socket_write(
 	int flags)
 {
 	git_socket_stream *st = (git_socket_stream *) stream;
-	struct pollfd fd;
 	ssize_t ret;
 
 	GIT_ASSERT(flags == 0);
 	GIT_UNUSED(flags);
 
+	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
+	if (git_server_wait__check(0, 0) < 0)
+		return GIT_EUSER;
+
 	ret = p_send(st->s, data, len, 0);
 
 	if (st->parent.timeout && ret < 0 &&
 	    (errno == EAGAIN || errno != EWOULDBLOCK)) {
-		fd.fd = st->s;
-		fd.events = POLLOUT;
-		fd.revents = 0;
-
-		ret = p_poll(&fd, 1, st->parent.timeout);
+		ret = wait_for_socket(st, POLLOUT);
 
 		if (ret == 1) {
 			ret = p_send(st->s, data, len, 0);
-		} else if (ret == 0) {
+		} else if (ret == GIT_TIMEOUT) {
 			git_error_set(GIT_ERROR_NET,
 				"could not write to socket: timed out");
 			return GIT_TIMEOUT;
+		} else if (ret == GIT_EUSER) {
+			return GIT_EUSER;
 		}
 	}
 
@@ -318,25 +499,26 @@ static ssize_t socket_read(
 	size_t len)
 {
 	git_socket_stream *st = (git_socket_stream *) stream;
-	struct pollfd fd;
 	ssize_t ret;
 
+	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
+	if (git_server_wait__check(0, 0) < 0)
+		return GIT_EUSER;
+
 	ret = p_recv(st->s, data, len, 0);
 
 	if (st->parent.timeout && ret < 0 &&
 	    (errno == EAGAIN || errno != EWOULDBLOCK)) {
-		fd.fd = st->s;
-		fd.events = POLLIN;
-		fd.revents = 0;
-
-		ret = p_poll(&fd, 1, st->parent.timeout);
+		ret = wait_for_socket(st, POLLIN);
 
 		if (ret == 1) {
 			ret = p_recv(st->s, data, len, 0);
-		} else if (ret == 0) {
+		} else if (ret == GIT_TIMEOUT) {
 			git_error_set(GIT_ERROR_NET,
 				"could not read from socket: timed out");
 			return GIT_TIMEOUT;
+		} else if (ret == GIT_EUSER) {
+			return GIT_EUSER;
 		}
 	}
 
--- a/libgit2/src/libgit2/streams/socket.h
+++ b/libgit2/src/libgit2/streams/socket.h
@@ -22,4 +22,29 @@ extern int git_socket_stream_new(git_stream **out, const char *host, const char
 
 extern int git_socket_stream_global_init(void);
 
+/*
+ * Simple Git Desktop: who waits for a server is asked about it, on the thread
+ * that waits (README.md, patch 30).
+ */
+enum {
+	/* May the wait go on? Not 0: no, it ends with GIT_EUSER. */
+	GIT_SERVER_WAIT_STOP = 0
+};
+
+typedef int (*git_server_wait_cb)(int what, int value);
+
+/* For the whole process, set once before any connection. */
+GIT_EXTERN(void) git_server_wait_set_callback(git_server_wait_cb callback);
+
+/* How long one wait lasts at most (milliseconds) before it is asked again. */
+#define GIT_SERVER_WAIT_SLICE 50
+
+extern bool git_server_wait__asks(void);
+
+/*
+ * After `waited` milliseconds of silence: 0 to go on, GIT_EUSER or GIT_TIMEOUT
+ * to stop. (`limit` 0: none.)
+ */
+extern int git_server_wait__check(uint64_t waited, int limit);
+
 #endif
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -458,7 +458,8 @@ GIT_INLINE(int) stream_write(
  */
 static void connection_failed(git_http_client *client, int error)
 {
-	if (client->reused && !client->answered && error != GIT_TIMEOUT)
+	if (client->reused && !client->answered &&
+	    error != GIT_TIMEOUT && error != GIT_EUSER)
 		client->was_closed = 1;
 }
 
--- a/libgit2/src/libgit2/transports/ssh_libssh2.c
+++ b/libgit2/src/libgit2/transports/ssh_libssh2.c
@@ -57,6 +57,29 @@ static void ssh_error(LIBSSH2_SESSION *session, const char *errmsg)
 	git_error_set(GIT_ERROR_SSH, "%s: %s", errmsg, ssherr);
 }
 
+/*
+ * Simple Git Desktop: `rc` is what a call of libssh2 returned. When it only gave
+ * up waiting (it waits for one slice, see `_git_ssh_session_create`), the same
+ * call goes on where it stopped, as after LIBSSH2_ERROR_EAGAIN. 0 to call again,
+ * GIT_EUSER or GIT_TIMEOUT when the wait is over, 1 for any other result.
+ * See README.md, patch 30.
+ */
+static int wait_again(LIBSSH2_SESSION *session, ssize_t rc, uint64_t start)
+{
+	int error;
+
+	if (rc != LIBSSH2_ERROR_TIMEOUT || !git_server_wait__asks())
+		return 1;
+
+	error = git_server_wait__check(git_time_monotonic() - start,
+		git_socket_stream__timeout);
+
+	if (error == GIT_TIMEOUT)
+		ssh_error(session, "SSH server did not answer: timed out");
+
+	return error;
+}
+
 /*
  * Create a git protocol request.
  *
@@ -89,14 +112,24 @@ static int gen_proto(git_str *request, const char *cmd, git_net_url *url)
 
 static int send_command(ssh_stream *s)
 {
-	int error;
+	uint64_t start = git_time_monotonic();
+	int error, stop = 0;
 	git_str request = GIT_STR_INIT;
 
 	error = gen_proto(&request, s->cmd, &s->url);
 	if (error < 0)
 		goto cleanup;
 
-	error = libssh2_channel_exec(s->channel, request.ptr);
+	do {
+		error = libssh2_channel_exec(s->channel, request.ptr);
+	} while (error < LIBSSH2_ERROR_NONE &&
+		 (stop = wait_again(s->session, error, start)) == 0);
+
+	if (stop < 0) {
+		error = stop;
+		goto cleanup;
+	}
+
 	if (error < LIBSSH2_ERROR_NONE) {
 		ssh_error(s->session, "SSH could not execute request");
 		goto cleanup;
@@ -116,14 +149,29 @@ static int ssh_stream_read(
 	size_t *bytes_read)
 {
 	ssh_stream *s = GIT_CONTAINER_OF(stream, ssh_stream, parent);
+	uint64_t start;
+	int error = 0;
 	ssize_t rc;
 
 	*bytes_read = 0;
 
-	if (!s->sent_command && send_command(s) < 0)
-		return -1;
+	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
+	if (git_server_wait__check(0, 0) < 0)
+		return GIT_EUSER;
+
+	if (!s->sent_command && (error = send_command(s)) < 0)
+		return (error == GIT_TIMEOUT || error == GIT_EUSER) ? error : -1;
+
+	start = git_time_monotonic();
+
+	do {
+		rc = libssh2_channel_read(s->channel, buffer, buf_size);
+	} while (rc < LIBSSH2_ERROR_NONE && (error = wait_again(s->session, rc, start)) == 0);
+
+	if (rc < LIBSSH2_ERROR_NONE) {
+		if (error < 0)
+			return error;
 
-	if ((rc = libssh2_channel_read(s->channel, buffer, buf_size)) < LIBSSH2_ERROR_NONE) {
 		ssh_error(s->session, "SSH could not read data");
 		return -1;
 	}
@@ -134,10 +182,18 @@ static int ssh_stream_read(
 	 * stderr.
 	 */
 	if (rc == 0) {
-		if ((rc = libssh2_channel_read_stderr(s->channel, buffer, buf_size)) > 0) {
+		do {
+			rc = libssh2_channel_read_stderr(s->channel, buffer, buf_size);
+		} while (rc < LIBSSH2_ERROR_NONE &&
+			 (error = wait_again(s->session, rc, start)) == 0);
+
+		if (rc > 0) {
 			git_error_set(GIT_ERROR_SSH, "%*s", (int)rc, buffer);
 			return GIT_EEOF;
 		} else if (rc < LIBSSH2_ERROR_NONE) {
+			if (error < 0)
+				return error;
+
 			ssh_error(s->session, "SSH could not read stderr");
 			return -1;
 		}
@@ -156,20 +212,38 @@ static int ssh_stream_write(
 	ssh_stream *s = GIT_CONTAINER_OF(stream, ssh_stream, parent);
 	size_t off = 0;
 	ssize_t ret = 0;
+	uint64_t start;
+	int error = 0;
 
-	if (!s->sent_command && send_command(s) < 0)
-		return -1;
+	/* Simple Git Desktop: a transfer that never has to wait is asked, too */
+	if (git_server_wait__check(0, 0) < 0)
+		return GIT_EUSER;
+
+	if (!s->sent_command && (error = send_command(s)) < 0)
+		return (error == GIT_TIMEOUT || error == GIT_EUSER) ? error : -1;
+
+	start = git_time_monotonic();
 
 	do {
 		ret = libssh2_channel_write(s->channel, buffer + off, len - off);
+
+		if (ret < 0 && (error = wait_again(s->session, ret, start)) == 0) {
+			ret = 0;
+			continue;
+		}
+
 		if (ret < 0)
 			break;
 
 		off += ret;
+		start = git_time_monotonic();
 
 	} while (off < len);
 
 	if (ret < 0) {
+		if (error < 0)
+			return error;
+
 		ssh_error(s->session, "SSH could not write data");
 		return -1;
 	}
@@ -188,6 +262,10 @@ static void ssh_stream_free(git_smart_subtransport_stream *stream)
 	t = OWNING_SUBTRANSPORT(s);
 	t->current_stream = NULL;
 
+	/* Simple Git Desktop: after a cancel nobody waits for a goodbye */
+	if (s->session && git_server_wait__check(0, 0) == GIT_EUSER)
+		libssh2_session_set_timeout(s->session, 1);
+
 	if (s->channel) {
 		libssh2_channel_close(s->channel);
 		libssh2_channel_free(s->channel);
@@ -234,7 +312,8 @@ static int ssh_stream_alloc(
 }
 
 static int ssh_agent_auth(LIBSSH2_SESSION *session, git_credential_ssh_key *c) {
-	int rc = LIBSSH2_ERROR_NONE;
+	uint64_t start = git_time_monotonic();
+	int rc = LIBSSH2_ERROR_NONE, stop;
 
 	struct libssh2_agent_publickey *curr, *prev = NULL;
 	/* Simple Git Desktop: with a public key in the credential only the agent key with the same blob is offered */
@@ -311,11 +390,17 @@ static int ssh_agent_auth(LIBSSH2_SESSION *session, git_credential_ssh_key *c) {
 		}
 
 		matched = 1;
-		rc = libssh2_agent_userauth(agent, c->username, curr);
+		do {
+			rc = libssh2_agent_userauth(agent, c->username, curr);
+		} while ((stop = wait_again(session, rc, start)) == 0);
 
 		if (rc == 0)
 			break;
 
+		/* the caller asks once more, and gets the same answer */
+		if (stop < 0)
+			goto shutdown;
+
 		prev = curr;
 	}
 
@@ -335,7 +420,8 @@ static int _git_ssh_authenticate_session(
 	LIBSSH2_SESSION *session,
 	git_credential *cred)
 {
-	int rc;
+	uint64_t start = git_time_monotonic();
+	int rc, error = 1;
 
 	do {
 		git_error_clear();
@@ -408,7 +494,11 @@ static int _git_ssh_authenticate_session(
 		default:
 			rc = LIBSSH2_ERROR_AUTHENTICATION_FAILED;
 		}
-	} while (LIBSSH2_ERROR_EAGAIN == rc);
+	} while (LIBSSH2_ERROR_EAGAIN == rc ||
+		 (error = wait_again(session, rc, start)) == 0);
+
+	if (error < 0)
+		return error;
 
 	if (rc == LIBSSH2_ERROR_PASSWORD_EXPIRED ||
 		rc == LIBSSH2_ERROR_AUTHENTICATION_FAILED ||
@@ -579,7 +669,8 @@ static int _git_ssh_session_create(
 	LIBSSH2_SESSION *s;
 	LIBSSH2_KNOWNHOSTS *known_hosts;
 	git_str prefs = GIT_STR_INIT;
-	int rc = 0;
+	uint64_t start;
+	int rc = 0, error = -1;
 
 	GIT_ASSERT_ARG(session);
 	GIT_ASSERT_ARG(hosts);
@@ -590,7 +681,10 @@ static int _git_ssh_session_create(
 		return -1;
 	}
 
-	if (git_socket_stream__timeout > 0) {
+	/* Simple Git Desktop: `wait_again` decides after each slice */
+	if (git_server_wait__asks()) {
+		libssh2_session_set_timeout(s, GIT_SERVER_WAIT_SLICE);
+	} else if (git_socket_stream__timeout > 0) {
 		libssh2_session_set_timeout(s, git_socket_stream__timeout);
 	}
 
@@ -612,9 +706,17 @@ static int _git_ssh_session_create(
 	}
 	git_str_dispose(&prefs);
 
+	start = git_time_monotonic();
+
 	do {
 		rc = libssh2_session_handshake(s, socket->s);
-	} while (LIBSSH2_ERROR_EAGAIN == rc);
+	} while (LIBSSH2_ERROR_EAGAIN == rc ||
+		 (error = wait_again(s, rc, start)) == 0);
+
+	if (error < 0)
+		goto on_error;
+
+	error = -1;
 
 	if (rc != LIBSSH2_ERROR_NONE) {
 		ssh_error(s, "failed to start SSH session");
@@ -631,7 +733,7 @@ static int _git_ssh_session_create(
 on_error:
 	libssh2_knownhost_free(known_hosts);
 	libssh2_session_free(s);
-	return -1;
+	return error;
 }
 
 
@@ -819,7 +921,8 @@ static int _git_ssh_setup_conn(
 	const char *cmd,
 	git_smart_subtransport_stream **stream)
 {
-	int auth_methods, error = 0, port;
+	int auth_methods, error = 0, stop = 1, port;
+	uint64_t start;
 	ssh_stream *s;
 	git_credential *cred = NULL;
 	LIBSSH2_SESSION *session=NULL;
@@ -924,7 +1027,18 @@ static int _git_ssh_setup_conn(
 	if (error < 0)
 		goto done;
 
-	channel = libssh2_channel_open_session(session);
+	start = git_time_monotonic();
+
+	do {
+		channel = libssh2_channel_open_session(session);
+	} while (!channel && (stop = wait_again(session,
+			libssh2_session_last_errno(session), start)) == 0);
+
+	if (!channel && stop < 0) {
+		error = stop;
+		goto done;
+	}
+
 	if (!channel) {
 		error = -1;
 		ssh_error(session, "Failed to open SSH channel");
@@ -1061,11 +1175,19 @@ static void _ssh_free(git_smart_subtransport *subtransport)
 static int list_auth_methods(int *out, LIBSSH2_SESSION *session, const char *username)
 {
 	const char *list, *ptr;
+	uint64_t start = git_time_monotonic();
+	int stop = 1;
 
 	*out = 0;
 
-	list = libssh2_userauth_list(session, username,
+	do {
+		list = libssh2_userauth_list(session, username,
 			(unsigned int)strlen(username));
+	} while (list == NULL && (stop = wait_again(session,
+			libssh2_session_last_errno(session), start)) == 0);
+
+	if (list == NULL && stop < 0)
+		return stop;
 
 	/* either error, or the remote accepts NONE auth, which is bizarre, let's punt */
 	if (list == NULL && !libssh2_userauth_authenticated(session)) {
```

### 34. posix.h and posix.c, filebuf.h and filebuf.c, odb_loose.c, indexer.c, refdb_fs.c, index.c (what is flushed, and how)

libgit2 flushes nothing to the disk, or, with `GIT_OPT_ENABLE_FSYNC_GITDIR`, everything: each object, reference and reflog and
the folder of each, besides the packs. That switch is the process's, so two writes at once cannot differ, and it knows
nothing of `core.fsync` and `core.fsyncMethod`. Git flushes a pack and its index by default, loose objects on Windows too, and
the rest when it is asked to.

`p_fsync_set_policy` takes two functions of the application. The first is asked for each file that libgit2 is about to
write, with its kind (a loose object, a pack or its index, a reference or packed-refs, a reflog, an index), and answers
whether to flush the file, whether to flush its folder, and whether handing the file to the drive is enough. The second
one flushes an open file. Both may be called on any thread. Without them libgit2 does what it always did. An index was
never flushed; it is when the application says so, before it is renamed into its place.

The engine's rules are in `sgd_core/src/native_write/flush.rs`.

Tests: `cargo test -p sgd_core --test native_pack_flush --test native_flush_rules`.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 9f1105d4..8cd80bc1 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -4030,6 +4030,9 @@ int git_indexwriter_init(
 		return error;
 	}
 
+	/* Simple Git Desktop: README.md, patch 34 */
+	writer->file.fsync_how = p_fsync_wanted(P_FSYNC_INDEX, 0);
+
 	writer->should_write = 1;
 
 	return 0;
diff --git a/libgit2/src/libgit2/indexer.c b/libgit2/src/libgit2/indexer.c
index 902bdf60..81aba404 100644
--- a/libgit2/src/libgit2/indexer.c
+++ b/libgit2/src/libgit2/indexer.c
@@ -43,8 +43,8 @@ struct git_indexer {
 		pack_committed :1,
 		have_stream :1,
 		have_delta :1,
-		do_fsync :1,
 		do_verify :1;
+	int fsync_how; /* Simple Git Desktop: README.md, patch 34 */
 	git_oid_t oid_type;
 	struct git_pack_header hdr;
 	struct git_pack_file *pack;
@@ -196,8 +196,8 @@ static int indexer_new(
 
 	idx->do_verify = opts.verify;
 
-	if (git_repository__fsync_gitdir)
-		idx->do_fsync = 1;
+	idx->fsync_how = p_fsync_wanted(P_FSYNC_PACK,
+		git_repository__fsync_gitdir ? P_FSYNC_HOW_LIBGIT2 : 0);
 
 	error = git_str_joinpath(&path, prefix, suff);
 	if (error < 0)
@@ -253,7 +253,7 @@ int git_indexer_new(
 
 void git_indexer__set_fsync(git_indexer *idx, int do_fsync)
 {
-	idx->do_fsync = !!do_fsync;
+	idx->fsync_how = p_fsync_wanted(P_FSYNC_PACK, do_fsync ? P_FSYNC_HOW_LIBGIT2 : 0);
 }
 
 /* Try to store the delta so we can try to resolve it later */
@@ -1324,10 +1324,9 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 	if (git_str_oom(&filename))
 		return -1;
 
-	if (git_filebuf_open(&index_file, filename.ptr,
-		filebuf_hash | (idx->do_fsync ? GIT_FILEBUF_FSYNC : 0),
-		idx->mode) < 0)
+	if (git_filebuf_open(&index_file, filename.ptr, filebuf_hash, idx->mode) < 0)
 		goto on_error;
+	index_file.fsync_how = idx->fsync_how;
 
 	/* Write out the header */
 	hdr.idx_signature = htonl(PACK_IDX_SIGNATURE);
@@ -1410,7 +1409,8 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 	}
 #endif
 
-	if (idx->do_fsync && p_fsync(idx->pack->mwf.fd) < 0) {
+	if ((idx->fsync_how & P_FSYNC_HOW_FILE) &&
+	    p_fsync_how(idx->pack->mwf.fd, idx->fsync_how) < 0) {
 		git_error_set(GIT_ERROR_OS, "failed to fsync packfile");
 		goto on_error;
 	}
@@ -1431,7 +1431,7 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 		goto on_error;
 
 	/* And fsync the parent directory if we're asked to. */
-	if (idx->do_fsync &&
+	if ((idx->fsync_how & P_FSYNC_HOW_FOLDER) &&
 		git_futils_fsync_parent(git_str_cstr(&filename)) < 0)
 		goto on_error;
 
diff --git a/libgit2/src/libgit2/odb_loose.c b/libgit2/src/libgit2/odb_loose.c
index 9ea2f937..7bad56c1 100644
--- a/libgit2/src/libgit2/odb_loose.c
+++ b/libgit2/src/libgit2/odb_loose.c
@@ -864,13 +864,23 @@ static int filebuf_flags(loose_backend *backend)
 	int flags = GIT_FILEBUF_TEMPORARY |
 		(backend->options.compression_level << GIT_FILEBUF_DEFLATE_SHIFT);
 
-	if ((backend->options.flags & GIT_ODB_BACKEND_LOOSE_FSYNC) ||
-	    git_repository__fsync_gitdir)
-		flags |= GIT_FILEBUF_FSYNC;
-
 	return flags;
 }
 
+/* Simple Git Desktop: README.md, patch 34 */
+static int filebuf_open(git_filebuf *file, const char *path, loose_backend *backend)
+{
+	int libgit2 = (backend->options.flags & GIT_ODB_BACKEND_LOOSE_FSYNC) ||
+		git_repository__fsync_gitdir ? P_FSYNC_HOW_LIBGIT2 : 0;
+
+	if (git_filebuf_open(file, path, filebuf_flags(backend),
+			backend->options.file_mode) < 0)
+		return -1;
+
+	file->fsync_how = p_fsync_wanted(P_FSYNC_OBJECT, libgit2);
+	return 0;
+}
+
 static int loose_backend__writestream(git_odb_stream **stream_out, git_odb_backend *_backend, git_object_size_t length, git_object_t type)
 {
 	loose_backend *backend;
@@ -900,8 +910,7 @@ static int loose_backend__writestream(git_odb_stream **stream_out, git_odb_backe
 	stream->stream.mode = GIT_STREAM_WRONLY;
 
 	if (git_str_joinpath(&tmp_path, backend->objects_dir, "tmp_object") < 0 ||
-		git_filebuf_open(&stream->fbuf, tmp_path.ptr, filebuf_flags(backend),
-			backend->options.file_mode) < 0 ||
+		filebuf_open(&stream->fbuf, tmp_path.ptr, backend) < 0 ||
 		stream->stream.write((git_odb_stream *)stream, hdr, hdrlen) < 0)
 	{
 		git_filebuf_cleanup(&stream->fbuf);
@@ -1122,8 +1131,7 @@ static int loose_backend__write(git_odb_backend *_backend, const git_oid *oid, c
 		goto cleanup;
 
 	if (git_str_joinpath(&final_path, backend->objects_dir, "tmp_object") < 0 ||
-		git_filebuf_open(&fbuf, final_path.ptr, filebuf_flags(backend),
-			backend->options.file_mode) < 0)
+		filebuf_open(&fbuf, final_path.ptr, backend) < 0)
 	{
 		error = -1;
 		goto cleanup;
diff --git a/libgit2/src/libgit2/refdb_fs.c b/libgit2/src/libgit2/refdb_fs.c
index e728838c..aaceb455 100644
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -315,15 +315,16 @@ static uint32_t refdb_fs_get_direach_flags(refdb_fs_backend *backend)
 	return flags;
 }
 
-static bool refdb_fs_should_fsync(refdb_fs_backend *backend)
+/* The P_FSYNC_HOW bits for this kind of file (README.md, patch 34) */
+static int refdb_fs_fsync_how(refdb_fs_backend *backend, int kind)
 {
 	int t;
 
 	if ((!git_repository__configmap_lookup(&t, backend->repo, GIT_CONFIGMAP_FSYNCOBJECTFILES) && t) ||
 	     git_repository__fsync_gitdir)
-		return true;
+		return p_fsync_wanted(kind, P_FSYNC_HOW_LIBGIT2);
 
-	return false;
+	return p_fsync_wanted(kind, 0);
 }
 
 static int _dirent_loose_load(void *payload, git_str *full_path)
@@ -1261,10 +1262,9 @@ static int loose_lock(git_filebuf *file, refdb_fs_backend *backend, const char *
 		return error;
 
 	filebuf_flags = GIT_FILEBUF_CREATE_LEADING_DIRS;
-	if (refdb_fs_should_fsync(backend))
-		filebuf_flags |= GIT_FILEBUF_FSYNC;
-
 	error = git_filebuf_open(file, ref_path.ptr, filebuf_flags, GIT_REFS_FILE_MODE);
+	if (!error)
+		file->fsync_how = refdb_fs_fsync_how(backend, P_FSYNC_REFERENCE);
 
 	if (error == GIT_EDIRECTORY)
 		git_error_set(GIT_ERROR_REFERENCE, "cannot lock ref '%s', there are refs beneath that folder", name);
@@ -1517,12 +1517,10 @@ static int packed_write(refdb_fs_backend *backend)
 	if ((error = git_sortedcache_wlock(refcache)) < 0)
 		return error;
 
-	if (refdb_fs_should_fsync(backend))
-		open_flags = GIT_FILEBUF_FSYNC;
-
 	/* Open the file! */
 	if ((error = git_filebuf_open(&pack_file, git_sortedcache_path(refcache), open_flags, GIT_PACKEDREFS_FILE_MODE)) < 0)
 		goto fail;
+	pack_file.fsync_how = refdb_fs_fsync_how(backend, P_FSYNC_REFERENCE);
 
 	/* Packfiles have a header... apparently
 	 * This is in fact not required, but we might as well print it
@@ -2471,7 +2469,7 @@ static int reflog_append(
 
 	open_flags = O_WRONLY | O_CREAT | O_APPEND;
 
-	if (refdb_fs_should_fsync(backend))
+	if (refdb_fs_fsync_how(backend, P_FSYNC_REFLOG))
 		open_flags |= O_FSYNC;
 
 	error = git_futils_writebuffer(&buf, git_str_cstr(&path), open_flags, GIT_REFLOG_FILE_MODE);
diff --git a/libgit2/src/util/filebuf.c b/libgit2/src/util/filebuf.c
index 10e1b4df..77632baf 100644
--- a/libgit2/src/util/filebuf.c
+++ b/libgit2/src/util/filebuf.c
@@ -288,7 +288,7 @@ int git_filebuf_open_withsize(git_filebuf *file, const char *path, int flags, mo
 		file->do_not_buffer = true;
 
 	if (flags & GIT_FILEBUF_FSYNC)
-		file->do_fsync = true;
+		file->fsync_how = P_FSYNC_HOW_LIBGIT2;
 
 	file->buf_size = size;
 	file->buf_pos = 0;
@@ -434,7 +434,7 @@ int git_filebuf_commit(git_filebuf *file)
 
 	file->fd_is_open = false;
 
-	if (file->do_fsync && p_fsync(file->fd) < 0) {
+	if ((file->fsync_how & P_FSYNC_HOW_FILE) && p_fsync_how(file->fd, file->fsync_how) < 0) {
 		git_error_set(GIT_ERROR_OS, "failed to fsync '%s'", file->path_lock);
 		goto on_error;
 	}
@@ -459,7 +459,7 @@ int git_filebuf_commit(git_filebuf *file)
 		goto on_error;
 	}
 
-	if (file->do_fsync && git_futils_fsync_parent(file->path_original) < 0)
+	if ((file->fsync_how & P_FSYNC_HOW_FOLDER) && git_futils_fsync_parent(file->path_original) < 0)
 		goto on_error;
 
 	file->did_rename = true;
diff --git a/libgit2/src/util/filebuf.h b/libgit2/src/util/filebuf.h
index 93f7d5f8..2df3191e 100644
--- a/libgit2/src/util/filebuf.h
+++ b/libgit2/src/util/filebuf.h
@@ -51,7 +51,8 @@ struct git_filebuf {
 	bool created_lock;
 	bool did_rename;
 	bool do_not_buffer;
-	bool do_fsync;
+	/* Simple Git Desktop: P_FSYNC_HOW bits (README.md, patch 34) */
+	int fsync_how;
 	/*
 	 * Simple Git Desktop: put a lock file in place with one rename, as Git
 	 * does, not with a link and an unlink (README.md, patch 28). A file
diff --git a/libgit2/src/util/posix.c b/libgit2/src/util/posix.c
index cfc0e075..b9593751 100644
--- a/libgit2/src/util/posix.c
+++ b/libgit2/src/util/posix.c
@@ -13,6 +13,34 @@
 
 size_t p_fsync__cnt = 0;
 
+/* Simple Git Desktop: README.md, patch 34 */
+static p_fsync_wanted_fn fsync_wanted = NULL;
+static p_fsync_flush_fn fsync_flush = NULL;
+
+void p_fsync_set_policy(p_fsync_wanted_fn wanted, p_fsync_flush_fn flush)
+{
+	fsync_flush = flush;
+	fsync_wanted = wanted;
+}
+
+int p_fsync_wanted(int kind, int otherwise)
+{
+	return fsync_wanted ? fsync_wanted(kind) : otherwise;
+}
+
+int p_fsync_how(int fd, int how)
+{
+	if (!fsync_flush)
+		return p_fsync(fd);
+
+	p_fsync__cnt++;
+#ifdef GIT_WIN32
+	return fsync_flush((intptr_t)_get_osfhandle(fd), how);
+#else
+	return fsync_flush((intptr_t)fd, how);
+#endif
+}
+
 #ifndef GIT_WIN32
 
 #ifdef NO_ADDRINFO
diff --git a/libgit2/src/util/posix.h b/libgit2/src/util/posix.h
index 74707453..b81053f8 100644
--- a/libgit2/src/util/posix.h
+++ b/libgit2/src/util/posix.h
@@ -148,6 +148,34 @@ extern int git__mmap_alignment(size_t *page_size);
  */
 extern size_t p_fsync__cnt;
 
+/*
+ * Simple Git Desktop (README.md, patch 34): which files are flushed to the
+ * disk, and how, is the application's to say, for each file. `wanted` gets
+ * the kind of file and answers with the P_FSYNC_HOW bits (0: not at all),
+ * `flush` flushes one open file. Without them libgit2 does what it always
+ * did.
+ */
+#define P_FSYNC_OBJECT    1 /* a loose object */
+#define P_FSYNC_PACK      2 /* a pack and its index */
+#define P_FSYNC_REFERENCE 3 /* a loose reference, packed-refs */
+#define P_FSYNC_REFLOG    4
+#define P_FSYNC_INDEX     5
+
+#define P_FSYNC_HOW_FILE     (1 << 0) /* the file */
+#define P_FSYNC_HOW_FOLDER   (1 << 1) /* the folder it is renamed into */
+#define P_FSYNC_HOW_WRITEOUT (1 << 2) /* with FILE: only handed to the drive */
+#define P_FSYNC_HOW_LIBGIT2  (P_FSYNC_HOW_FILE | P_FSYNC_HOW_FOLDER)
+
+typedef int (*p_fsync_wanted_fn)(int kind);
+typedef int (*p_fsync_flush_fn)(intptr_t file, int how);
+
+GIT_EXTERN(void) p_fsync_set_policy(p_fsync_wanted_fn wanted, p_fsync_flush_fn flush);
+
+/* What the application says for this kind; `otherwise` when it says nothing. */
+extern int p_fsync_wanted(int kind, int otherwise);
+/* 0, or -1 with errno set. */
+extern int p_fsync_how(int fd, int how);
+
 /**
  * Platform-dependent methods
  */
```

### 33. pack-objects.c (Cancel while a pack is made)

Patch 30 asks the application while a connection waits. Before a push sends its first byte libgit2 counts the objects and
searches for deltas, which takes seconds to minutes for a large push, and a cancel had no effect until then. The same question
(`git_server_wait__check`) is now asked for each object that is counted, before each comparison of two objects, and before each
object that is written. It is asked on the thread of the operation; a search with several threads, which the app does not use,
is not stopped.

Test: `cargo test -p sgd_core --test native_cancel_waits`, with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -17,6 +17,7 @@
 #include "util.h"
 #include "revwalk.h"
 #include "commit_list.h"
+#include "streams/socket.h"
 
 #include "git2/pack.h"
 #include "git2/commit.h"
@@ -327,6 +328,10 @@ static int write_object(
 
 	oid_size = git_oid_size(pb->oid_type);
 
+	/* Simple Git Desktop: and the writing, whoever takes the pack */
+	if ((error = git_server_wait__check(0, 0)) < 0)
+		return error;
+
 	/*
 	 * If we have a delta base, let's use the delta to save space.
 	 * Otherwise load the whole object. 'data' ends up pointing to
@@ -1033,6 +1038,10 @@ static int find_deltas(git_packbuilder *pb, git_pobject **list,
 			if (!m->object)
 				break;
 
+			/* Simple Git Desktop: and the search for deltas */
+			if ((error = git_server_wait__check(0, 0)) < 0)
+				goto on_error;
+
 			if (try_delta(pb, n, m, max_depth, &mem_usage, &ret) < 0)
 				goto on_error;
 			if (ret < 0)
@@ -1605,6 +1614,10 @@ static int retrieve_object(struct walk_object **out, git_packbuilder *pb, const
 	struct walk_object *obj;
 	int error;
 
+	/* Simple Git Desktop: a cancel ends the counting, too (each object comes by here) */
+	if ((error = git_server_wait__check(0, 0)) < 0)
+		return error;
+
 	error = git_packbuilder_walk_objectmap_get(&obj, &pb->walk_objects, id);
 
 	if (error == GIT_ENOTFOUND) {
```

### 36. tree.c (a tree never loses one of a file and a folder of one name)

(33 and 35 are other changes.) An index can hold both `h` and `h/x` when another program wrote it so. Git writes no tree
of it ("You have both h and h/x", `verify_cache` in cache-tree.c). libgit2 put both names into one table, where the
second replaced the first, and wrote a tree without the file: a commit then lost it with no word. The patch stops there
with Git's words. `crates/sgd_core/tests/native_stash_push.rs` tests it with a commit and a stash.

```diff
diff --git a/libgit2/src/libgit2/tree.c b/libgit2/src/libgit2/tree.c
index 9bfd5e19..2b3b37ec 100644
--- a/libgit2/src/libgit2/tree.c
+++ b/libgit2/src/libgit2/tree.c
@@ -606,6 +606,22 @@ static int append_entry(
 	return 0;
 }
 
+/* As Git (cache-tree.c, verify_cache): a tree cannot hold a file and a folder of one name */
+static int check_file_and_folder(
+	git_treebuilder *bld,
+	const char *dirname,
+	const char *name)
+{
+	const char *slash = *dirname ? "/" : "";
+
+	if (git_treebuilder_get(bld, name) == NULL)
+		return 0;
+
+	git_error_set(GIT_ERROR_INDEX, "You have both %s%s%s and %s%s%s/",
+		dirname, slash, name, dirname, slash, name);
+	return -1;
+}
+
 static int write_tree(
 	git_oid *oid,
 	git_repository *repo,
@@ -686,12 +702,14 @@ static int write_tree(
 				last_comp = subdir;
 			}
 
-			error = append_entry(bld, last_comp, &sub_oid, S_IFDIR, true);
+			if ((error = check_file_and_folder(bld, dirname, last_comp)) == 0)
+				error = append_entry(bld, last_comp, &sub_oid, S_IFDIR, true);
 			git__free(subdir);
 			if (error < 0)
 				goto on_error;
 		} else {
-			error = append_entry(bld, filename, &entry->id, entry->mode, true);
+			if ((error = check_file_and_folder(bld, dirname, filename)) == 0)
+				error = append_entry(bld, filename, &entry->id, entry->mode, true);
 			if (error < 0)
 				goto on_error;
 		}
```

### 38. fetch.c, repository.c and transports/local.c (the list a shallow history begins at)

`shallow` names the commits a shallow history (`git clone --depth`) begins at. Without it the history looks damaged: `git log`
and `git fsck` fail on the parents that are not there.

- After every fetch `git_fetch_download_pack` replaces the list with what the transport names. The transport for folders and
  `file://` named nothing, so a fetch deleted the list. Now, when no depth was asked for, what a transport names can only add
  to the list, and with nothing new the file is not written at all. Only an answer to a fetch with a depth, which includes
  "everything", may take entries out.
- The list is the same for all worktrees, but was read and written in a linked worktree's own folder: the server was not told
  that the repository is shallow. Now it is the common folder.
- An error of writing the list was dropped. Now the fetch ends there, before a reference moves. The list is flushed to the disk
  when packs are (patch 34), for the same reason: it has to be there before a reference names what it cuts off.
- The transport for folders walked the history with a revision walk, which knows nothing of the list: a commit from before it,
  whose child is here, counted as here and was not sent. When either side is shallow it now follows the parents each side has.
  A clone of a shallow folder takes its list over; a fetch that would cut a history off that is here is refused, as Git
  rejects those references ("shallow update not allowed").
- Git's rejected fetch leaves the objects it got. libgit2 downloads nothing for a commit that is here, and would then move the
  reference to a history without its beginning. `mark_local` now looks whether such a commit's parents are here.

Not covered: the smart transports do not read the list that a server which is shallow itself sends (a clone from it ends with
"invalid packet line", and nothing is left).

Test: `cargo test -p sgd_core --test native_shallow`.

```diff
--- a/libgit2/src/libgit2/fetch.c
+++ b/libgit2/src/libgit2/fetch.c
@@ -15,6 +15,8 @@
 
 #include "oid.h"
 #include "remote.h"
+#include "commit.h"
+#include "odb.h"
 #include "refspec.h"
 #include "pack.h"
 #include "repository.h"
@@ -49,14 +51,52 @@ static int maybe_want(git_remote *remote, git_remote_head *head, git_refspec *ta
 	return git_vector_insert(&remote->refs, head);
 }
 
+/*
+ * Whether a commit the history of a shallow remote begins at is here without
+ * its parents, and the history here does not begin there. A fetch that was
+ * rejected for that reason leaves its objects (Git's does): the commit of a
+ * reference can then be here while what it leads to is not.
+ */
+static int cut_off(bool *out, git_remote *remote, git_odb *odb)
+{
+	git_oidarray named = { NULL };
+	git_commit *commit;
+	unsigned int parent;
+	size_t i;
+	int error;
+
+	*out = false;
+
+	if ((error = remote->transport->shallow_roots(&named, remote->transport)) < 0)
+		return error;
+
+	for (i = 0; !*out && i < named.count; i++) {
+		if (!git_odb_exists_ext(odb, &named.ids[i], GIT_ODB_LOOKUP_NO_REFRESH))
+			continue;
+		/* (where the history begins here, too, it has no parents) */
+		if ((error = git_commit_lookup(&commit, remote->repo, &named.ids[i])) < 0)
+			break;
+		for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
+			if (!git_odb_exists_ext(odb, git_commit_parent_id(commit, parent),
+				GIT_ODB_LOOKUP_NO_REFRESH))
+				*out = true;
+		}
+		git_commit_free(commit);
+	}
+
+	git_oidarray_dispose(&named);
+	return error;
+}
+
 static int mark_local(git_remote *remote)
 {
 	git_remote_head *head;
 	git_odb *odb;
 	size_t i;
-	bool refreshed = false;
+	bool refreshed = false, cut = false;
 
-	if (git_repository_odb__weakptr(&odb, remote->repo) < 0)
+	if (git_repository_odb__weakptr(&odb, remote->repo) < 0 ||
+	    cut_off(&cut, remote, odb) < 0)
 		return -1;
 
 	git_vector_foreach(&remote->refs, i, head) {
@@ -70,7 +110,7 @@ static int mark_local(git_remote *remote)
 		 * do not look again: upstream read the folder of the packs
 		 * once for every reference a clone or a fetch is new to.
 		 */
-		if (remote->nego.depth == GIT_FETCH_DEPTH_FULL &&
+		if (remote->nego.depth == GIT_FETCH_DEPTH_FULL && !cut &&
 		    git_odb_exists_ext(odb, &head->oid,
 			refreshed ? GIT_ODB_LOOKUP_NO_REFRESH : 0)) {
 			head->local = 1;
@@ -213,6 +253,38 @@ int git_fetch_negotiate(git_remote *remote, const git_fetch_options *opts)
 	return error;
 }
 
+/*
+ * The commits the history begins at now. Without a depth the server was not
+ * asked to change them, so what the transport names can only add some (a
+ * clone of a shallow repository): the list of the repository stays, and its
+ * file is not even written when there is nothing new.
+ */
+static int write_shallow_roots(git_remote *remote, git_oidarray *named)
+{
+	git_array_oid_t roots = GIT_ARRAY_INIT;
+	git_oidarray all;
+	size_t i, before;
+	int error;
+
+	if (remote->nego.depth != GIT_FETCH_DEPTH_FULL)
+		return git_repository__shallow_roots_write(remote->repo, named);
+
+	if ((error = git_repository__shallow_roots(&roots.ptr, &before, remote->repo)) < 0)
+		return error;
+	roots.size = roots.asize = before;
+
+	for (i = 0; !error && i < named->count; i++)
+		error = git_oidarray__add(&roots, &named->ids[i]);
+
+	if (!error && roots.size > before) {
+		git_oidarray__from_array(&all, &roots);
+		error = git_repository__shallow_roots_write(remote->repo, &all);
+	}
+
+	git_array_clear(roots);
+	return error;
+}
+
 int git_fetch_download_pack(git_remote *remote)
 {
 	git_oidarray shallow_roots = { NULL };
@@ -226,7 +298,7 @@ int git_fetch_download_pack(git_remote *remote)
 	    (error = t->shallow_roots(&shallow_roots, t)) != 0)
 		return error;
 
-	error = git_repository__shallow_roots_write(remote->repo, &shallow_roots);
+	error = write_shallow_roots(remote, &shallow_roots);
 
 	git_oidarray_dispose(&shallow_roots);
 	return error;
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -957,7 +957,8 @@ static int load_grafts(git_repository *repo)
 
 	git_str_clear(&path);
 
-	if ((error = git_str_joinpath(&path, repo->gitdir, "shallow")) < 0 ||
+	/* (one list for all worktrees) */
+	if ((error = git_str_joinpath(&path, repo->commondir, "shallow")) < 0 ||
 	    (error = git_grafts_open_or_refresh(&repo->shallow_grafts, path.ptr, repo->oid_type)) < 0)
 		goto error;
 
@@ -3963,19 +3964,25 @@ int git_repository__shallow_roots_write(git_repository *repo, git_oidarray *root
 	filebuf_hash = git_filebuf_hash_flags(git_oid_algorithm(repo->oid_type));
 	GIT_ASSERT(filebuf_hash);
 
-	if ((error = git_str_joinpath(&path, repo->gitdir, "shallow")) < 0)
+	if ((error = git_str_joinpath(&path, repo->commondir, "shallow")) < 0)
 		goto on_error;
 
 	if ((error = git_filebuf_open(&file, git_str_cstr(&path), filebuf_hash, 0666)) < 0)
 		goto on_error;
 
+	/* on the disk before a reference names what it cuts off, as the pack is */
+	file.fsync_how = p_fsync_wanted(P_FSYNC_PACK,
+		git_repository__fsync_gitdir ? P_FSYNC_HOW_LIBGIT2 : 0);
+
 	for (i = 0; i < roots->count; i++) {
 		git_oid_tostr(oid_str, sizeof(oid_str), &roots->ids[i]);
 		git_filebuf_write(&file, oid_str, git_oid_hexsize(repo->oid_type));
 		git_filebuf_write(&file, "\n", 1);
 	}
 
-	git_filebuf_commit(&file);
+	/* (without the list the history looks damaged) */
+	if ((error = git_filebuf_commit(&file)) < 0)
+		goto on_error;
 
 	if ((error = load_grafts(repo)) < 0) {
 		error = -1;
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -16,6 +16,9 @@
 #include "push.h"
 #include "remote.h"
 #include "proxy.h"
+#include "hashmap_oid.h"
+#include "oidarray.h"
+#include "pool.h"
 
 #include "git2/types.h"
 #include "git2/net.h"
@@ -42,6 +45,8 @@ typedef struct {
 	unsigned connected : 1,
 		have_refs : 1;
 	git_oid_t oid_type;
+	/* Simple Git Desktop: README.md, patch 38 */
+	git_array_oid_t shallow_roots;
 } transport_local;
 
 static void free_head(git_remote_head *head)
@@ -202,6 +207,8 @@ static int local_connect(
 	int error;
 	transport_local *t = (transport_local *)transport;
 	const char *path;
+	git_oid *roots = NULL;
+	size_t i, roots_len = 0;
 	git_str buf = GIT_STR_INIT;
 
 	if (t->connected)
@@ -236,6 +243,16 @@ static int local_connect(
 	if (store_refs(t) < 0)
 		return -1;
 
+	/* until something is downloaded: where the history begins there */
+	git_array_clear(t->shallow_roots);
+	error = git_repository__shallow_roots(&roots, &roots_len, repo);
+	for (i = 0; !error && i < roots_len; i++)
+		error = git_oidarray__add(&t->shallow_roots, &roots[i]);
+	git__free(roots);
+
+	if (error < 0)
+		return -1;
+
 	t->connected = 1;
 
 	return 0;
@@ -325,8 +342,11 @@ static int local_shallow_roots(
 	git_oidarray *out,
 	git_transport *transport)
 {
-	GIT_UNUSED(out);
-	GIT_UNUSED(transport);
+	transport_local *t = (transport_local *)transport;
+
+	/* (the caller frees them) */
+	git_oidarray__from_array(out, &t->shallow_roots);
+	git_array_init(t->shallow_roots);
 
 	return 0;
 }
@@ -573,6 +593,256 @@ static int foreach_reference_cb(git_reference *reference, void *payload)
 	return error;
 }
 
+/*
+ * A fetch between two repositories of which one or both are shallow. The
+ * revision walk knows nothing of that: it takes every ancestor of what the
+ * receiver has for there, and does not say where the history begins.
+ */
+
+GIT_HASHSET_SETUP(oidset, const git_oid *, git_hashmap_oid_hashcode, git_oid_equal);
+
+typedef struct {
+	git_repository *from, *to;
+	git_packbuilder *pack;
+	git_pool pool;
+	/* the commits of the receiver, and the trees and blobs of those that
+	 * what is sent goes on from */
+	oidset has;
+	oidset has_objects;
+	oidset sent;
+	git_array_oid_t todo;
+} shallow_fetch;
+
+/* 1 when it is new in the set */
+static int shallow_add(shallow_fetch *f, oidset *set, const git_oid *id)
+{
+	git_oid *kept;
+
+	if (oidset_contains(set, id))
+		return 0;
+
+	kept = git_pool_malloc(&f->pool, 1);
+	GIT_ERROR_CHECK_ALLOC(kept);
+	git_oid_cpy(kept, id);
+
+	return oidset_add(set, kept) < 0 ? -1 : 1;
+}
+
+static int shallow_push(git_array_oid_t *todo, const git_oid *id)
+{
+	git_oid *next = git_array_alloc(*todo);
+	GIT_ERROR_CHECK_ALLOC(next);
+	git_oid_cpy(next, id);
+	return 0;
+}
+
+/* The tree and everything in it: into `has_objects`, or into the pack. */
+static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
+{
+	git_repository *repo = send ? f->from : f->to;
+	git_tree *tree = NULL;
+	size_t i, count;
+	int error;
+
+	if (send && oidset_contains(&f->has_objects, id))
+		return 0;
+	if ((error = shallow_add(f, send ? &f->sent : &f->has_objects, id)) <= 0)
+		return error;
+	if ((error = git_tree_lookup(&tree, repo, id)) < 0 ||
+	    (send && (error = git_packbuilder_insert(f->pack, id, NULL)) < 0))
+		goto done;
+
+	for (i = 0, count = git_tree_entrycount(tree); i < count; i++) {
+		const git_tree_entry *entry = git_tree_entry_byindex(tree, i);
+		const git_oid *entry_id = git_tree_entry_id(entry);
+
+		switch (git_tree_entry_type(entry)) {
+		case GIT_OBJECT_TREE:
+			error = shallow_tree(f, entry_id, send);
+			break;
+		case GIT_OBJECT_BLOB:
+			if (!send)
+				error = shallow_add(f, &f->has_objects, entry_id);
+			else if (!oidset_contains(&f->has_objects, entry_id) &&
+			         (error = shallow_add(f, &f->sent, entry_id)) > 0)
+				error = git_packbuilder_insert(f->pack, entry_id,
+					git_tree_entry_name(entry));
+			break;
+		default: /* a submodule's commit is not here */
+			break;
+		}
+
+		if (error < 0)
+			goto done;
+	}
+
+	error = 0;
+
+done:
+	git_tree_free(tree);
+	return error;
+}
+
+/* The commit `id` leads to; a tag on the way is sent, too. */
+static int shallow_want(shallow_fetch *f, const git_oid *id)
+{
+	git_object *object = NULL, *target = NULL;
+	int error;
+
+	if ((error = git_object_lookup(&object, f->from, id, GIT_OBJECT_ANY)) < 0)
+		return error;
+
+	while (git_object_type(object) == GIT_OBJECT_TAG) {
+		if ((error = git_packbuilder_insert(f->pack, git_object_id(object), NULL)) < 0 ||
+		    (error = git_tag_target(&target, (git_tag *)object)) < 0)
+			goto done;
+		git_object_free(object);
+		object = target;
+	}
+
+	if (git_object_type(object) == GIT_OBJECT_COMMIT)
+		error = shallow_push(&f->todo, git_object_id(object));
+	else
+		error = git_packbuilder_insert_recur(f->pack, git_object_id(object), NULL);
+
+done:
+	git_object_free(object);
+	return error;
+}
+
+static int shallow_have(git_reference *reference, void *payload)
+{
+	shallow_fetch *f = payload;
+	git_object *object = NULL;
+	int error = 0;
+
+	/* (a reference that leads to no commit has nothing to go on from) */
+	if (git_reference_type(reference) == GIT_REFERENCE_DIRECT &&
+	    git_reference_peel(&object, reference, GIT_OBJECT_COMMIT) == 0)
+		error = shallow_push(&f->todo, git_object_id(object));
+	else
+		git_error_clear();
+
+	git_object_free(object);
+	git_reference_free(reference);
+	return error;
+}
+
+static int shallow_insert(
+	transport_local *t,
+	git_repository *repo,
+	git_packbuilder *pack,
+	const git_oid *from_roots,
+	size_t from_roots_len)
+{
+	shallow_fetch f = { t->repo, repo, pack };
+	const git_fetch_negotiation *wants = &t->owner->nego;
+	git_commit *commit = NULL;
+	git_oid *next, id;
+	unsigned int parent;
+	size_t i;
+	int error;
+
+	if ((error = git_pool_init(&f.pool, sizeof(git_oid))) < 0)
+		return error;
+
+	/* what the receiver has, as far as its own list goes */
+	if ((error = git_reference_foreach(repo, shallow_have, &f)) < 0)
+		goto done;
+
+	while ((next = git_array_pop(f.todo)) != NULL) {
+		git_oid_cpy(&id, next);
+
+		if ((error = shallow_add(&f, &f.has, &id)) < 0)
+			goto done;
+		if (!error)
+			continue;
+		/* (a damaged history is not the fetch's to judge) */
+		if (git_commit_lookup(&commit, repo, &id) < 0) {
+			git_error_clear();
+			continue;
+		}
+		for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
+			if ((error = shallow_push(&f.todo, git_commit_parent_id(commit, parent))) < 0)
+				goto done;
+		}
+		git_commit_free(commit);
+		commit = NULL;
+	}
+
+	/* first the commits to send, so that what they go on from is known */
+	for (i = 0; i < wants->refs_len; i++) {
+		if (!wants->refs[i]->local &&
+		    (error = shallow_want(&f, &wants->refs[i]->oid)) < 0)
+			goto done;
+	}
+
+	for (i = 0; i < f.todo.size; i++) {
+		git_oid_cpy(&id, &f.todo.ptr[i]);
+
+		if (oidset_contains(&f.has, &id)) {
+			if ((error = git_commit_lookup(&commit, repo, &id)) < 0 ||
+			    (error = shallow_tree(&f, git_commit_tree_id(commit), false)) < 0)
+				goto done;
+		} else {
+			if ((error = shallow_add(&f, &f.sent, &id)) < 0)
+				goto done;
+			if (!error)
+				continue;
+			if ((error = git_packbuilder_insert(pack, &id, NULL)) < 0 ||
+			    (error = git_commit_lookup(&commit, t->repo, &id)) < 0)
+				goto done;
+			for (parent = 0; parent < git_commit_parentcount(commit); parent++) {
+				if ((error = shallow_push(&f.todo, git_commit_parent_id(commit, parent))) < 0)
+					goto done;
+			}
+		}
+		git_commit_free(commit);
+		commit = NULL;
+	}
+
+	for (i = 0; i < f.todo.size; i++) {
+		if (oidset_contains(&f.has, &f.todo.ptr[i]))
+			continue;
+		if ((error = git_commit_lookup(&commit, t->repo, &f.todo.ptr[i])) < 0 ||
+		    (error = shallow_tree(&f, git_commit_tree_id(commit), true)) < 0)
+			goto done;
+		git_commit_free(commit);
+		commit = NULL;
+	}
+
+	/*
+	 * Where the sender's history begins, the receiver's does now. Git takes
+	 * that over for a clone only; a fetch that needs it is rejected.
+	 */
+	for (i = 0; i < from_roots_len; i++) {
+		if (!oidset_contains(&f.sent, &from_roots[i]))
+			continue;
+
+		if (oidset_size(&f.has) > 0) {
+			git_error_set(GIT_ERROR_NET,
+				"the remote is a shallow repository, and its history "
+				"begins after what is here: shallow update not allowed");
+			error = GIT_ENOTSUPPORTED;
+			goto done;
+		}
+		git_oid_cpy(&id, &from_roots[i]);
+		if ((error = git_oidarray__add(&t->shallow_roots, &id)) < 0)
+			goto done;
+	}
+
+	error = 0;
+
+done:
+	git_commit_free(commit);
+	git_array_clear(f.todo);
+	oidset_dispose(&f.has);
+	oidset_dispose(&f.has_objects);
+	oidset_dispose(&f.sent);
+	git_pool_clear(&f.pool);
+	return error;
+}
+
 static int local_download_pack(
 		git_transport *transport,
 		git_repository *repo,
@@ -588,6 +858,18 @@ static int local_download_pack(
 	git_odb *odb = NULL;
 	git_str progress_info = GIT_STR_INIT;
 	foreach_data data = {0};
+	git_oid *from_roots = NULL, *to_roots = NULL;
+	size_t from_roots_len = 0, to_roots_len = 0;
+
+	/* the list the receiver has stays, whatever comes */
+	git_array_clear(t->shallow_roots);
+	if ((error = git_repository__shallow_roots(&from_roots, &from_roots_len, t->repo)) < 0 ||
+	    (error = git_repository__shallow_roots(&to_roots, &to_roots_len, repo)) < 0)
+		goto cleanup;
+	for (i = 0; i < to_roots_len; i++) {
+		if ((error = git_oidarray__add(&t->shallow_roots, &to_roots[i])) < 0)
+			goto cleanup;
+	}
 
 	if ((error = git_revwalk_new(&walk, t->repo)) < 0)
 		goto cleanup;
@@ -604,6 +886,12 @@ static int local_download_pack(
 	stats->received_objects = 0;
 	stats->received_bytes = 0;
 
+	if (from_roots_len || to_roots_len) {
+		if ((error = shallow_insert(t, repo, pack, from_roots, from_roots_len)) < 0)
+			goto cleanup;
+		goto counted;
+	}
+
 	git_vector_foreach(&t->refs, i, rhead) {
 		git_object *obj;
 		if ((error = git_object_lookup(&obj, t->repo, &rhead->oid, GIT_OBJECT_ANY)) < 0)
@@ -627,6 +915,7 @@ static int local_download_pack(
 	if ((error = git_packbuilder_insert_walk(pack, walk)))
 		goto cleanup;
 
+counted:
 	if (t->connect_opts.callbacks.sideband_progress) {
 		if ((error = git_str_printf(
 				&progress_info,
@@ -685,6 +974,8 @@ cleanup:
 	git_str_dispose(&progress_info);
 	git_packbuilder_free(pack);
 	git_revwalk_free(walk);
+	git__free(from_roots);
+	git__free(to_roots);
 	return error;
 }
 
@@ -730,6 +1021,8 @@ static void local_free(git_transport *transport)
 	/* Close the transport, if it's still open. */
 	local_close(transport);
 
+	git_array_clear(t->shallow_roots);
+
 	/* Free the transport */
 	git__free(t);
 }
```

### 39. lib.rs (a clone takes the object format of its source)

A clone makes its empty repository before it connects, and learns the object format of the server from the first lines the
server sends. libgit2's own clone then calls `git_repository__set_objectformat` (`repository.c`, declared in the internal
`repository.h`). The app fetches into the new repository itself, so it needs the same function: this declares it. No C source
changes. `Repository::set_empty_object_format` in `third_party/git2/src/repo.rs` is the only caller; it refuses a repository
that holds an object or a reference, which the function itself does not look at closely enough.

```diff
--- a/lib.rs
+++ b/lib.rs
@@ -2650,6 +2650,11 @@
     pub fn git_repository_set_index(repo: *mut git_repository, index: *mut git_index) -> c_int;
 
     pub fn git_repository_oid_type(repo: *mut git_repository) -> git_oid_t;
+    // Simple Git Desktop: libgit2's own clone uses it (repository.h); see README.md, section 39.
+    pub fn git_repository__set_objectformat(
+        repo: *mut git_repository,
+        oid_type: git_oid_t,
+    ) -> c_int;
 
     pub fn git_repository_message(buf: *mut git_buf, repo: *mut git_repository) -> c_int;
 

```

### 35. util/futils.c, checkout.c and remote.c (the error that comes first at close)

On a network disk (NFS, SMB) "no space left", "quota exceeded" or an input/output error can come first from closing a file that
was written. Most of libgit2 looks at that; three places did not (a fourth, the list a shallow history begins at, is in patch 38):

- `cp_by_fd`, which copies the objects of a local clone, dropped it: the object was cut off and the clone succeeded. Now it is an
  error, and the copy is deleted, because `clone.c` tries a second time after an error and keeps the files that are there.
- `checkout_stream_close` returned it without a message.
- `write_add_refspec` answered 0 after any error of writing the configuration: a clone could succeed with an `origin` that has no
  `fetch` setting, and later fetches bring no branches.

Test: `cargo test -p sgd_core --test close_errors` (Linux; it has a `close` of its own).

```diff
--- a/libgit2/src/libgit2/checkout.c
+++ b/libgit2/src/libgit2/checkout.c
@@ -1609,7 +1609,13 @@ static int checkout_stream_close(git_writestream *s)
 	GIT_ASSERT_ARG(stream->open);
 
 	stream->open = 0;
-	return p_close(stream->fd);
+
+	if (p_close(stream->fd) < 0) {
+		git_error_set(GIT_ERROR_OS, "could not write to '%s'", stream->path);
+		return -1;
+	}
+
+	return 0;
 }
 
 static void checkout_stream_free(git_writestream *s)
--- a/libgit2/src/libgit2/remote.c
+++ b/libgit2/src/libgit2/remote.c
@@ -136,7 +136,7 @@ static int write_add_refspec(git_repository *repo, const char *name, const char
 
 cleanup:
 	git_str_dispose(&var);
-	return 0;
+	return error;
 }
 
 static int canonicalize_url(git_str *out, const char *in)
--- a/libgit2/src/util/futils.c
+++ b/libgit2/src/util/futils.c
@@ -953,7 +953,12 @@ static int cp_by_fd(int ifd, int ofd, bool close_fd_when_done)
 
 	if (close_fd_when_done) {
 		p_close(ifd);
-		p_close(ofd);
+
+		/* (on a network disk "no space" can come from here first) */
+		if (p_close(ofd) < 0 && !error) {
+			git_error_set(GIT_ERROR_OS, "close error while copying file");
+			error = -1;
+		}
 	}
 
 	return error;
@@ -961,7 +966,7 @@ static int cp_by_fd(int ifd, int ofd, bool close_fd_when_done)
 
 int git_futils_cp(const char *from, const char *to, mode_t filemode)
 {
-	int ifd, ofd;
+	int ifd, ofd, error;
 
 	if ((ifd = git_futils_open_ro(from)) < 0)
 		return ifd;
@@ -971,7 +976,11 @@ int git_futils_cp(const char *from, const char *to, mode_t filemode)
 		return git_fs_path_set_error(errno, to, "open for writing");
 	}
 
-	return cp_by_fd(ifd, ofd, true);
+	/* (a local clone tries again after an error, and keeps what is there) */
+	if ((error = cp_by_fd(ifd, ofd, true)) < 0)
+		p_unlink(to);
+
+	return error;
 }
 
 int git_futils_touch(const char *path, time_t *when)

```

### 40. transports/http.c and winhttp.c (a redirect of the request with the body is refused by its address; a header Windows refuses)

A server may answer the second request of a fetch or a push (the POST) with a redirect. libgit2 follows none there. On Linux and
macOS its client said "unexpected redirect", without the address; WinHTTP's client refuses it with the address ("cannot redirect
from ... to ..."), which the app shows as the refusal of a redirect to another server. Both do now. A redirect within the same
server ends the operation as before, with "unexpected redirect". Nothing is sent to the new address in either case
(`crates/sgd_core/tests/native_http_settings.rs`).

When WinHTTP does not take a header of `http.extraHeader`, the message has its number in the list and the Windows error code,
never its text.

```diff
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -268,7 +268,22 @@ static int handle_response(
 
 		return 0;
 	} else if (git_http_response_is_redirect(response)) {
-		git_error_set(GIT_ERROR_HTTP, "unexpected redirect");
+		/*
+		 * Simple Git Desktop: an answer to the request that carries the body is never followed. When it leads to
+		 * another server it is refused by its address, as the first request's redirect is and as WinHTTP's client does.
+		 */
+		git_net_url moved = GIT_NET_URL_INIT;
+
+		error = response->location ? git_net_url_dup(&moved, &transport->server.url) : 0;
+
+		if (!error && response->location)
+			error = git_net_url_apply_redirect(&moved, response->location, true, NULL);
+
+		git_net_url_dispose(&moved);
+
+		if (!error)
+			git_error_set(GIT_ERROR_HTTP, "unexpected redirect");
+
 		return -1;
 	}
 
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -673,7 +673,10 @@ static int winhttp_stream_connect(winhttp_stream *s)
 				WINHTTP_ADDREQ_FLAG_ADD |
 				(is_first_of_its_name(&t->owner->connect_opts.custom_headers, i) ?
 					WINHTTP_ADDREQ_FLAG_REPLACE : 0))) {
-				git_error_set(GIT_ERROR_OS, "failed to add a header to the request");
+				/* Simple Git Desktop: which one, and Windows' code; never what is in it */
+				DWORD code = GetLastError();
+				git_error_set(GIT_ERROR_OS, "failed to add header %u of http.extraHeader (Windows error %lu)",
+					(unsigned int)i + 1, code);
 				git__free(custom_header_wide);
 				/* Simple Git Desktop: it holds the header's length (see the proxy above) */
 				error = -1;
```

### 42. lib.rs (which names NTFS may take for .gitmodules)

`git_path_is_gitfile` (`include/git2/sys/path.h`) says whether a name is one that a file system may take for `.gitmodules`, short
names included. This declares it and its two enumerations. No C source changes. It reads the name up to its NUL byte, whatever
the length says, so it needs a terminated one: `is_gitmodules_on_ntfs` in `third_party/git2/src/lib.rs`, the only caller, sees to that.

```diff
--- a/lib.rs
+++ b/lib.rs
@@ -2571,6 +2571,23 @@ git_enum! {
     }
 }
 
+// Simple Git Desktop: git2/sys/path.h; see README.md, section 42.
+git_enum! {
+    pub enum git_path_gitfile {
+        GIT_PATH_GITFILE_GITIGNORE,
+        GIT_PATH_GITFILE_GITMODULES,
+        GIT_PATH_GITFILE_GITATTRIBUTES,
+    }
+}
+
+git_enum! {
+    pub enum git_path_fs {
+        GIT_PATH_FS_GENERIC,
+        GIT_PATH_FS_NTFS,
+        GIT_PATH_FS_HFS,
+    }
+}
+
 extern "C" {
     // threads
     pub fn git_libgit2_init() -> c_int;
@@ -5001,6 +5018,13 @@ extern "C" {
     pub fn git_libgit2_version(major: *mut c_int, minor: *mut c_int, rev: *mut c_int) -> c_int;
     pub fn git_libgit2_features() -> c_int;
     pub fn git_libgit2_opts(option: c_int, ...) -> c_int;
+    // Simple Git Desktop: declared in git2/sys/path.h; see README.md, section 42.
+    pub fn git_path_is_gitfile(
+        path: *const c_char,
+        pathlen: size_t,
+        gitfile: git_path_gitfile,
+        fs: git_path_fs,
+    ) -> c_int;
 
     // Worktrees
     pub fn git_worktree_list(out: *mut git_strarray, repo: *mut git_repository) -> c_int;

```

### 32. streams/socket.c and socket.h, transports/smart.h, smart.c, smart_protocol.c and ssh_libssh2.c (a server that works may be silent)

The read timeout ends a wait for a server that says nothing. Twice in an operation a living server can be silent for minutes:
while it counts the objects of a fetch, and while it checks a pack that was pushed (its hooks run then, too). The operation
ended there with a timeout, for a push after its pack had arrived.

- The transport knows when the server works: from the start of a fetch's negotiation to the first bytes of the pack, and from
  the end of a pushed pack to the end of the report. While it waits then for the server's next packet, the callback of patch
  30 is told so (`GIT_SERVER_WAIT_WORKS`), and told again when the wait is over (`GIT_SERVER_WAIT_TALKS`). In the middle of a
  packet, and while the client sends, silence is never work. A keepalive packet of the server is not the pack.
- The callback is asked for the limit that counts now (`GIT_SERVER_WAIT_LIMIT`). The application gives none while the server
  works, and the usual one otherwise.
- That the other machine is gone is then noticed by TCP's keepalive, about 90 seconds after the last word. The first probe
  goes out after 60 seconds of silence on every system. Then Linux and macOS send 3 probes 10 seconds apart, and Windows 10
  probes 3 seconds apart (their number is fixed there). Before, this was set for IPv4 only; on macOS only the 60 seconds were
  (the system's own 8 probes 75 seconds apart make it about 11 minutes), and nothing on Windows (two hours before the first).
- An SSH server that took no more data of a push was waited for twice: after the time limit libgit2 closed the connection with
  one more packet, which waited as long again. Nothing is sent now after a wait that was given up. A call of libssh2 that
  took no bytes is no progress, either.
- WinHTTP (http and https on Windows) is patch 44.

Tests: `cargo test -p sgd_core --test native_server_at_work --test native_silent_server`, with
`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`. That a machine that is gone is noticed has no test.

```diff
--- a/libgit2/src/libgit2/streams/socket.c
+++ b/libgit2/src/libgit2/streams/socket.c
@@ -48,6 +48,12 @@ bool git_server_wait__asks(void)
 	return server_wait_callback != NULL;
 }
 
+void git_server_wait__tell(int what)
+{
+	if (server_wait_callback)
+		(void)server_wait_callback(what, 0);
+}
+
 int git_server_wait__check(uint64_t waited, int limit)
 {
 	if (server_wait_callback &&
@@ -56,6 +62,10 @@ int git_server_wait__check(uint64_t waited, int limit)
 		return GIT_EUSER;
 	}
 
+	/* (0 has no limit of its own: nothing is asked) */
+	if (limit > 0 && server_wait_callback)
+		limit = server_wait_callback(GIT_SERVER_WAIT_LIMIT, limit);
+
 	return (limit > 0 && waited >= (uint64_t)limit) ? GIT_TIMEOUT : 0;
 }
 
@@ -340,7 +350,8 @@ static int socket_connect(git_stream *stream)
 		s = socket(p->ai_family, p->ai_socktype | SOCK_CLOEXEC, p->ai_protocol);
 
 		/* Enable TCP keepalive to detect dead connections */
-		if (s != INVALID_SOCKET && p->ai_family == AF_INET) {
+		if (s != INVALID_SOCKET &&
+		    (p->ai_family == AF_INET || p->ai_family == AF_INET6)) {
 			int keepalive = 1;
 			if (setsockopt(s, SOL_SOCKET, SO_KEEPALIVE,
 			               (const char *)&keepalive, sizeof(keepalive)) == 0) {
@@ -350,6 +361,15 @@ static int socket_connect(git_stream *stream)
 				setsockopt(s, IPPROTO_TCP, TCP_KEEPALIVE,
 				          &keepidle, sizeof(keepidle));
 				/* Note: TCP_CONNECTIONTIMEOUT (0x20) could also be set */
+#if defined(TCP_KEEPINTVL) && defined(TCP_KEEPCNT)
+				/* as on Linux (the system's own are 75 seconds and 8 probes) */
+				int keepintvl = 10;
+				int keepcnt = 3;
+				setsockopt(s, IPPROTO_TCP, TCP_KEEPINTVL,
+				          &keepintvl, sizeof(keepintvl));
+				setsockopt(s, IPPROTO_TCP, TCP_KEEPCNT,
+				          &keepcnt, sizeof(keepcnt));
+#endif
 #elif defined(__linux__)
 				/* Linux: Set idle, interval, and count */
 				int keepidle = 60;   /* Start probes after 60 seconds */
@@ -361,6 +381,12 @@ static int socket_connect(git_stream *stream)
 				          &keepintvl, sizeof(keepintvl));
 				setsockopt(s, IPPROTO_TCP, TCP_KEEPCNT,
 				          &keepcnt, sizeof(keepcnt));
+#elif defined(GIT_WIN32)
+				/* (two hours without this; ten probes, which is fixed) */
+				struct { u_long on, idle, interval; } probes = { 1, 60000, 3000 };
+				DWORD got = 0;
+				WSAIoctl(s, _WSAIOW(IOC_VENDOR, 4) /* SIO_KEEPALIVE_VALS */,
+				         &probes, sizeof(probes), NULL, 0, &got, NULL, NULL);
 #endif
 			}
 		}
--- a/libgit2/src/libgit2/streams/socket.h
+++ b/libgit2/src/libgit2/streams/socket.h
@@ -24,11 +24,19 @@ extern int git_socket_stream_global_init(void);
 
 /*
  * Simple Git Desktop: who waits for a server is asked about it, on the thread
- * that waits (README.md, patch 30).
+ * that waits (README.md, patches 30 and 32).
  */
 enum {
 	/* May the wait go on? Not 0: no, it ends with GIT_EUSER. */
-	GIT_SERVER_WAIT_STOP = 0
+	GIT_SERVER_WAIT_STOP = 0,
+	/* How long may the server be silent now? `value` (milliseconds) is the
+	 * usual limit; the answer is the one that counts, 0 for no limit. */
+	GIT_SERVER_WAIT_LIMIT = 1,
+	/* News: from here silence is what a dead server or connection does. */
+	GIT_SERVER_WAIT_TALKS = 2,
+	/* News: what is waited for now can take the server long, in silence: it
+	 * counts the objects of a fetch, or checks a pack it was sent. */
+	GIT_SERVER_WAIT_WORKS = 3
 };
 
 typedef int (*git_server_wait_cb)(int what, int value);
@@ -40,6 +48,7 @@ GIT_EXTERN(void) git_server_wait_set_callback(git_server_wait_cb callback);
 #define GIT_SERVER_WAIT_SLICE 50
 
 extern bool git_server_wait__asks(void);
+extern void git_server_wait__tell(int what);
 
 /*
  * After `waited` milliseconds of silence: 0 to go on, GIT_EUSER or GIT_TIMEOUT
--- a/libgit2/src/libgit2/transports/smart.c
+++ b/libgit2/src/libgit2/transports/smart.c
@@ -12,10 +12,12 @@
 #include "refs.h"
 #include "refspec.h"
 #include "proxy.h"
+#include "streams/socket.h"
 
 int git_smart__recv(transport_smart *t)
 {
 	size_t bytes_read;
+	bool may_be_silent;
 	int ret;
 
 	GIT_ASSERT_ARG(t);
@@ -26,11 +28,24 @@ int git_smart__recv(transport_smart *t)
 		return -1;
 	}
 
+	/*
+	 * Simple Git Desktop: a server that works may be silent before it says
+	 * the next thing, but not in the middle of one (what is left in the
+	 * buffer is a part of a packet).
+	 */
+	may_be_silent = t->server_works && t->buffer.len == 0;
+
+	if (may_be_silent)
+		git_server_wait__tell(GIT_SERVER_WAIT_WORKS);
+
 	ret = t->current_stream->read(t->current_stream,
 		git_staticstr_offset(&t->buffer),
 		git_staticstr_remain(&t->buffer),
 		&bytes_read);
 
+	if (may_be_silent)
+		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
 	if (ret < 0)
 		return ret;
 
@@ -141,6 +156,9 @@ static int git_smart__connect(
 	git_vector symrefs;
 	git_smart_service_t service;
 
+	/* Simple Git Desktop: README.md, patch 32 */
+	t->server_works = false;
+
 	if (git_smart__reset_stream(t, true) < 0)
 		return -1;
 
--- a/libgit2/src/libgit2/transports/smart.h
+++ b/libgit2/src/libgit2/transports/smart.h
@@ -169,6 +169,12 @@ typedef struct {
 	git_vector common;
 	git_array_oid_t shallow_roots;
 	git_atomic32 cancelled;
+
+	/*
+	 * Simple Git Desktop: the server counts the objects of a fetch, or
+	 * checks a pack it was sent (README.md, patch 32).
+	 */
+	bool server_works;
 	packetsize_cb packetsize_cb;
 	void *packetsize_payload;
 	unsigned rpc : 1,
--- a/libgit2/src/libgit2/transports/smart_protocol.c
+++ b/libgit2/src/libgit2/transports/smart_protocol.c
@@ -425,6 +425,9 @@ int git_smart__negotiate_fetch(
 	    (error = setup_shallow_roots(&t->shallow_roots, wants)) < 0)
 		return error;
 
+	/* Simple Git Desktop: from here the server counts, until the pack comes */
+	t->server_works = true;
+
 	if ((error = git_pkt_buffer_wants(wants, &t->caps, &data)) < 0)
 		return error;
 
@@ -633,6 +636,10 @@ static int no_sideband(
 			return GIT_EUSER;
 		}
 
+		/* Simple Git Desktop: the pack comes */
+		if (t->buffer.len > 0)
+			t->server_works = false;
+
 		if (writepack->append(writepack, t->buffer.data, t->buffer.len, stats) < 0)
 			return -1;
 
@@ -748,6 +755,10 @@ int git_smart__download_pack(
 			} else if (pkt->type == GIT_PKT_DATA) {
 				git_pkt_data *p = (git_pkt_data *) pkt;
 
+				/* (empty ones only say that the server is alive) */
+				if (p->len)
+					t->server_works = false;
+
 				if (p->len)
 					error = writepack->append(writepack, p->data, p->len, stats);
 			} else if (pkt->type == GIT_PKT_FLUSH) {
@@ -1257,8 +1268,15 @@ int git_smart__push(git_transport *transport, git_push *push)
 	 * we consider the pack to have been unpacked successfully */
 	if (!push->specs.length || !push->report_status)
 		push->unpack_ok = 1;
-	else if ((error = parse_report(t, push)) < 0)
-		goto done;
+	else {
+		/* Simple Git Desktop: the pack is out, and the server checks it */
+		t->server_works = true;
+		error = parse_report(t, push);
+		t->server_works = false;
+
+		if (error < 0)
+			goto done;
+	}
 
 	/* If progress is being reported write the final report */
 	if (cbs && cbs->push_transfer_progress) {
--- a/libgit2/src/libgit2/transports/ssh_libssh2.c
+++ b/libgit2/src/libgit2/transports/ssh_libssh2.c
@@ -36,6 +36,7 @@ typedef struct {
 	const char *cmd;
 	git_net_url url;
 	unsigned sent_command : 1;
+	bool given_up;
 } ssh_stream;
 
 typedef struct {
@@ -204,12 +205,8 @@ static int ssh_stream_read(
 	return 0;
 }
 
-static int ssh_stream_write(
-	git_smart_subtransport_stream *stream,
-	const char *buffer,
-	size_t len)
+static int ssh_stream_write_all(ssh_stream *s, const char *buffer, size_t len)
 {
-	ssh_stream *s = GIT_CONTAINER_OF(stream, ssh_stream, parent);
 	size_t off = 0;
 	ssize_t ret = 0;
 	uint64_t start;
@@ -235,6 +232,19 @@ static int ssh_stream_write(
 		if (ret < 0)
 			break;
 
+		/* nothing taken: as long a silence as any other */
+		if (ret == 0 && len > 0) {
+			if ((error = git_server_wait__check(
+					git_time_monotonic() - start,
+					git_socket_stream__timeout)) < 0) {
+				if (error == GIT_TIMEOUT)
+					git_error_set(GIT_ERROR_SSH,
+						"SSH server took no more data: timed out");
+				return error;
+			}
+			continue;
+		}
+
 		off += ret;
 		start = git_time_monotonic();
 
@@ -251,6 +261,28 @@ static int ssh_stream_write(
 	return 0;
 }
 
+static int ssh_stream_write(
+	git_smart_subtransport_stream *stream,
+	const char *buffer,
+	size_t len)
+{
+	ssh_stream *s = GIT_CONTAINER_OF(stream, ssh_stream, parent);
+	int error;
+
+	/*
+	 * Simple Git Desktop: git_smart__close says goodbye with one more
+	 * packet. After a write that was given up it would wait as long again
+	 * (and libssh2 would go on with the packet it was at, not with this
+	 * one). The error that was reported stays.
+	 */
+	if (s->given_up)
+		return -1;
+
+	error = ssh_stream_write_all(s, buffer, len);
+	s->given_up = (error == GIT_TIMEOUT || error == GIT_EUSER);
+	return error;
+}
+
 static void ssh_stream_free(git_smart_subtransport_stream *stream)
 {
 	ssh_stream *s = GIT_CONTAINER_OF(stream, ssh_stream, parent);
```

### 41. util/posix.h, util/posix.c, util/futils.c, refdb_fs.c and deps/reftable/system.c (the modes of a shared repository)

`core.sharedRepository` says who else may read and write what is in the Git folder. libgit2 knows the setting only when it makes
a repository; what it writes later has the mode of the umask, and another person of the group cannot write there.

`p_made_set` takes one function of the application. It is asked for each file that `git_futils_mktmp` and
`git_futils_creat_locked` have just made, before anything is written to it, for the tables of a reftable and their list, for a
log that gets a line, and for each folder. It sets the mode and answers 0 or an `errno`; an error is one at making the file or
the folder, but for a log that gets a line, which gets it all the same. It may be called on any thread. Without it, and on
Windows, libgit2 does what it always did.

The rules are in `sgd_core/src/native_write/sharing.rs`.

Test: `cargo test -p sgd_core --test native_shared_repository`.

```diff
diff --git a/libgit2/deps/reftable/system.c b/libgit2/deps/reftable/system.c
index 256a5e63..60071765 100644
--- a/libgit2/deps/reftable/system.c
+++ b/libgit2/deps/reftable/system.c
@@ -30,6 +30,14 @@ int tmpfile_from_pattern(struct reftable_tmpfile *out, const char *pattern)
 		if ((fd = p_open(path.ptr, O_CREAT | O_RDWR | O_EXCL | O_CLOEXEC, 0666)) < 0)
 			continue;
 
+		/* Simple Git Desktop: README.md, patch 41 */
+		if (p_made(fd, path.ptr) < 0) {
+			p_close(fd);
+			p_unlink(path.ptr);
+			git_str_dispose(&path);
+			return REFTABLE_IO_ERROR;
+		}
+
 		out->path = git_str_detach(&path);
 		out->fd = fd;
 		return 0;
@@ -141,6 +149,15 @@ int flock_acquire(struct reftable_flock *l, const char *target_path,
 		p_poll(NULL, 0, (int) wait_ms);
 	}
 
+	/* Simple Git Desktop: README.md, patch 41 */
+	if (p_made(fd, flock->lock_path) < 0) {
+		p_close(fd);
+		fd = -1;
+		p_unlink(flock->lock_path);
+		error = REFTABLE_IO_ERROR;
+		goto out;
+	}
+
 	l->priv = flock;
 	l->path = flock->lock_path;
 	l->fd = fd;
diff --git a/libgit2/src/libgit2/refdb_fs.c b/libgit2/src/libgit2/refdb_fs.c
index aaceb455..429e5190 100644
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -2177,6 +2177,13 @@ static int create_new_reflog_file(const char *filepath)
 			GIT_REFLOG_FILE_MODE)) < 0)
 		return -1;
 
+	/* Simple Git Desktop: README.md, patch 41 */
+	if (p_made(fd, filepath) < 0) {
+		git_error_set(GIT_ERROR_OS, "failed to set the mode of '%s'", filepath);
+		p_close(fd);
+		return -1;
+	}
+
 	return p_close(fd);
 }
 
diff --git a/libgit2/src/util/futils.c b/libgit2/src/util/futils.c
index ec3b2eab..c80322ad 100644
--- a/libgit2/src/util/futils.c
+++ b/libgit2/src/util/futils.c
@@ -40,8 +40,19 @@ int git_futils_mktmp(git_str *path_out, const char *filename, mode_t mode)
 			return -1;
 
 		/* Note that we open with O_CREAT | O_EXCL */
-		if ((fd = p_open(path_out->ptr, open_flags, mode)) >= 0)
+		if ((fd = p_open(path_out->ptr, open_flags, mode)) >= 0) {
+			/* Simple Git Desktop: README.md, patch 41 */
+			if (p_made(fd, path_out->ptr) < 0) {
+				git_error_set(GIT_ERROR_OS,
+					"failed to set the mode of '%s'", path_out->ptr);
+				p_close(fd);
+				p_unlink(path_out->ptr);
+				git_str_dispose(path_out);
+				return -1;
+			}
+
 			return fd;
+		}
 	}
 
 	git_error_set(GIT_ERROR_OS,
@@ -84,6 +95,14 @@ int git_futils_creat_locked(const char *path, const mode_t mode)
 		}
 	}
 
+	/* Simple Git Desktop: README.md, patch 41 */
+	if (p_made(fd, path) < 0) {
+		git_error_set(GIT_ERROR_OS, "failed to set the mode of '%s'", path);
+		p_close(fd);
+		p_unlink(path);
+		return -1;
+	}
+
 	return fd;
 }
 
@@ -330,6 +349,13 @@ int git_futils_writebuffer(
 		return fd;
 	}
 
+	/*
+	 * Simple Git Desktop: README.md, patch 41.  A log that gets a line, also
+	 * an older one; whose mode can't be set gets its line all the same.
+	 */
+	if ((flags & O_APPEND) != 0)
+		(void)p_made(fd, path);
+
 	if ((error = p_write(fd, git_str_cstr(buf), git_str_len(buf))) < 0) {
 		git_error_set(GIT_ERROR_OS, "could not write to '%s'", path);
 		(void)p_close(fd);
@@ -428,6 +454,12 @@ GIT_INLINE(int) mkdir_validate_dir(
 			git_error_set(GIT_ERROR_OS, "failed to make directory '%s'", path);
 			return GIT_EEXISTS;
 		}
+
+		/* Simple Git Desktop: README.md, patch 41 */
+		if (p_made(-1, path) < 0) {
+			git_error_set(GIT_ERROR_OS, "failed to set the mode of '%s'", path);
+			return -1;
+		}
 	}
 
 	else if (S_ISLNK(st->st_mode)) {
@@ -687,6 +719,13 @@ retry_lstat:
 				error = -1;
 				goto done;
 			}
+
+			/* Simple Git Desktop: README.md, patch 41 */
+			if (p_made(-1, make_path.ptr) < 0) {
+				git_error_set(GIT_ERROR_OS, "failed to set the mode of '%s'", make_path.ptr);
+				error = -1;
+				goto done;
+			}
 		} else {
 			if ((error = mkdir_validate_dir(
 				make_path.ptr, &st, mode, flags, opts)) < 0)
diff --git a/libgit2/src/util/posix.c b/libgit2/src/util/posix.c
index b9593751..fddc55bd 100644
--- a/libgit2/src/util/posix.c
+++ b/libgit2/src/util/posix.c
@@ -41,6 +41,25 @@ int p_fsync_how(int fd, int how)
 #endif
 }
 
+/* Simple Git Desktop: README.md, patch 41 */
+static p_made_fn made_fn = NULL;
+
+void p_made_set(p_made_fn made)
+{
+	made_fn = made;
+}
+
+int p_made(int fd, const char *path)
+{
+	int error = made_fn ? made_fn(fd, path) : 0;
+
+	if (!error)
+		return 0;
+
+	errno = error;
+	return -1;
+}
+
 #ifndef GIT_WIN32
 
 #ifdef NO_ADDRINFO
diff --git a/libgit2/src/util/posix.h b/libgit2/src/util/posix.h
index b81053f8..9eb07d83 100644
--- a/libgit2/src/util/posix.h
+++ b/libgit2/src/util/posix.h
@@ -176,6 +176,18 @@ extern int p_fsync_wanted(int kind, int otherwise);
 /* 0, or -1 with errno set. */
 extern int p_fsync_how(int fd, int how);
 
+/*
+ * Simple Git Desktop (README.md, patch 41): `core.sharedRepository`. Called
+ * for each file, open as `fd` and still empty, and each folder (`fd` is -1)
+ * that libgit2 has just made. The function answers 0 or an errno; `p_made`
+ * answers 0, or -1 with errno set. Without a function nothing happens.
+ */
+typedef int (*p_made_fn)(int fd, const char *path);
+
+GIT_EXTERN(void) p_made_set(p_made_fn made);
+
+extern int p_made(int fd, const char *path);
+
 /**
  * Platform-dependent methods
  */
```

### 44. transports/winhttp.c (Cancel ends a wait on Windows, and a server that works may be silent)

Patches 30 and 32 for http and https on Windows. WinHTTP waited by itself on the caller's thread, so a cancel had no effect
until the server spoke or a time limit ended the wait, and the limit could not be changed while a request ran.

- The session is asynchronous: a call only begins, and `winhttp_wait` waits for its end in slices of 50 ms and asks the
  callback after each. A cancel closes the request, which WinHTTP allows at any time for asynchronous requests only.
- WinHTTP may still use a request's memory after that. So everything its threads read or write is in one block for each
  request (`winhttp_exchange`), never in a caller's buffer, and the block has two owners: the stream, and WinHTTP until it
  says that the handle is gone (HANDLE_CLOSING). Whoever is done last frees it, so nobody has to wait for that message.
- Nothing is global: two operations at once have a request and a block each.
- An error arrives as a number and is given to the same code as before, as the thread's last error. The reason of a TLS
  failure is put into words on the thread that waited, since an error message belongs to a thread.
- The limit for a silent server is counted here and starts again with each thing WinHTTP reports; WinHTTP's own receive
  limits are off. Its limits for the name, the connection and for sending stay. While a request is sent, the usual limit
  counts always.
- What is sent is copied into the block in pieces of up to 64 KB; a chunk goes with its size and its end in one call.
- TCP's keepalive as in patch 32 (Windows 10 2004 or later; older systems refuse the option, and keep their two hours).
- Beside this: a logon policy that Windows refuses ends the request. The error was set, and the open request used without it.
- `static const int asynchronous` at the top is the one switch back to the synchronous session.

Tests, on Windows: `cargo test -p sgd_core --test native_cancel_waits --test native_silent_server --test
native_server_at_work --test native_slow_server`, with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -18,6 +18,7 @@
 #include "repository.h"
 #include "http.h"
 #include "git2/sys/credential.h"
+#include "streams/socket.h"
 
 #include <wincrypt.h>
 #include <winhttp.h>
@@ -107,6 +108,50 @@ typedef enum {
 	GIT_WINHTTP_AUTH_DIGEST = 8
 } winhttp_authmechanism_t;
 
+/*
+ * Simple Git Desktop: what a request shares with WinHTTP's own threads. The
+ * session is an asynchronous one: every call that has to wait for the server
+ * is only begun, and `winhttp_wait` waits for its completion in slices, so
+ * that Cancel ends it at once. A cancelled wait closes the request's handle,
+ * which WinHTTP allows for asynchronous requests only, and leaves. WinHTTP can
+ * go on using what is in here until it says that the handle is gone
+ * (HANDLE_CLOSING): so all it reads or writes is in here, and whoever of the
+ * two is done last frees it. Nothing else may be touched on its threads (the
+ * message of an error belongs to a thread, too).
+ */
+#define EXCHANGE_BUFFER_SIZE 65536
+
+/*
+ * The one switch: 0 is the synchronous session of before. Each call then waits
+ * by itself on the caller's thread, with WinHTTP's limits, and Cancel is seen
+ * between two calls only. (No #if: both ways are always compiled.)
+ */
+static const int asynchronous = 1;
+
+typedef struct {
+	volatile LONG owners;
+	/* the request's handle until somebody closes it */
+	PVOID volatile request;
+	/* set when the call that was begun has ended */
+	HANDLE completed;
+	/* how it ended: an error of WinHTTP or 0, and the bytes that moved */
+	DWORD error;
+	DWORD bytes;
+	/* why TLS failed (WINHTTP_CALLBACK_STATUS_FLAG_*) */
+	DWORD secure_failure;
+	/* counts what WinHTTP reports: the time a server may be silent begins again with each */
+	volatile LONG reports;
+	volatile LONG sending_request_reached;
+	volatile LONG another_certificate;
+	/*
+	 * The certificate accepted for this request so far (DER), kept until the request has been answered: WinHTTP
+	 * sends the later legs of an NTLM or Digest exchange, and resends after a 401, after WinHttpReceiveResponse, and
+	 * the certificate of each connection is compared with it in winhttp_status. Written only while no call runs.
+	 */
+	git_str accepted_certificate;
+	char buffer[EXCHANGE_BUFFER_SIZE];
+} winhttp_exchange;
+
 typedef struct {
 	git_smart_subtransport_stream parent;
 	const char *service;
@@ -118,19 +163,10 @@ typedef struct {
 	unsigned chunk_buffer_len;
 	HANDLE post_body;
 	DWORD post_body_len;
+	winhttp_exchange *exchange;
 	unsigned sent_request : 1,
 		received_response : 1,
-		chunked : 1,
-		status_sending_request_reached: 1,
-		another_certificate: 1;
-	/*
-	 * Simple Git Desktop: the certificate accepted for this request so far (DER), kept until the request has been answered: WinHTTP
-	 * sends the later legs of an NTLM or Digest exchange, and resends after a 401, from inside WinHttpReceiveResponse, and
-	 * the certificate of each connection is compared with it in winhttp_status.
-	 */
-	git_str accepted_certificate;
-	/* points at accepted_certificate while a request is being sent or answered (see winhttp_status) */
-	git_str *accepted;
+		chunked : 1;
 } winhttp_stream;
 
 typedef struct {
@@ -381,6 +417,77 @@ static int certificate_check(winhttp_stream *s, int valid, git_str *accepted)
 	return error;
 }
 
+static void winhttp_exchange_release(winhttp_exchange *x)
+{
+	if (InterlockedDecrement(&x->owners) > 0)
+		return;
+
+	CloseHandle(x->completed);
+	git_str_dispose(&x->accepted_certificate);
+	git__free(x);
+}
+
+/* The request's handle is closed once, by whoever comes first. */
+static void winhttp_exchange_close(winhttp_exchange *x)
+{
+	HINTERNET request = InterlockedExchangePointer(&x->request, NULL);
+
+	if (request)
+		WinHttpCloseHandle(request);
+}
+
+/*
+ * WinHTTP cannot be told in the middle of a request that the server may be
+ * silent for longer, so it has no limit for an answer, and winhttp_wait has.
+ */
+static int winhttp_leave_silence_to_us(HINTERNET request)
+{
+	DWORD none = INFINITE;
+	/* (as in socket.c; older systems do not have it: the machine that is gone is noticed later there) */
+	struct { ULONG on, idle, interval; } probes = { 1, 60000, 3000 };
+
+	if (!WinHttpSetOption(request, WINHTTP_OPTION_RECEIVE_TIMEOUT, &none, sizeof(none)) ||
+	    !WinHttpSetOption(request, WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, &none, sizeof(none))) {
+		git_error_set(GIT_ERROR_OS, "failed to set timeouts for WinHTTP");
+		return -1;
+	}
+
+	WinHttpSetOption(request, 152 /* WINHTTP_OPTION_TCP_KEEPALIVE */, &probes, sizeof(probes));
+	return 0;
+}
+
+/* For a request that was just opened, after its limits were set. */
+static int winhttp_exchange_new(winhttp_stream *s)
+{
+	winhttp_exchange *x = git__calloc(1, sizeof(winhttp_exchange));
+	git_str none = GIT_STR_INIT;
+	DWORD_PTR context = (DWORD_PTR)x;
+
+	GIT_ERROR_CHECK_ALLOC(x);
+	x->accepted_certificate = none;
+	x->owners = 1;
+
+	if ((x->completed = CreateEventW(NULL, FALSE, FALSE, NULL)) == NULL) {
+		git_error_set(GIT_ERROR_OS, "failed to create an event");
+		git__free(x);
+		return -1;
+	}
+
+	/* From here on WinHTTP says when it is done with it (HANDLE_CLOSING). */
+	InterlockedIncrement(&x->owners);
+
+	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_CONTEXT_VALUE, &context, sizeof(context))) {
+		git_error_set(GIT_ERROR_OS, "failed to set the context of the request");
+		InterlockedDecrement(&x->owners);
+		winhttp_exchange_release(x);
+		return -1;
+	}
+
+	x->request = s->request;
+	s->exchange = x;
+	return asynchronous ? winhttp_leave_silence_to_us(s->request) : 0;
+}
+
 static void winhttp_stream_close(winhttp_stream *s)
 {
 	if (s->chunk_buffer) {
@@ -398,7 +505,12 @@ static void winhttp_stream_close(winhttp_stream *s)
 		s->request_uri = NULL;
 	}
 
-	if (s->request) {
+	if (s->exchange) {
+		winhttp_exchange_close(s->exchange);
+		winhttp_exchange_release(s->exchange);
+		s->exchange = NULL;
+		s->request = NULL;
+	} else if (s->request) {
 		WinHttpCloseHandle(s->request);
 		s->request = NULL;
 	}
@@ -406,6 +518,106 @@ static void winhttp_stream_close(winhttp_stream *s)
 	s->sent_request = 0;
 }
 
+/*
+ * Simple Git Desktop: the end of a call that was begun (`begun` is what it
+ * returned). 0, or GIT_EUSER after a cancel, when the request is closed, or -1
+ * with the error of WinHTTP as the thread's last error. How long the server may
+ * be silent is asked here (README.md, patch 32), and ends with the error WinHTTP
+ * has for it; its own limits stay for the name, the connection and for sending.
+ * Only an answer (`for_answer`) may take a server that works longer: a request
+ * is sent from winhttp_stream_read, too, connection and TLS included.
+ */
+static int winhttp_wait(winhttp_stream *s, BOOL begun, bool for_answer)
+{
+	winhttp_exchange *x = s->exchange;
+	uint64_t start = git_time_monotonic();
+	LONG reports = x->reports;
+	uint64_t silent;
+	DWORD waited;
+	int error;
+
+	if (!begun)
+		return -1;
+
+	if (!asynchronous)
+		return 0;
+
+	while ((waited = WaitForSingleObject(x->completed, GIT_SERVER_WAIT_SLICE)) == WAIT_TIMEOUT) {
+		if (reports != x->reports) {
+			reports = x->reports;
+			start = git_time_monotonic();
+		}
+
+		silent = git_time_monotonic() - start;
+		error = git_server_wait__check(silent, for_answer ? git_socket_stream__timeout : 0);
+
+		if (!error && !for_answer && git_socket_stream__timeout > 0 &&
+		    silent >= (uint64_t)git_socket_stream__timeout)
+			error = GIT_TIMEOUT;
+
+		if (error < 0) {
+			winhttp_exchange_close(x);
+
+			if (error != GIT_TIMEOUT)
+				return error;
+
+			SetLastError(ERROR_WINHTTP_TIMEOUT);
+			return -1;
+		}
+	}
+
+	if (waited != WAIT_OBJECT_0) {
+		DWORD code = GetLastError();
+
+		winhttp_exchange_close(x);
+		SetLastError(code);
+		return -1;
+	}
+
+	SetLastError(x->error);
+	return x->error ? -1 : 0;
+}
+
+/* Before a call is begun: a transfer that never has to wait is asked, too. */
+static int winhttp_begin(winhttp_stream *s)
+{
+	winhttp_exchange *x = s->exchange;
+	int error;
+
+	if ((error = git_server_wait__check(0, 0)) < 0) {
+		winhttp_exchange_close(x);
+		return error;
+	}
+
+	/* (closed after a cancel or by winhttp_status: the handle is not used again) */
+	if (!x->request) {
+		SetLastError(ERROR_WINHTTP_OPERATION_CANCELLED);
+		return -1;
+	}
+
+	ResetEvent(x->completed);
+	x->error = 0;
+	x->bytes = 0;
+	x->secure_failure = 0;
+	return 0;
+}
+
+/* Where a call says how many bytes it moved: an asynchronous one in winhttp_status, and nowhere else. */
+static DWORD *moved_bytes(winhttp_stream *s)
+{
+	return asynchronous ? NULL : &s->exchange->bytes;
+}
+
+static int winhttp_receive_response(winhttp_stream *s)
+{
+	int error;
+
+	if ((error = winhttp_begin(s)) < 0)
+		return error;
+
+	return winhttp_wait(s, WinHttpReceiveResponse(s->request, 0), true);
+}
+
 static int apply_credentials(
 	HINTERNET request,
 	git_net_url *url,
@@ -492,14 +704,20 @@ static int winhttp_stream_connect(winhttp_stream *s)
 	}
 
 	/* Never attempt default credentials; we'll provide them explicitly. */
-	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_AUTOLOGON_POLICY, &autologon_policy, sizeof(DWORD)))
-		return -1;
+	if (!WinHttpSetOption(s->request, WINHTTP_OPTION_AUTOLOGON_POLICY, &autologon_policy, sizeof(DWORD))) {
+		/* Simple Git Desktop: upstream left the request open, and the next call went on without the setting */
+		git_error_set(GIT_ERROR_OS, "could not configure logon policy");
+		goto on_error;
+	}
 
 	if (!WinHttpSetTimeouts(s->request, default_timeout, default_connect_timeout, default_timeout, default_timeout)) {
 		git_error_set(GIT_ERROR_OS, "failed to set timeouts for WinHTTP");
 		goto on_error;
 	}
 
+	if (winhttp_exchange_new(s) < 0)
+		goto on_error;
+
 	proxy_opts = &t->owner->connect_opts.proxy_opts;
 	if (proxy_opts->type == GIT_PROXY_AUTO) {
 		/* Set proxy if necessary */
@@ -821,8 +1039,12 @@ static int parse_unauthorized_response(
  * Simple Git Desktop: a WinHTTP operation that failed. A timeout (ERROR_WINHTTP_TIMEOUT) is GIT_TIMEOUT, so the caller
  * tells it by the code and not by the words of a system message; anything else is the usual OS error.
  */
-static int winhttp_failure(const char *what, DWORD code)
+static int winhttp_failure(int error, const char *what, DWORD code)
 {
+	/* (its message is set) */
+	if (error == GIT_EUSER)
+		return error;
+
 	if (code == ERROR_WINHTTP_TIMEOUT) {
 		git_error_set(GIT_ERROR_HTTP, "the request timed out (%s)", what);
 		return GIT_TIMEOUT;
@@ -838,13 +1060,16 @@ static int winhttp_failure(const char *what, DWORD code)
  * after a replayed POST, say) makes the write fail with "The parameter is incorrect"; the answer is what the person needs.
  * When the response can be read and is not a 200, the error is the usual "request failed with status code".
  */
-static int winhttp_write_failure(HINTERNET request, const char *what, DWORD code)
+static int winhttp_write_failure(winhttp_stream *s, int error, const char *what, DWORD code)
 {
 	DWORD status_code = 0, status_code_length = sizeof(status_code);
 
+	if (error == GIT_EUSER)
+		return error;
+
 	if (code != ERROR_WINHTTP_TIMEOUT &&
-		WinHttpReceiveResponse(request, 0) &&
-		WinHttpQueryHeaders(request,
+		(error = winhttp_receive_response(s)) == 0 &&
+		WinHttpQueryHeaders(s->request,
 			WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
 			WINHTTP_HEADER_NAME_BY_INDEX,
 			&status_code, &status_code_length,
@@ -854,46 +1079,76 @@ static int winhttp_write_failure(HINTERNET request, const char *what, DWORD code
 		return -1;
 	}
 
-	return winhttp_failure(what, code);
+	return winhttp_failure(error, what, code);
 }
 
-static int write_chunk(HINTERNET request, const char *buffer, size_t len)
+/* Sends what is in the exchange's buffer. */
+static int send_buffer(winhttp_stream *s, size_t len, const char *what)
 {
-	DWORD bytes_written;
-	git_str buf = GIT_STR_INIT;
+	winhttp_exchange *x = s->exchange;
+	int error;
 
-	/* Chunk header */
-	git_str_printf(&buf, "%"PRIXZ"\r\n", len);
+	if ((error = winhttp_begin(s)) < 0 ||
+	    (error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false)) < 0)
+		return winhttp_write_failure(s, error, what, GetLastError());
 
-	if (git_str_oom(&buf))
-		return -1;
+	GIT_ASSERT(x->bytes == (DWORD)len);
+	return 0;
+}
 
-	if (!WinHttpWriteData(request,
-		git_str_cstr(&buf),	(DWORD)git_str_len(&buf),
-		&bytes_written)) {
-		git_str_dispose(&buf);
-		return winhttp_write_failure(request, "failed to write chunk header", GetLastError());
-	}
+/* Fills the exchange's buffer, and sends it whenever it is full. */
+static int send_buffered(winhttp_stream *s, size_t *filled, const char *data, size_t len, const char *what)
+{
+	int error;
 
-	git_str_dispose(&buf);
+	while (len > 0) {
+		size_t part = min(EXCHANGE_BUFFER_SIZE - *filled, len);
 
-	/* Chunk body */
-	if (!WinHttpWriteData(request,
-		buffer, (DWORD)len,
-		&bytes_written)) {
-		return winhttp_write_failure(request, "failed to write chunk", GetLastError());
-	}
+		memcpy(s->exchange->buffer + *filled, data, part);
+		*filled += part;
+		data += part;
+		len -= part;
+
+		if (*filled == EXCHANGE_BUFFER_SIZE) {
+			if ((error = send_buffer(s, *filled, what)) < 0)
+				return error;
 
-	/* Chunk footer */
-	if (!WinHttpWriteData(request,
-		"\r\n", 2,
-		&bytes_written)) {
-		return winhttp_write_failure(request, "failed to write chunk footer", GetLastError());
+			*filled = 0;
+		}
 	}
 
 	return 0;
 }
 
+static int send_data(winhttp_stream *s, const char *data, size_t len)
+{
+	size_t filled = 0;
+	int error;
+
+	if ((error = send_buffered(s, &filled, data, len, "failed to write data")) < 0)
+		return error;
+
+	return filled ? send_buffer(s, filled, "failed to write data") : 0;
+}
+
+/* (its size, its bytes and its end in one piece: one wait for each chunk) */
+static int write_chunk(winhttp_stream *s, const char *buffer, size_t len)
+{
+	const char *what = "failed to write chunk";
+	char header[32];
+	size_t filled = 0;
+	int error;
+
+	p_snprintf(header, sizeof(header), "%"PRIXZ"\r\n", len);
+
+	if ((error = send_buffered(s, &filled, header, strlen(header), what)) < 0 ||
+	    (error = send_buffered(s, &filled, buffer, len, what)) < 0 ||
+	    (error = send_buffered(s, &filled, "\r\n", 2, what)) < 0)
+		return error;
+
+	return filled ? send_buffer(s, filled, what) : 0;
+}
+
 static int winhttp_close_connection(winhttp_subtransport *t)
 {
 	int ret = 0;
@@ -919,45 +1174,53 @@ static int winhttp_close_connection(winhttp_subtransport *t)
 	return ret;
 }
 
+/* Simple Git Desktop: why TLS failed, said on the thread that waited. */
+static void set_secure_failure(DWORD status)
+{
+	if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_CN_INVALID))
+		git_error_set(GIT_ERROR_HTTP, "SSL certificate issued for different common name");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_DATE_INVALID))
+		git_error_set(GIT_ERROR_HTTP, "SSL certificate has expired");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA))
+		git_error_set(GIT_ERROR_HTTP, "SSL certificate signed by unknown CA");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CERT))
+		git_error_set(GIT_ERROR_HTTP, "SSL certificate is invalid");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REV_FAILED))
+		git_error_set(GIT_ERROR_HTTP, "certificate revocation check failed");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED))
+		git_error_set(GIT_ERROR_HTTP, "SSL certificate was revoked");
+	else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_SECURITY_CHANNEL_ERROR))
+		git_error_set(GIT_ERROR_HTTP, "security libraries could not be loaded");
+	else
+		git_error_set(GIT_ERROR_HTTP, "unknown security error %lu", status);
+}
+
+/* Simple Git Desktop: runs on WinHTTP's threads, so it touches the exchange only (see there). */
 static void CALLBACK winhttp_status(
-	HINTERNET connection,
+	HINTERNET handle,
 	DWORD_PTR ctx,
 	DWORD code,
 	LPVOID info,
 	DWORD info_len)
 {
-	DWORD status;
+	winhttp_exchange *x = (winhttp_exchange *)ctx;
+
+	/* (the connection's handle has none) */
+	if (!x)
+		return;
 
-	GIT_UNUSED(connection);
-	GIT_UNUSED(info_len);
+	InterlockedIncrement(&x->reports);
 
 	switch (code) {
 		case WINHTTP_CALLBACK_STATUS_SECURE_FAILURE:
-			status = *((DWORD *)info);
-
-			if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_CN_INVALID))
-				git_error_set(GIT_ERROR_HTTP, "SSL certificate issued for different common name");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_DATE_INVALID))
-				git_error_set(GIT_ERROR_HTTP, "SSL certificate has expired");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA))
-				git_error_set(GIT_ERROR_HTTP, "SSL certificate signed by unknown CA");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CERT))
-				git_error_set(GIT_ERROR_HTTP, "SSL certificate is invalid");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REV_FAILED))
-				git_error_set(GIT_ERROR_HTTP, "certificate revocation check failed");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED))
-				git_error_set(GIT_ERROR_HTTP, "SSL certificate was revoked");
-			else if ((status & WINHTTP_CALLBACK_STATUS_FLAG_SECURITY_CHANNEL_ERROR))
-				git_error_set(GIT_ERROR_HTTP, "security libraries could not be loaded");
-			else
-				git_error_set(GIT_ERROR_HTTP, "unknown security error %lu", status);
-
+			x->secure_failure = *((DWORD *)info);
 			break;
 
 		case WINHTTP_CALLBACK_STATUS_SENDING_REQUEST: {
-			winhttp_stream *s = (winhttp_stream *) ctx;
+			PCERT_CONTEXT cert_ctx = NULL;
+			DWORD cert_ctx_size = sizeof(cert_ctx);
 
-			s->status_sending_request_reached = 1;
+			InterlockedExchange(&x->sending_request_reached, 1);
 
 			/*
 			 * Simple Git Desktop: when the request is sent again after a certificate was accepted (its checks are off then,
@@ -966,29 +1229,52 @@ static void CALLBACK winhttp_status(
 			 * A proxy that has not opened TLS yet answers ERROR_WINHTTP_INCORRECT_HANDLE_STATE: nothing to compare
 			 * then, and the check after the request stays.
 			 */
-			if (s->accepted && s->accepted->size > 0 && s->request) {
-				PCERT_CONTEXT cert_ctx = NULL;
-				DWORD cert_ctx_size = sizeof(cert_ctx);
-
-				if (WinHttpQueryOption(s->request, WINHTTP_OPTION_SERVER_CERT_CONTEXT, &cert_ctx, &cert_ctx_size) &&
-					cert_ctx) {
-					int same = (s->accepted->size == cert_ctx->cbCertEncoded &&
-						memcmp(s->accepted->ptr, cert_ctx->pbCertEncoded, s->accepted->size) == 0);
+			if (x->accepted_certificate.size > 0 &&
+			    WinHttpQueryOption(handle, WINHTTP_OPTION_SERVER_CERT_CONTEXT, &cert_ctx, &cert_ctx_size) &&
+			    cert_ctx) {
+				int same = (x->accepted_certificate.size == cert_ctx->cbCertEncoded &&
+					memcmp(x->accepted_certificate.ptr, cert_ctx->pbCertEncoded, cert_ctx->cbCertEncoded) == 0);
 
-					CertFreeCertificateContext(cert_ctx);
+				CertFreeCertificateContext(cert_ctx);
 
-					if (!same) {
-						HINTERNET request = s->request;
-
-						s->another_certificate = 1;
-						s->request = NULL;
-						WinHttpCloseHandle(request);
-					}
+				if (!same) {
+					InterlockedExchange(&x->another_certificate, 1);
+					winhttp_exchange_close(x);
 				}
 			}
 
 			break;
 		}
+
+		case WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE:
+		case WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE:
+			SetEvent(x->completed);
+			break;
+
+		case WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE:
+			x->bytes = *((DWORD *)info);
+			SetEvent(x->completed);
+			break;
+
+		case WINHTTP_CALLBACK_STATUS_READ_COMPLETE:
+			x->bytes = info_len;
+			SetEvent(x->completed);
+			break;
+
+		case WINHTTP_CALLBACK_STATUS_REQUEST_ERROR:
+			x->error = ((WINHTTP_ASYNC_RESULT *)info)->dwError;
+			if (!x->error)
+				x->error = ERROR_WINHTTP_INTERNAL_ERROR;
+			SetEvent(x->completed);
+			break;
+
+		case WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING:
+			/* the last one; nobody is left waiting for a request that is gone */
+			if (!x->error)
+				x->error = ERROR_WINHTTP_OPERATION_CANCELLED;
+			SetEvent(x->completed);
+			winhttp_exchange_release(x);
+			break;
 	}
 }
 
@@ -1082,13 +1368,14 @@ static int winhttp_connect(
 	 * names one, which every request then sets (`winhttp_stream_connect`). With
 	 * upstream's WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, "no proxy" meant the one of
 	 * the machine (`netsh winhttp set proxy`), which Git does not read.
+	 * Asynchronous, so that Cancel ends a wait (see winhttp_exchange).
 	 */
 	t->session = WinHttpOpen(
 		wide_ua,
 		WINHTTP_ACCESS_TYPE_NO_PROXY,
 		WINHTTP_NO_PROXY_NAME,
 		WINHTTP_NO_PROXY_BYPASS,
-		0);
+		asynchronous ? WINHTTP_FLAG_ASYNC : 0);
 
 	if (!t->session) {
 		git_error_set(GIT_ERROR_OS, "failed to init WinHTTP");
@@ -1132,7 +1419,9 @@ static int winhttp_connect(
 	if (WinHttpSetStatusCallback(
 			t->connection,
 			winhttp_status,
-			WINHTTP_CALLBACK_FLAG_SECURE_FAILURE | WINHTTP_CALLBACK_FLAG_SEND_REQUEST,
+			WINHTTP_CALLBACK_FLAG_SECURE_FAILURE | WINHTTP_CALLBACK_FLAG_SEND_REQUEST |
+				WINHTTP_CALLBACK_FLAG_RESOLVE_NAME | WINHTTP_CALLBACK_FLAG_CONNECT_TO_SERVER |
+				WINHTTP_CALLBACK_FLAG_ALL_COMPLETIONS | WINHTTP_CALLBACK_FLAG_HANDLES,
 			0
 		) == WINHTTP_INVALID_STATUS_CALLBACK) {
 		git_error_set(GIT_ERROR_OS, "failed to set status callback");
@@ -1155,8 +1444,7 @@ on_error:
 
 static int do_send_request(winhttp_stream *s, size_t len, bool chunked)
 {
-	int attempts;
-	bool success;
+	int attempts, error = -1;
 
 	if (len > DWORD_MAX) {
 		SetLastError(ERROR_NOT_ENOUGH_MEMORY);
@@ -1164,23 +1452,20 @@ static int do_send_request(winhttp_stream *s, size_t len, bool chunked)
 	}
 
 	for (attempts = 0; attempts < 5; attempts++) {
-		if (chunked) {
-			success = WinHttpSendRequest(s->request,
-				WINHTTP_NO_ADDITIONAL_HEADERS, 0,
-				WINHTTP_NO_REQUEST_DATA, 0,
-				WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH, (DWORD_PTR)s);
-		} else {
-			success = WinHttpSendRequest(s->request,
-				WINHTTP_NO_ADDITIONAL_HEADERS, 0,
-				WINHTTP_NO_REQUEST_DATA, 0,
-				(DWORD)len, (DWORD_PTR)s);
-		}
+		if ((error = winhttp_begin(s)) < 0)
+			return error;
 
-		if (success || GetLastError() != (DWORD)SEC_E_BUFFER_TOO_SMALL)
+		error = winhttp_wait(s, WinHttpSendRequest(s->request,
+			WINHTTP_NO_ADDITIONAL_HEADERS, 0,
+			WINHTTP_NO_REQUEST_DATA, 0,
+			chunked ? WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH : (DWORD)len,
+			(DWORD_PTR)s->exchange), false);
+
+		if (error != -1 || GetLastError() != (DWORD)SEC_E_BUFFER_TOO_SMALL)
 			break;
 	}
 
-	return success ? 0 : -1;
+	return error;
 }
 
 static int send_request_loop(winhttp_stream *s, size_t len, bool chunked, git_str *accepted)
@@ -1196,21 +1481,24 @@ static int send_request_loop(winhttp_stream *s, size_t len, bool chunked, git_st
 		request_failed = 0;
 		if ((error = do_send_request(s, len, chunked)) < 0) {
 			send_request_error = GetLastError();
+			if (error == GIT_EUSER)
+				return error;
 			request_failed = 1;
 			switch (send_request_error) {
 				case ERROR_WINHTTP_SECURE_FAILURE:
 					cert_valid = 0;
+					set_secure_failure(s->exchange->secure_failure);
 					break;
 				case ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED:
 					client_cert_requested = 1;
 					break;
 				default:
-					if (s->another_certificate) {
+					if (s->exchange->another_certificate) {
 						git_error_set(GIT_ERROR_HTTP, "the server presented another certificate than the one that was accepted");
 						return GIT_ECERTIFICATE;
 					}
 
-					return winhttp_failure("failed to send request", send_request_error);
+					return winhttp_failure(error, "failed to send request", send_request_error);
 			}
 		}
 
@@ -1220,7 +1508,7 @@ static int send_request_loop(winhttp_stream *s, size_t len, bool chunked, git_st
 		 * since the request wasn't able to complete (e.g. proxy auth required)
 		 */
 		if (!cert_valid ||
-			(!request_failed && s->status_sending_request_reached)) {
+			(!request_failed && s->exchange->sending_request_reached)) {
 			git_error_clear();
 			if ((error = certificate_check(s, cert_valid, accepted)) < 0) {
 				if (git_error_last()->klass == GIT_ERROR_NONE)
@@ -1257,23 +1545,10 @@ static int send_request_loop(winhttp_stream *s, size_t len, bool chunked, git_st
 	return error;
 }
 
-static int send_request_with(winhttp_stream *s, size_t len, bool chunked, git_str *accepted)
-{
-	int error;
-
-	s->another_certificate = 0;
-	/* not reset afterwards: the callback checks the later legs of the exchange (WinHttpReceiveResponse) too */
-	s->accepted = accepted;
-	error = send_request_loop(s, len, chunked, accepted);
-
-	return error;
-}
-
 static int send_request(winhttp_stream *s, size_t len, bool chunked)
 {
-	/* each request starts with no accepted certificate; what it accepts stays until it has been answered */
-	git_str_clear(&s->accepted_certificate);
-	return send_request_with(s, len, chunked, &s->accepted_certificate);
+	/* each request starts with no accepted certificate (its exchange is new); what it accepts stays until it has been answered */
+	return send_request_loop(s, len, chunked, &s->exchange->accepted_certificate);
 }
 
 /*
@@ -1361,7 +1636,6 @@ static int winhttp_stream_read(
 {
 	winhttp_stream *s = (winhttp_stream *)stream;
 	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
-	DWORD dw_bytes_read;
 	char replay_count = 0;
 	int error;
 
@@ -1377,7 +1651,7 @@ replay:
 		return -1;
 
 	if (!s->received_response) {
-		DWORD status_code, status_code_length, content_type_length, bytes_written;
+		DWORD status_code, status_code_length, content_type_length;
 		char expected_content_type_8[MAX_CONTENT_TYPE_LEN];
 		wchar_t expected_content_type[MAX_CONTENT_TYPE_LEN], content_type[MAX_CONTENT_TYPE_LEN];
 
@@ -1394,17 +1668,14 @@ replay:
 
 			/* Flush, if necessary */
 			if (s->chunk_buffer_len > 0 &&
-				write_chunk(s->request, s->chunk_buffer, s->chunk_buffer_len) < 0)
-				return -1;
+				(error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
+				return error;
 
 			s->chunk_buffer_len = 0;
 
 			/* Write the final chunk. */
-			if (!WinHttpWriteData(s->request,
-				"0\r\n\r\n", 5,
-				&bytes_written)) {
-				return winhttp_write_failure(s->request, "failed to write final chunk", GetLastError());
-			}
+			if ((error = send_data(s, "0\r\n\r\n", 5)) < 0)
+				return error;
 		}
 		else if (s->post_body) {
 			char *buffer;
@@ -1421,8 +1692,6 @@ replay:
 			GIT_ERROR_CHECK_ALLOC(buffer);
 
 			while (len > 0) {
-				DWORD bytes_written;
-
 				if (!ReadFile(s->post_body, buffer,
 					min(CACHED_POST_BODY_BUF_SIZE, len),
 					&bytes_read, NULL) ||
@@ -1432,14 +1701,12 @@ replay:
 					return -1;
 				}
 
-				if (!WinHttpWriteData(s->request, buffer,
-					bytes_read, &bytes_written)) {
+				if ((error = send_data(s, buffer, bytes_read)) < 0) {
 					git__free(buffer);
-					return winhttp_write_failure(s->request, "failed to write data", GetLastError());
+					return error;
 				}
 
 				len -= bytes_read;
-				GIT_ASSERT(bytes_read == bytes_written);
 			}
 
 			git__free(buffer);
@@ -1449,9 +1716,8 @@ replay:
 			s->post_body = NULL;
 		}
 
-		if (!WinHttpReceiveResponse(s->request, 0)) {
-			return winhttp_failure("failed to receive response", GetLastError());
-		}
+		if ((error = winhttp_receive_response(s)) < 0)
+			return winhttp_failure(error, "failed to receive response", GetLastError());
 
 		/* Verify that we got a 200 back */
 		status_code_length = sizeof(status_code);
@@ -1648,15 +1914,16 @@ replay:
 		s->received_response = 1;
 	}
 
-	if (!WinHttpReadData(s->request,
-		(LPVOID)buffer,
-		(DWORD)buf_size,
-		&dw_bytes_read))
-	{
-		return winhttp_failure("failed to read data", GetLastError());
-	}
+	/* (without the number of bytes: an asynchronous request says it in winhttp_status) */
+	if ((error = winhttp_begin(s)) < 0 ||
+	    (error = winhttp_wait(s, WinHttpReadData(s->request,
+			s->exchange->buffer,
+			(DWORD)min(buf_size, EXCHANGE_BUFFER_SIZE),
+			moved_bytes(s)), true)) < 0)
+		return winhttp_failure(error, "failed to read data", GetLastError());
 
-	*bytes_read = dw_bytes_read;
+	memcpy(buffer, s->exchange->buffer, s->exchange->bytes);
+	*bytes_read = s->exchange->bytes;
 
 	return 0;
 }
@@ -1667,7 +1934,6 @@ static int winhttp_stream_write_single(
 	size_t len)
 {
 	winhttp_stream *s = (winhttp_stream *)stream;
-	DWORD bytes_written;
 	int error;
 
 	if (!s->request && winhttp_stream_connect(s) < 0)
@@ -1684,16 +1950,7 @@ static int winhttp_stream_write_single(
 
 	s->sent_request = 1;
 
-	if (!WinHttpWriteData(s->request,
-			(LPCVOID)buffer,
-			(DWORD)len,
-			&bytes_written)) {
-		return winhttp_failure("failed to write data", GetLastError());
-	}
-
-	GIT_ASSERT((DWORD)len == bytes_written);
-
-	return 0;
+	return send_data(s, buffer, len);
 }
 
 static int put_uuid_string(LPWSTR buffer, size_t buffer_len_cch)
@@ -1826,15 +2083,15 @@ static int winhttp_stream_write_chunked(
 	if (len > CACHED_POST_BODY_BUF_SIZE) {
 		/* Flush, if necessary */
 		if (s->chunk_buffer_len > 0) {
-			if (write_chunk(s->request, s->chunk_buffer, s->chunk_buffer_len) < 0)
-				return -1;
+			if ((error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
+				return error;
 
 			s->chunk_buffer_len = 0;
 		}
 
 		/* Write chunk directly */
-		if (write_chunk(s->request, buffer, len) < 0)
-			return -1;
+		if ((error = write_chunk(s, buffer, len)) < 0)
+			return error;
 	}
 	else {
 		/* Append as much to the buffer as we can */
@@ -1852,8 +2109,8 @@ static int winhttp_stream_write_chunked(
 
 		/* Is the buffer full? If so, then flush */
 		if (CACHED_POST_BODY_BUF_SIZE == s->chunk_buffer_len) {
-			if (write_chunk(s->request, s->chunk_buffer, s->chunk_buffer_len) < 0)
-				return -1;
+			if ((error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
+				return error;
 
 			s->chunk_buffer_len = 0;
 
@@ -1873,8 +2130,6 @@ static void winhttp_stream_free(git_smart_subtransport_stream *stream)
 	winhttp_stream *s = (winhttp_stream *)stream;
 
 	winhttp_stream_close(s);
-	s->accepted = NULL;
-	git_str_dispose(&s->accepted_certificate);
 	git__free(s);
 }
 
@@ -1892,10 +2147,6 @@ static int winhttp_stream_alloc(winhttp_subtransport *t, winhttp_stream **stream
 	s->parent.read = winhttp_stream_read;
 	s->parent.write = winhttp_stream_write_single;
 	s->parent.free = winhttp_stream_free;
-	{
-		git_str none = GIT_STR_INIT;
-		s->accepted_certificate = none;
-	}
 
 	*stream = s;
 
```

### 51. sys/stream.h, streams/socket.c and openssl.c, transports/http.c, httpclient.c, httpclient.h and httpparser.h (a push goes out on the list's connection)

A push asks for the server's list of references and then sends its request. Patch 14 gave that request a new connection always,
because a connection that was idle may have been closed without anybody having seen it, and a push must not be sent twice. With
a server 60 ms away that cost a push one round trip over http and two over https, which Git does not have.

It goes out on the connection of the list now (`may_reuse_connection`), when all of this is so:

- the request before it on this transport was the list for this push (`last_service`);
- the answer was HTTP/1.1, allowed another request, and was read to its end;
- its last byte came at most a second ago (`last_read`, the clock that is never set back);
- a look at the connection, without waiting, shows neither its end nor anything to be read (`is_quiet`). With TLS any byte
  counts, also a session ticket. A stream that cannot tell (none of ours) counts as not quiet.

Otherwise it gets a new one, as before: after a hook that took its time, or after a pack that took long to make.

Nothing pushed is sent again. `http_stream_write` repeats a request that failed on a used connection only when it asks for
objects; before this patch a push never came there. When a server closes the connection just after that look, the push fails,
where a new connection would have worked: as "may have reached the remote" once a part of the pack was sent. That is the price.

A push of one object, median seconds of 11 rounds in turns, a line of 30 ms each way, Git 2.56.1 and the engine both reading
the system's certificates and checking the server's (the load of the machine was 16 to 18). "Charged": the TCP handshake costs
its round trip, as on a real line.

| | Git | before | with this patch |
| --- | --- | --- | --- |
| https | 0.294 to 0.301 | 0.340 | 0.272 |
| https, charged | 0.317 to 0.320 | 0.465 | 0.331 |
| http | 0.187 to 0.193 | 0.163 | 0.162 |
| http, charged | 0.242 to 0.248 | 0.284 | 0.222 |

Windows has WinHTTP for this, which looks after its connections itself.

Test: `cargo test -p sgd_core --test native_push_connection` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; Linux and macOS).

```diff
--- a/libgit2/include/git2/sys/stream.h
+++ b/libgit2/include/git2/sys/stream.h
@@ -147,6 +147,13 @@
 
 	/** Free the stream. */
 	git_stream_free_cb free;
+
+	/**
+	 * Simple Git Desktop: 1 when the connection is open and nothing waits to
+	 * be read, as far as can be seen without waiting; 0 otherwise. Can be
+	 * NULL: then nobody can tell.
+	 */
+	int GIT_CALLBACK(is_quiet)(git_stream *stream);
 };
 
 typedef struct {
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -770,6 +770,22 @@
 	return st->owned ? git_stream_close(st->io) : 0;
 }
 
+#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
+/*
+ * Simple Git Desktop: any waiting byte counts, also one that is no answer (a
+ * session ticket, the alert that ends the connection).
+ */
+static int openssl_is_quiet(git_stream *stream)
+{
+	openssl_stream *st = (openssl_stream *) stream;
+
+	return st->connected &&
+	       !SSL_has_pending(st->ssl) &&
+	       !SSL_get_shutdown(st->ssl) &&
+	       st->io->is_quiet && st->io->is_quiet(st->io);
+}
+#endif
+
 static void openssl_free(git_stream *stream)
 {
 	openssl_stream *st = (openssl_stream *) stream;
@@ -821,6 +837,9 @@
 	st->parent.write = openssl_write;
 	st->parent.close = openssl_close;
 	st->parent.free = openssl_free;
+#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
+	st->parent.is_quiet = openssl_is_quiet;
+#endif
 
 	*out = (git_stream *) st;
 	return 0;
--- a/libgit2/src/libgit2/streams/socket.c
+++ b/libgit2/src/libgit2/streams/socket.c
@@ -567,6 +567,25 @@
 	return error;
 }
 
+/*
+ * Simple Git Desktop: the end of a connection makes its socket readable, as
+ * bytes do.
+ */
+static int socket_is_quiet(git_stream *stream)
+{
+	git_socket_stream *st = (git_socket_stream *) stream;
+	struct pollfd fd;
+
+	if (st->s == INVALID_SOCKET)
+		return 0;
+
+	fd.fd = st->s;
+	fd.events = POLLIN;
+	fd.revents = 0;
+
+	return p_poll(&fd, 1, 0) == 0;
+}
+
 static void socket_free(git_stream *stream)
 {
 	git_socket_stream *st = (git_socket_stream *) stream;
@@ -606,6 +625,7 @@
 	st->parent.read = socket_read;
 	st->parent.close = socket_close;
 	st->parent.free = socket_free;
+	st->parent.is_quiet = socket_is_quiet;
 	st->s = INVALID_SOCKET;
 
 	*out = (git_stream *) st;
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -64,6 +64,9 @@
 	http_server proxy;
 
 	git_http_client *http_client;
+
+	/* Simple Git Desktop: what the last request was for */
+	const http_service *last_service;
 } http_subtransport;
 
 static const http_service upload_pack_ls_service = {
@@ -422,11 +425,15 @@
 		 * Simple Git Desktop: what is pushed is sent once only. A
 		 * connection that was idle may be closed already, which shows
 		 * only after the request is on its way, so it gets a new one
-		 * (unless the sign-in belongs to the connection).
+		 * (unless the sign-in belongs to the connection, or the list
+		 * of references has only just come on it).
 		 */
 		request->new_connection = stream->service->chunked && !needs_probe(stream);
+		request->after_the_list = transport->last_service == &receive_pack_ls_service;
 	}
 
+	transport->last_service = stream->service;
+
 	return 0;
 }
 
@@ -602,8 +609,12 @@
 		if ((error = generate_request(&url, &request, stream, len)) < 0 ||
 		    (error = git_http_client_send_request(
 			transport->http_client, &request)) < 0) {
-			/* Simple Git Desktop: once more, on a new connection */
-			if (git_http_client_was_closed(transport->http_client)) {
+			/*
+			 * Simple Git Desktop: once more, on a new connection
+			 * (never what is pushed)
+			 */
+			if (!stream->service->chunked &&
+			    git_http_client_was_closed(transport->http_client)) {
 				git_error_clear();
 				continue;
 			}
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -129,7 +129,11 @@
 	 */
 	unsigned reused : 1,
 	         answered : 1,
-	         was_closed : 1;
+	         was_closed : 1,
+	         is_1_1 : 1; /* the last answer was HTTP/1.1 */
+
+	/* Simple Git Desktop: when the last byte came (git_time_monotonic) */
+	uint64_t last_read;
 
 	/* Temporary buffers to avoid extra mallocs */
 	git_str request_msg;
@@ -390,6 +394,7 @@
 
 	ctx->response->status = git_http_parser_status_code(parser);
 	ctx->client->keepalive = git_http_parser_keep_alive(parser);
+	ctx->client->is_1_1 = git_http_parser_is_1_1(parser);
 
 	/* Prepare for authentication */
 	collect_authinfo(&ctx->response->server_auth_schemetypes,
@@ -1177,6 +1182,28 @@
 	}
 }
 
+/*
+ * Simple Git Desktop: may this request go on the connection of the one before?
+ * What is pushed may only when the list of references has just come on it, and
+ * a look at it shows neither its end nor anything waiting (README.md, patch 51).
+ */
+#define GIT_HTTP_PUSH_IDLE_MAX 1000 /* milliseconds */
+
+static bool may_reuse_connection(
+	git_http_client *client,
+	git_http_request *request)
+{
+	git_stream *stream = client->server.stream;
+
+	if (!request->new_connection)
+		return true;
+
+	return request->after_the_list && client->is_1_1 &&
+	       !client->read_buf.size &&
+	       git_time_monotonic() - client->last_read <= GIT_HTTP_PUSH_IDLE_MAX &&
+	       stream && stream->is_quiet && stream->is_quiet(stream);
+}
+
 static int http_client_connect(
 	git_http_client *client,
 	git_http_request *request)
@@ -1190,7 +1217,7 @@
 	/* We're connected to our destination server; no need to reconnect */
 	if (client->connected && client->keepalive &&
 	    (client->state == NONE || client->state == DONE) &&
-	    !request->new_connection) {
+	    may_reuse_connection(client, request)) {
 		client->reused = 1;
 		return 0;
 	}
@@ -1276,9 +1303,10 @@
 
 	read_len = git_stream_read(stream, buf, max_len);
 
-	if (read_len > 0)
+	if (read_len > 0) {
 		client->answered = 1;
-	else
+		client->last_read = git_time_monotonic();
+	} else
 		connection_failed(client, (int)read_len);
 
 	if (read_len >= 0) {
--- a/libgit2/src/libgit2/transports/httpclient.h
+++ b/libgit2/src/libgit2/transports/httpclient.h
@@ -47,7 +47,8 @@
 	size_t content_length;             /**< Length of the POST body */
 	unsigned chunked : 1,              /**< Post with chunking */
 	         expect_continue : 1,      /**< Use expect/continue negotiation */
-	         new_connection : 1;       /**< Simple Git Desktop: not on a used one */
+	         new_connection : 1,       /**< Simple Git Desktop: not on a used one */
+	         after_the_list : 1;       /**< ... but for the one the list has just come on */
 } git_http_request;
 
 typedef struct {
--- a/libgit2/src/libgit2/transports/httpparser.h
+++ b/libgit2/src/libgit2/transports/httpparser.h
@@ -54,6 +54,7 @@
 
 # define git_http_parser_status_code(parser) parser->parser.status_code
 # define git_http_parser_keep_alive(parser) http_should_keep_alive(&parser->parser)
+# define git_http_parser_is_1_1(parser) (parser->parser.http_major == 1 && parser->parser.http_minor >= 1)
 # define git_http_parser_pause(parser) (http_parser_pause(&parser->parser, 1), 0)
 # define git_http_parser_resume(parser) http_parser_pause(&parser->parser, 0)
 # define git_http_parser_remain_after_pause(parser) 1
@@ -86,6 +87,7 @@
 
 # define git_http_parser_status_code(parser) parser->status_code
 # define git_http_parser_keep_alive(parser) llhttp_should_keep_alive(parser)
+# define git_http_parser_is_1_1(parser) (parser->http_major == 1 && parser->http_minor >= 1)
 # define git_http_parser_pause(parser) (llhttp_pause(parser), GIT_HTTP_PARSER_PAUSED)
 # define git_http_parser_resume(parser) llhttp_resume(parser)
 # define git_http_parser_remain_after_pause(parser) 0
```

### 49. config_file.c, config.h, repository.c and repository.h (`includeIf "worktree:"` and `"worktree/i:"`)

Git 2.56.1 includes a file when the working tree matches the pattern of `includeIf "worktree:<pattern>"` (`worktree/i:`
ignores case). libgit2 knew neither and passed over them without a word, so a name, an address or a signing key set that way
was missed. Both are followed, as `artifacts/nogit/design/behaviour-include-worktree.md` records them from runs of Git.
The repository's configuration is first read while the repository is being opened, before the working tree is known; when
such a condition was asked then, the files are read once more afterwards. `~name/` is not expanded (the application refuses
writes there).

Tests: `cargo test -p sgd_core --test config_context`, the tests named `include_if_worktree_*`.

```diff
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index 7440a442..6ee4d7b2 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -17,6 +17,7 @@
 #include "config_parse.h"
 #include "filebuf.h"
 #include "refdb.h"
+#include "repository.h"
 #include "regexp.h"
 #include "sysdir.h"
 #include "wildmatch.h"
@@ -720,13 +721,130 @@ out:
 
 }
 
+/*
+ * Simple Git Desktop: `worktree:` and `worktree/i:` compare the pattern with
+ * the real path of the working tree, without a slash at its end. What `./` or
+ * `~/` stands for is a real path too and is compared byte for byte, so that a
+ * folder with a `[` or a `*` in its name stays a name. A repository without a
+ * working tree matches nothing.
+ */
+static int do_match_worktree(
+	int *matches,
+	const git_repository *repo,
+	const char *cfg_file,
+	const char *condition,
+	bool case_insensitive)
+{
+	git_str folder = GIT_STR_INIT, literal = GIT_STR_INIT;
+	git_str pattern = GIT_STR_INIT, workdir = GIT_STR_INIT;
+	const char *rest = condition, *end;
+	int error = 0;
+
+	*matches = 0;
+
+	if (!git_repository_workdir(repo)) {
+		/* asked while the repository is being opened: see open */
+		((git_repository *) repo)->config_wants_workdir = 1;
+		return 0;
+	}
+
+	if (condition[0] == '.' && git_fs_path_is_dirsep(condition[1])) {
+		if ((error = git_fs_path_dirname_r(&folder, cfg_file)) < 0)
+			goto out;
+		rest = condition + 2;
+	} else if (condition[0] == '~' &&
+		   (git_fs_path_is_dirsep(condition[1]) || !condition[1])) {
+		if ((error = git_sysdir_expand_homedir_file(&folder, NULL)) < 0)
+			goto out;
+		rest = condition[1] ? condition + 2 : condition + 1;
+	}
+
+	if (folder.size) {
+		/* a folder that does not resolve is compared as it is written */
+		if (git_fs_path_prettify(&literal, folder.ptr, NULL) < 0) {
+			git_error_clear();
+			git_str_sets(&literal, folder.ptr);
+		}
+		while (literal.size > 1 && git_fs_path_is_dirsep(literal.ptr[literal.size - 1]))
+			git_str_truncate(&literal, literal.size - 1);
+		/* `~` alone is the home folder itself */
+		if (strcmp(condition, "~"))
+			git_str_putc(&literal, '/');
+		git_str_puts(&pattern, rest);
+	} else if (!git_fs_path_is_absolute(condition)) {
+		git_str_puts(&pattern, "**/");
+		git_str_puts(&pattern, condition);
+	} else {
+		git_str_puts(&pattern, condition);
+	}
+
+	/* a slash at the end of the whole stands for everything below */
+	end = pattern.size ? pattern.ptr + pattern.size - 1 :
+		literal.size ? literal.ptr + literal.size - 1 : NULL;
+	if (end && git_fs_path_is_dirsep(*end))
+		git_str_puts(&pattern, "**");
+
+	if (git_str_oom(&pattern) || git_str_oom(&literal)) {
+		error = -1;
+		goto out;
+	}
+
+	if (git_fs_path_prettify(&workdir, git_repository_workdir(repo), NULL) < 0) {
+		git_error_clear();
+		if ((error = git_str_sets(&workdir, git_repository_workdir(repo))) < 0)
+			goto out;
+	}
+	while (workdir.size > 1 && git_fs_path_is_dirsep(workdir.ptr[workdir.size - 1]))
+		git_str_truncate(&workdir, workdir.size - 1);
+
+	if (literal.size &&
+	    (workdir.size < literal.size ||
+	     (case_insensitive ?
+	      git__strncasecmp(workdir.ptr, literal.ptr, literal.size) :
+	      strncmp(workdir.ptr, literal.ptr, literal.size))))
+		goto out;
+
+	if (literal.size && !pattern.size)
+		*matches = workdir.size == literal.size;
+	else
+		*matches = wildmatch(git_str_cstr(&pattern), workdir.ptr + literal.size,
+				     WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0)) == WM_MATCH;
+
+out:
+	git_str_dispose(&folder);
+	git_str_dispose(&literal);
+	git_str_dispose(&pattern);
+	git_str_dispose(&workdir);
+	return error;
+}
+
+static int conditional_match_worktree(
+	int *matches,
+	const git_repository *repo,
+	const char *cfg_file,
+	const char *value)
+{
+	return do_match_worktree(matches, repo, cfg_file, value, false);
+}
+
+static int conditional_match_worktree_i(
+	int *matches,
+	const git_repository *repo,
+	const char *cfg_file,
+	const char *value)
+{
+	return do_match_worktree(matches, repo, cfg_file, value, true);
+}
+
 static const struct {
 	const char *prefix;
 	int (*matches)(int *matches, const git_repository *repo, const char *cfg, const char *value);
 } conditions[] = {
 	{ "gitdir:", conditional_match_gitdir },
 	{ "gitdir/i:", conditional_match_gitdir_i },
-	{ "onbranch:", conditional_match_onbranch }
+	{ "onbranch:", conditional_match_onbranch },
+	{ "worktree:", conditional_match_worktree },
+	{ "worktree/i:", conditional_match_worktree_i }
 };
 
 static int parse_conditional_include(config_file_parse_data *parse_data, const char *section, const char *file)
diff --git a/libgit2/src/libgit2/repository.c b/libgit2/src/libgit2/repository.c
index f064b061..98988887 100644
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -1222,6 +1222,12 @@ int git_repository_open_ext(
 		    ((error = load_config_data(repo, config)) < 0 ||
 		     (error = load_workdir(repo, config, &paths.workdir)) < 0))
 			goto cleanup;
+
+		/* Simple Git Desktop: `includeIf "worktree:"` was answered
+		 * before the working tree was known, so the files are read
+		 * again */
+		if (repo->config_wants_workdir && repo->workdir)
+			set_config(repo, NULL);
 	}
 
 	if ((error = repo_load_namespace(repo)) < 0)
diff --git a/libgit2/src/libgit2/repository.h b/libgit2/src/libgit2/repository.h
index 63b7994f..ccaef10b 100644
--- a/libgit2/src/libgit2/repository.h
+++ b/libgit2/src/libgit2/repository.h
@@ -157,7 +157,10 @@ struct git_repository {
 
 	unsigned use_env:1,
 	         is_bare:1,
-	         is_worktree:1;
+	         is_worktree:1,
+	         /* Simple Git Desktop: a condition asked for the working tree
+	          * before it was known (config_file.c) */
+	         config_wants_workdir:1;
 	git_oid_t oid_type;
 	git_refdb_t refdb_type;
 
```
Then: the folder for `./` is found with a function that returns a length, which ended the reading of the file that holds
such a condition when it did not apply.

```diff
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index 6b70cb04..d3805282 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -796,6 +796,9 @@ static int do_match_worktree(
 	if (condition[0] == '.' && git_fs_path_is_dirsep(condition[1])) {
 		if ((error = git_fs_path_dirname_r(&folder, cfg_file)) < 0)
 			goto out;
+		/* (it returns a length; anything but 0 from here ends the
+		 * reading of the file that holds the condition) */
+		error = 0;
 		rest = condition + 2;
 	} else if (condition[0] == '~' &&
 		   (git_fs_path_is_dirsep(condition[1]) || !condition[1])) {
```
Without a home folder a `~/` condition matches nothing and is no error.

```diff
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index d3805282..2023839c 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -802,8 +802,11 @@ static int do_match_worktree(
 		rest = condition + 2;
 	} else if (condition[0] == '~' &&
 		   (git_fs_path_is_dirsep(condition[1]) || !condition[1])) {
-		if ((error = git_sysdir_expand_homedir_file(&folder, NULL)) < 0)
+		/* without a home folder nothing matches, as Git has it */
+		if (git_sysdir_expand_homedir_file(&folder, NULL) < 0) {
+			git_error_clear();
 			goto out;
+		}
 		rest = condition[1] ? condition + 2 : condition + 1;
 	}
 
```
On Windows a pattern that begins with `/` names no drive: `"gitdir:/"` is `/**` and meets no folder `C:/...`, as Git for Windows
2.56.1 answers. `git_fs_path_is_absolute` asks there for a drive letter, so such a pattern got `**/` in front and met every
folder. Both conditions take their pattern from one function now, and a test asks it for the rule of Windows on every system
(`include_if_a_leading_slash_matches_no_folder_on_a_drive`).

```diff
diff --git a/libgit2/src/libgit2/config.h b/libgit2/src/libgit2/config.h
index a686df18..69a6196b 100644
--- a/libgit2/src/libgit2/config.h
+++ b/libgit2/src/libgit2/config.h
@@ -34,6 +34,18 @@ extern int git_config__find_xdg(git_str *path);
 extern int git_config__find_system(git_str *path);
 extern int git_config__find_programdata(git_str *path);
 
+/*
+ * Simple Git Desktop: whether the `gitdir:` pattern `condition` (not one with
+ * `./` or `~/`) matches `path`: 1, 0, or -1 when that is not known. `drives`
+ * is the rule of Windows, which a test can ask for on every system
+ * (tests/config_context.rs).
+ */
+extern int git_config__condition_matches(
+	const char *condition,
+	const char *path,
+	int case_insensitive,
+	int drives);
+
 extern int git_config_rename_section(
 	git_repository *repo,
 	const char *old_section_name,	/* eg "branch.dummy" */
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index 3ccb2ec1..e4084bf4 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -100,6 +100,60 @@ static int condition_match(int *matches, const char *pattern, const char *text,
 	*matches = result == WM_MATCH;
 	return result == WM_GIVEN_UP ? CONDITION_UNDECIDED : 0;
 }
+
+#ifdef GIT_WIN32
+# define CONDITION_DRIVES true
+#else
+# define CONDITION_DRIVES false
+#endif
+
+/*
+ * Simple Git Desktop: the pattern of a condition that names no folder by `./`
+ * or `~/`. Only one that starts at the top gets no doubled star and slash in
+ * front: with a slash, or with a drive letter where the system has `drives`.
+ * There a slash at the start is no drive, and such a pattern matches no folder
+ * of one; git_fs_path_is_absolute knows only the drive.
+ */
+static int condition_pattern(git_str *out, const char *condition, bool drives)
+{
+	bool top = condition[0] == '/' ||
+		(drives && git__isalpha(condition[0]) && condition[1] == ':' &&
+		 (condition[2] == '/' || condition[2] == '\\'));
+
+	if (!top)
+		git_str_puts(out, "**/");
+	return git_str_puts(out, condition);
+}
+
+/* A slash at the end stands for everything below. */
+static int condition_pattern_end(git_str *pattern, bool drives)
+{
+	char last = pattern->size ? pattern->ptr[pattern->size - 1] : '\0';
+
+	if (last == '/' || (drives && last == '\\'))
+		return git_str_puts(pattern, "**");
+	return 0;
+}
+
+int git_config__condition_matches(
+	const char *condition,
+	const char *path,
+	int case_insensitive,
+	int drives)
+{
+	git_str pattern = GIT_STR_INIT;
+	size_t taken = 0;
+	int matches = 0, error;
+
+	if ((error = condition_pattern(&pattern, condition, drives != 0)) == 0 &&
+	    (error = condition_pattern_end(&pattern, drives != 0)) == 0)
+		error = condition_match(&matches, pattern.ptr, path,
+			WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0), &taken);
+
+	git_str_dispose(&pattern);
+	return error ? -1 : matches;
+}
+
 static int config_file_read_buffer(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, const char *buf, size_t buflen, config_hasconfig *hasconfig);
 static int config_file_write(config_file_backend *cfg, const char *orig_key, const char *key, const git_regexp *preg, const char *value);
 static char *escape_value(const char *ptr);
@@ -685,14 +739,11 @@ static int do_match_gitdir(
 		git_str_joinpath(&pattern, pattern.ptr, condition + 2);
 	} else if (condition[0] == '~' && git_fs_path_is_dirsep(condition[1]))
 		git_sysdir_expand_homedir_file(&pattern, condition + 1);
-	else if (!git_fs_path_is_absolute(condition))
-		git_str_joinpath(&pattern, "**", condition);
 	else
-		git_str_sets(&pattern, condition);
+		condition_pattern(&pattern, condition, CONDITION_DRIVES);
 
 	/* the pattern as it has become: an empty condition is "**" and a slash */
-	if (pattern.size && git_fs_path_is_dirsep(pattern.ptr[pattern.size - 1]))
-		git_str_puts(&pattern, "**");
+	condition_pattern_end(&pattern, CONDITION_DRIVES);
 
 	if (git_str_oom(&pattern)) {
 		error = -1;
@@ -866,11 +917,8 @@ static int do_match_worktree(
 		if (strcmp(condition, "~"))
 			git_str_putc(&literal, '/');
 		git_str_puts(&pattern, rest);
-	} else if (!git_fs_path_is_absolute(condition)) {
-		git_str_puts(&pattern, "**/");
-		git_str_puts(&pattern, condition);
 	} else {
-		git_str_puts(&pattern, condition);
+		condition_pattern(&pattern, condition, CONDITION_DRIVES);
 	}
 
 	/* a slash at the end of the whole stands for everything below */
```

### 53. config_file.c, repository.c and repository.h (`includeIf "hasconfig:remote.*.url:<pattern>"`)

Git includes such a file when a remote URL of any configuration file matches the pattern (git-config's documentation,
"Conditional includes"). libgit2 passed over the line, so the name, address or signing key meant for a host was missed.

- The first such line of a read makes the system, global, repository and `config.worktree` files be read once more, only
  to learn every `remote.<name>.url`. A read without such a line reads nothing twice.
- That pass follows every `includeIf` that applies, and every `hasconfig:` one whether it applies or not: a remote URL in
  a file brought in that way stops the read, as it stops Git, and so does a remote URL without a value. The message names
  the file and the key, never the URL.
- The list is kept for the one read. The files of that pass are watched like included files, so that a change of any of
  them reads the file with the condition again.
- The URL is compared as written (not after `url.<base>.insteadOf`), with the rules of a path pattern (`wildmatch`).

Tests: `cargo test -p sgd_core --test config_context`, the tests named `include_if_hasconfig_*`.

```diff
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index 6ee4d7b2..6b70cb04 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -29,6 +29,9 @@
 #define CONFIG_FILE_TYPE "file"
 
 typedef struct config_file {
+	/* Simple Git Desktop: a file read for the URLs of `hasconfig:` is
+	 * watched like an included one, also while it is not there */
+	bool watched, absent;
 	git_futils_filestamp stamp;
 	unsigned char checksum[GIT_HASH_SHA256_SIZE];
 	char *path;
@@ -51,16 +54,30 @@ typedef struct {
 	config_file file;
 } config_file_backend;
 
+/*
+ * Simple Git Desktop: what `includeIf "hasconfig:remote.*.url:"` needs. The
+ * first such condition of a read makes all configuration files be read once
+ * more for the remote URLs they set (`scanning`), and the list is kept for
+ * the rest of that read only, so that it is made again whenever the file is.
+ */
+typedef struct {
+	bool scanning;
+	unsigned int conditional; /* includeIf lines that lead to here */
+	bool scanned;
+	git_vector urls;
+} config_hasconfig;
+
 typedef struct {
 	const git_repository *repo;
+	config_hasconfig *hasconfig;
 	config_file *file;
 	git_config_list *config_list;
 	git_config_level_t level;
 	unsigned int depth;
 } config_file_parse_data;
 
-static int config_file_read(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth);
-static int config_file_read_buffer(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, const char *buf, size_t buflen);
+static int config_file_read(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, config_hasconfig *hasconfig);
+static int config_file_read_buffer(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, const char *buf, size_t buflen, config_hasconfig *hasconfig);
 static int config_file_write(config_file_backend *cfg, const char *orig_key, const char *key, const git_regexp *preg, const char *value);
 static char *escape_value(const char *ptr);
 
@@ -102,9 +119,20 @@ static void config_file_clear(config_file *file)
 	git__free(file->path);
 }
 
+static void config_hasconfig_dispose(config_hasconfig *hasconfig)
+{
+	git_vector_dispose_deep(&hasconfig->urls);
+}
+
+static bool config_file_readable(const char *path)
+{
+	return git_fs_path_exists(path) && p_access(path, R_OK) == 0;
+}
+
 static int config_file_open(git_config_backend *cfg, git_config_level_t level, const git_repository *repo)
 {
 	config_file_backend *b = GIT_CONTAINER_OF(cfg, config_file_backend, parent);
+	config_hasconfig hasconfig = { 0 };
 	int res;
 
 	b->level = level;
@@ -125,7 +153,10 @@ static int config_file_open(git_config_backend *cfg, git_config_level_t level, c
 	if (p_access(b->file.path, R_OK) < 0)
 		return GIT_ENOTFOUND;
 
-	if (res < 0 || (res = config_file_read(b->config_list, repo, &b->file, level, 0)) < 0) {
+	res = config_file_read(b->config_list, repo, &b->file, level, 0, &hasconfig);
+	config_hasconfig_dispose(&hasconfig);
+
+	if (res < 0) {
 		git_config_list_free(b->config_list);
 		b->config_list = NULL;
 	}
@@ -143,6 +174,15 @@ static int config_file_is_modified(int *modified, config_file *file)
 
 	*modified = 0;
 
+	if (file->watched) {
+		if (config_file_readable(file->path) == file->absent) {
+			*modified = 1;
+			return 0;
+		}
+		if (file->absent)
+			return 0;
+	}
+
 	if (!git_futils_filestamp_check(&file->stamp, file->path))
 		goto check_includes;
 
@@ -209,18 +249,20 @@ static int config_file_refresh_from_buffer(git_config_backend *cfg, const char *
 {
 	config_file_backend *b = GIT_CONTAINER_OF(cfg, config_file_backend, parent);
 	git_config_list *config_list = NULL;
+	config_hasconfig hasconfig = { 0 };
 	int error;
 
 	config_file_clear_includes(b);
 
 	if ((error = git_config_list_new(&config_list)) < 0 ||
 	    (error = config_file_read_buffer(config_list, b->repo, &b->file,
-					     b->level, 0, buf, buflen)) < 0 ||
+					     b->level, 0, buf, buflen, &hasconfig)) < 0 ||
 	    (error = config_file_set_entries(cfg, config_list)) < 0)
 		goto out;
 
 	config_list = NULL;
 out:
+	config_hasconfig_dispose(&hasconfig);
 	git_config_list_free(config_list);
 	return error;
 }
@@ -229,6 +271,7 @@ static int config_file_refresh(git_config_backend *cfg)
 {
 	config_file_backend *b = GIT_CONTAINER_OF(cfg, config_file_backend, parent);
 	git_config_list *config_list = NULL;
+	config_hasconfig hasconfig = { 0 };
 	int error, modified;
 
 	if (cfg->readonly)
@@ -243,12 +286,13 @@ static int config_file_refresh(git_config_backend *cfg)
 	config_file_clear_includes(b);
 
 	if ((error = git_config_list_new(&config_list)) < 0 ||
-	    (error = config_file_read(config_list, b->repo, &b->file, b->level, 0)) < 0 ||
+	    (error = config_file_read(config_list, b->repo, &b->file, b->level, 0, &hasconfig)) < 0 ||
 	    (error = config_file_set_entries(cfg, config_list)) < 0)
 		goto out;
 
 	config_list = NULL;
 out:
+	config_hasconfig_dispose(&hasconfig);
 	git_config_list_free(config_list);
 
 	return (error == GIT_ENOTFOUND) ? 0 : error;
@@ -590,7 +634,8 @@ static int parse_include(config_file_parse_data *parse_data, const char *file)
 	include->path = git_str_detach(&path);
 
 	result = config_file_read(parse_data->config_list, parse_data->repo, include,
-				  parse_data->level, parse_data->depth+1);
+				  parse_data->level, parse_data->depth+1,
+				  parse_data->hasconfig);
 
 	if (result == GIT_ENOTFOUND) {
 		git_error_clear();
@@ -847,13 +892,103 @@ static const struct {
 	{ "worktree/i:", conditional_match_worktree_i }
 };
 
+/* Simple Git Desktop: the remote URLs of every configuration file */
+static int config_hasconfig_scan(config_file_parse_data *parse_data)
+{
+	config_hasconfig scan = { 0 };
+	git_str paths[GIT_REPOSITORY_CONFIG_FILES] = { GIT_STR_INIT };
+	size_t i;
+	int error;
+
+	if (parse_data->hasconfig->scanned)
+		return 0;
+
+	scan.scanning = true;
+
+	if ((error = git_repository__config_files(paths, parse_data->repo)) < 0)
+		goto out;
+
+	for (i = 0; i < GIT_REPOSITORY_CONFIG_FILES; i++) {
+		git_config_list *list = NULL;
+		config_file *node;
+
+		if (!paths[i].size)
+			continue;
+
+		node = git_array_alloc(parse_data->file->includes);
+		GIT_ERROR_CHECK_ALLOC(node);
+		memset(node, 0, sizeof(*node));
+		git_array_init(node->includes);
+		node->path = git_str_detach(&paths[i]);
+		node->watched = true;
+		node->absent = !config_file_readable(node->path);
+
+		if (node->absent)
+			continue;
+
+		if ((error = git_config_list_new(&list)) < 0)
+			goto out;
+
+		error = config_file_read(list, parse_data->repo, node,
+					 parse_data->level, 0, &scan);
+		git_config_list_free(list);
+
+		if (error < 0)
+			goto out;
+	}
+
+	git_vector_swap(&parse_data->hasconfig->urls, &scan.urls);
+	parse_data->hasconfig->scanned = true;
+
+out:
+	for (i = 0; i < GIT_REPOSITORY_CONFIG_FILES; i++)
+		git_str_dispose(&paths[i]);
+	config_hasconfig_dispose(&scan);
+	return error;
+}
+
+/*
+ * Simple Git Desktop: what Git does not allow beside `hasconfig:`. The URL is
+ * not put into a message: it may hold a password.
+ */
+static int config_hasconfig_collect(
+	config_file_parse_data *parse_data,
+	const char *name,
+	const char *value)
+{
+	char *url;
+
+	if (git__prefixcmp(name, "remote.") || git__suffixcmp(name, ".url") ||
+	    strlen(name) <= strlen("remote.url"))
+		return 0;
+
+	if (parse_data->hasconfig->conditional) {
+		git_error_set(GIT_ERROR_CONFIG,
+			"'%s' is brought in by includeIf and sets %s, which Git does not allow beside includeIf \"hasconfig:\"",
+			parse_data->file->path, name);
+		return -1;
+	}
+
+	if (!value) {
+		git_error_set(GIT_ERROR_CONFIG, "'%s' sets %s without a value",
+			parse_data->file->path, name);
+		return -1;
+	}
+
+	url = git__strdup(value);
+	GIT_ERROR_CHECK_ALLOC(url);
+
+	return git_vector_insert(&parse_data->hasconfig->urls, url);
+}
+
 static int parse_conditional_include(config_file_parse_data *parse_data, const char *section, const char *file)
 {
+	static const char hasconfig[] = "hasconfig:remote.*.url:";
 	char *condition;
 	size_t section_len, i;
 	int error = 0, matches;
 
-	if (!parse_data->repo || !file)
+	if (!file)
 		return 0;
 
 	section_len = strlen(section);
@@ -870,7 +1005,25 @@ static int parse_conditional_include(config_file_parse_data *parse_data, const c
 
 	GIT_ERROR_CHECK_ALLOC(condition);
 
-	for (i = 0; i < ARRAY_SIZE(conditions); i++) {
+	matches = 0;
+
+	if (!git__prefixcmp(condition, hasconfig)) {
+		/* the pass for the URLs follows it whether it matches or not,
+		 * to see that the file sets none */
+		if (parse_data->hasconfig->scanning) {
+			matches = 1;
+		} else if ((error = config_hasconfig_scan(parse_data)) == 0) {
+			const char *url;
+
+			git_vector_foreach (&parse_data->hasconfig->urls, i, url) {
+				if (wildmatch(condition + strlen(hasconfig), url,
+					      WM_PATHNAME) == WM_MATCH)
+					matches = 1;
+			}
+		}
+	}
+
+	for (i = 0; parse_data->repo && i < ARRAY_SIZE(conditions); i++) {
 		if (git__prefixcmp(condition, conditions[i].prefix))
 			continue;
 
@@ -878,14 +1031,17 @@ static int parse_conditional_include(config_file_parse_data *parse_data, const c
 						   parse_data->repo,
 						   parse_data->file->path,
 						   condition + strlen(conditions[i].prefix))) < 0)
-			break;
-
-		if (matches)
-			error = parse_include(parse_data, file);
+			matches = 0;
 
 		break;
 	}
 
+	if (!error && matches) {
+		parse_data->hasconfig->conditional++;
+		error = parse_include(parse_data, file);
+		parse_data->hasconfig->conditional--;
+	}
+
 	git__free(condition);
 	return error;
 }
@@ -957,6 +1113,8 @@ static int read_on_variable(
 	else if (!git__prefixcmp(entry->base.entry.name, "includeif.") &&
 	         !git__suffixcmp(entry->base.entry.name, ".path"))
 		result = parse_conditional_include(parse_data, entry->base.entry.name, entry->base.entry.value);
+	else if (parse_data->hasconfig->scanning)
+		result = config_hasconfig_collect(parse_data, entry->base.entry.name, entry->base.entry.value);
 
 	return result;
 }
@@ -968,7 +1126,8 @@ static int config_file_read_buffer(
 	git_config_level_t level,
 	int depth,
 	const char *buf,
-	size_t buflen)
+	size_t buflen,
+	config_hasconfig *hasconfig)
 {
 	config_file_parse_data parse_data;
 	git_config_parser reader;
@@ -990,6 +1149,7 @@ static int config_file_read_buffer(
 	}
 
 	parse_data.repo = repo;
+	parse_data.hasconfig = hasconfig;
 	parse_data.file = file;
 	parse_data.config_list = config_list;
 	parse_data.level = level;
@@ -1006,7 +1166,8 @@ static int config_file_read(
 	const git_repository *repo,
 	config_file *file,
 	git_config_level_t level,
-	int depth)
+	int depth,
+	config_hasconfig *hasconfig)
 {
 	git_str contents = GIT_STR_INIT;
 	struct stat st;
@@ -1025,7 +1186,7 @@ static int config_file_read(
 		goto out;
 
 	if ((error = config_file_read_buffer(config_list, repo, file, level, depth,
-					     contents.ptr, contents.size)) < 0)
+					     contents.ptr, contents.size, hasconfig)) < 0)
 		goto out;
 
 out:
diff --git a/libgit2/src/libgit2/repository.c b/libgit2/src/libgit2/repository.c
index 98988887..d48cccb9 100644
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -1472,6 +1472,36 @@ GIT_INLINE(int) config_path_global(git_str *out, bool use_env)
 	return 0;
 }
 
+int git_repository__config_files(
+	git_str paths[GIT_REPOSITORY_CONFIG_FILES],
+	const git_repository *repo)
+{
+	bool use_env = repo && repo->use_env;
+	git_config *local = NULL;
+	bool has_worktree = false;
+	int error;
+
+	if ((error = config_path_system(&paths[0], use_env)) < 0 ||
+	    (error = config_path_global(&paths[1], use_env)) < 0)
+		return error;
+
+	git_config__find_xdg(&paths[2]);
+	git_error_clear();
+
+	if (!repo)
+		return 0;
+
+	if ((error = git_repository__item_path(&paths[3], repo, GIT_REPOSITORY_ITEM_CONFIG)) < 0 ||
+	    (error = git_config_open_ondisk(&local, paths[3].ptr)) < 0)
+		return error == GIT_ENOTFOUND ? 0 : error;
+
+	if ((error = has_config_worktree(&has_worktree, local)) == 0 && has_worktree)
+		error = git_repository__item_path(&paths[4], repo, GIT_REPOSITORY_ITEM_WORKTREE_CONFIG);
+
+	git_config_free(local);
+	return error;
+}
+
 int git_repository_config__weakptr(git_config **out, git_repository *repo)
 {
 	int error = 0;
diff --git a/libgit2/src/libgit2/repository.h b/libgit2/src/libgit2/repository.h
index ccaef10b..a83b0ba8 100644
--- a/libgit2/src/libgit2/repository.h
+++ b/libgit2/src/libgit2/repository.h
@@ -285,4 +285,11 @@ int git_repository__set_objectformat(
 	git_repository *repo,
 	git_oid_t oid_type);
 
+/* Simple Git Desktop: the files that the configuration of `repo` is read from
+ * (none of its own where `repo` is NULL); an empty one is not there */
+#define GIT_REPOSITORY_CONFIG_FILES 5
+int git_repository__config_files(
+	git_str paths[GIT_REPOSITORY_CONFIG_FILES],
+	const git_repository *repo);
+
 #endif
```

The patterns of a read's conditions are matched for at most twenty million steps (`condition_match`, all four places). Without a limit
a pattern with many stars beside a long text does not end. A condition given up includes nothing and leaves the entry
`includeif.<condition>.sgdundecided`; the application then writes nothing, as with a condition it does not follow.

```diff
--- a/libgit2/src/util/wildmatch.h
+++ b/libgit2/src/util/wildmatch.h
@@ -17,7 +17,14 @@
 #define WM_MATCH 0
 #define WM_ABORT_ALL -1
 #define WM_ABORT_TO_STARSTAR -2
+#define WM_GIVEN_UP -3
 
 int wildmatch(const char *pattern, const char *text, unsigned int flags);
 
+/*
+ * The same, given up after `steps` characters looked at: a pattern with many
+ * stars can need more than any computer has. WM_GIVEN_UP then.
+ */
+int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t steps);
+
 #endif
--- a/libgit2/src/util/wildmatch.c
+++ b/libgit2/src/util/wildmatch.c
@@ -93,8 +93,11 @@
 #define ISUPPER(c) (ISASCII(c) && isupper(c))
 #define ISXDIGIT(c) (ISASCII(c) && isxdigit(c))
 
+/* one step taken; with none left the whole match is given up */
+#define STEP(steps) do { if (!*(steps)) return WM_ABORT_ALL; --*(steps); } while (0)
+
 /* Match pattern "p" against "text" */
-static int dowild(const uchar *p, const uchar *text, unsigned int flags)
+static int dowild(const uchar *p, const uchar *text, unsigned int flags, size_t *steps)
 {
 	uchar p_ch;
 	const uchar *pattern = p;
@@ -102,6 +105,7 @@
 	for ( ; (p_ch = *p) != '\0'; text++, p++) {
 		int matched, match_slash, negated;
 		uchar t_ch, prev_ch;
+		STEP(steps);
 		if ((t_ch = *text) == '\0' && p_ch != '*')
 			return WM_ABORT_ALL;
 		if ((flags & WM_CASEFOLD) && ISUPPER(t_ch))
@@ -143,7 +147,7 @@
 					 * both foo/bar and foo/a/bar.
 					 */
 					if (p[0] == '/' &&
-					    dowild(p + 1, text, flags) == WM_MATCH)
+					    dowild(p + 1, text, flags, steps) == WM_MATCH)
 						return WM_MATCH;
 					match_slash = 1;
 				} else /* WM_PATHNAME is set */
@@ -175,6 +179,7 @@
 			while (1) {
 				if (t_ch == '\0')
 					break;
+				STEP(steps);
 				/*
 				 * Try to advance faster when an asterisk is
 				 * followed by a literal. We know in this case
@@ -193,12 +198,13 @@
 							t_ch = tolower(t_ch);
 						if (t_ch == p_ch)
 							break;
+						STEP(steps);
 						text++;
 					}
 					if (t_ch != p_ch)
 						return WM_NOMATCH;
 				}
-				if ((matched = dowild(p, text, flags)) != WM_NOMATCH) {
+				if ((matched = dowild(p, text, flags, steps)) != WM_NOMATCH) {
 					if (!match_slash || matched != WM_ABORT_TO_STARSTAR)
 						return matched;
 				} else if (!match_slash && t_ch == '/')
@@ -316,5 +322,14 @@
 /* Match the "pattern" against the "text" string. */
 int wildmatch(const char *pattern, const char *text, unsigned int flags)
 {
-	return dowild((const uchar*)pattern, (const uchar*)text, flags);
+	size_t steps = SIZE_MAX;
+
+	return dowild((const uchar*)pattern, (const uchar*)text, flags, &steps);
 }
+
+int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t steps)
+{
+	int result = dowild((const uchar*)pattern, (const uchar*)text, flags, &steps);
+
+	return (result != WM_MATCH && !steps) ? WM_GIVEN_UP : result;
+}
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -77,6 +77,23 @@
 } config_file_parse_data;
 
 static int config_file_read(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, config_hasconfig *hasconfig);
+
+/*
+ * Simple Git Desktop: no pattern of an `includeIf` is matched for longer. A
+ * condition given up includes nothing and leaves an entry
+ * `includeif.<condition>.sgdundecided` beside its file's, by which the
+ * application knows that it does not know what the file says.
+ */
+#define CONDITION_STEPS 20000000
+#define CONDITION_UNDECIDED 0x5347
+
+static int condition_match(int *matches, const char *pattern, const char *text, unsigned int flags)
+{
+	int result = wildmatch_within(pattern, text, flags, CONDITION_STEPS);
+
+	*matches = result == WM_MATCH;
+	return result == WM_GIVEN_UP ? CONDITION_UNDECIDED : 0;
+}
 static int config_file_read_buffer(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, const char *buf, size_t buflen, config_hasconfig *hasconfig);
 static int config_file_write(config_file_backend *cfg, const char *orig_key, const char *key, const git_regexp *preg, const char *value);
 static char *escape_value(const char *ptr);
@@ -679,8 +696,8 @@
 	if (git_fs_path_is_dirsep(gitdir.ptr[gitdir.size - 1]))
 		git_str_truncate(&gitdir, gitdir.size - 1);
 
-	*matches = wildmatch(pattern.ptr, gitdir.ptr,
-			     WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0)) == WM_MATCH;
+	error = condition_match(matches, pattern.ptr, gitdir.ptr,
+				WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0));
 out:
 	git_str_dispose(&pattern);
 	git_str_dispose(&gitdir);
@@ -754,7 +771,7 @@
 	    (error = git_str_puts(&buf, "**")) < 0)
 		goto out;
 
-	*matches = wildmatch(buf.ptr, reference.ptr, WM_PATHNAME) == WM_MATCH;
+	error = condition_match(matches, buf.ptr, reference.ptr, WM_PATHNAME);
 
 out:
 	git_str_dispose(&reference);
@@ -858,8 +875,8 @@
 	if (literal.size && !pattern.size)
 		*matches = workdir.size == literal.size;
 	else
-		*matches = wildmatch(git_str_cstr(&pattern), workdir.ptr + literal.size,
-				     WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0)) == WM_MATCH;
+		error = condition_match(matches, git_str_cstr(&pattern), workdir.ptr + literal.size,
+					WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0));
 
 out:
 	git_str_dispose(&folder);
@@ -987,9 +1004,36 @@
 	return git_vector_insert(&parse_data->hasconfig->urls, url);
 }
 
+static int config_condition_undecided(config_file_parse_data *parse_data, const char *condition)
+{
+	git_str name = GIT_STR_INIT;
+	git_config_list_entry *entry;
+
+	if (git_str_printf(&name, "includeif.%s.sgdundecided", condition) < 0)
+		return -1;
+
+	entry = git__calloc(1, sizeof(git_config_list_entry));
+	GIT_ERROR_CHECK_ALLOC(entry);
+
+	entry->base.entry.name = git_str_detach(&name);
+	entry->base.entry.value = git__strdup("");
+	GIT_ERROR_CHECK_ALLOC(entry->base.entry.value);
+	entry->base.entry.backend_type = git_config_list_add_string(parse_data->config_list, CONFIG_FILE_TYPE);
+	GIT_ERROR_CHECK_ALLOC(entry->base.entry.backend_type);
+	entry->base.entry.origin_path = git_config_list_add_string(parse_data->config_list, parse_data->file->path);
+	GIT_ERROR_CHECK_ALLOC(entry->base.entry.origin_path);
+	entry->base.entry.level = parse_data->level;
+	entry->base.entry.include_depth = parse_data->depth;
+	entry->base.free = git_config_list_entry_free;
+	entry->config_list = parse_data->config_list;
+
+	return git_config_list_append(parse_data->config_list, entry);
+}
+
 static int parse_conditional_include(config_file_parse_data *parse_data, const char *section, const char *file)
 {
 	static const char hasconfig[] = "hasconfig:remote.*.url:";
+	int undecided = 0;
 	char *condition;
 	size_t section_len, i;
 	int error = 0, matches;
@@ -1022,9 +1066,12 @@
 			const char *url;
 
 			git_vector_foreach (&parse_data->hasconfig->urls, i, url) {
-				if (wildmatch(condition + strlen(hasconfig), url,
-					      WM_PATHNAME) == WM_MATCH)
-					matches = 1;
+				int one = 0;
+
+				if (condition_match(&one, condition + strlen(hasconfig),
+						    url, WM_PATHNAME) == CONDITION_UNDECIDED)
+					undecided = 1;
+				matches |= one;
 			}
 		}
 	}
@@ -1038,6 +1085,8 @@
 						   parse_data->file->path,
 						   condition + strlen(conditions[i].prefix))) < 0)
 			matches = 0;
+		else if (error == CONDITION_UNDECIDED)
+			undecided = 1, matches = 0, error = 0;
 
 		break;
 	}
@@ -1046,6 +1095,8 @@
 		parse_data->hasconfig->conditional++;
 		error = parse_include(parse_data, file);
 		parse_data->hasconfig->conditional--;
+	} else if (!error && undecided) {
+		error = config_condition_undecided(parse_data, condition);
 	}
 
 	git__free(condition);
```

The limit is one for all conditions of one read of a configuration (`config_hasconfig.steps`), not one for each. An empty
`gitdir:` or `gitdir/i:` includes, as in Git 2.56.1: the pattern as it has become ends with a slash. A last part "." in a
bare repository is not decided (Git's answer there follows from how it was started).

```diff
diff --git a/libgit2/src/libgit2/config_file.c b/libgit2/src/libgit2/config_file.c
index e679c4ad..3ccb2ec1 100644
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -65,6 +65,8 @@ typedef struct {
 	unsigned int conditional; /* includeIf lines that lead to here */
 	bool scanned;
 	git_vector urls;
+	/* steps of pattern matching taken by all conditions of this read */
+	size_t steps;
 } config_hasconfig;
 
 typedef struct {
@@ -79,7 +81,8 @@ typedef struct {
 static int config_file_read(git_config_list *config_list, const git_repository *repo, config_file *file, git_config_level_t level, int depth, config_hasconfig *hasconfig);
 
 /*
- * Simple Git Desktop: no pattern of an `includeIf` is matched for longer. A
+ * Simple Git Desktop: the patterns of all `includeIf` of one read together are
+ * matched for no longer. A
  * condition given up includes nothing and leaves an entry
  * `includeif.<condition>.sgdundecided` beside its file's, by which the
  * application knows that it does not know what the file says.
@@ -87,9 +90,12 @@ static int config_file_read(git_config_list *config_list, const git_repository *
 #define CONDITION_STEPS 20000000
 #define CONDITION_UNDECIDED 0x5347
 
-static int condition_match(int *matches, const char *pattern, const char *text, unsigned int flags)
+static int condition_match(int *matches, const char *pattern, const char *text, unsigned int flags, size_t *taken)
 {
-	int result = wildmatch_within(pattern, text, flags, CONDITION_STEPS);
+	size_t left = *taken < CONDITION_STEPS ? CONDITION_STEPS - *taken : 0;
+	int result = wildmatch_within(pattern, text, flags, &left);
+
+	*taken = CONDITION_STEPS - left;
 
 	*matches = result == WM_MATCH;
 	return result == WM_GIVEN_UP ? CONDITION_UNDECIDED : 0;
@@ -664,12 +670,14 @@ static int parse_include(config_file_parse_data *parse_data, const char *file)
 
 static int do_match_gitdir(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *condition,
 	bool case_insensitive)
 {
 	git_str pattern = GIT_STR_INIT, gitdir = GIT_STR_INIT;
+	const char *condition_end;
 	int error;
 
 	if (condition[0] == '.' && git_fs_path_is_dirsep(condition[1])) {
@@ -682,7 +690,8 @@ static int do_match_gitdir(
 	else
 		git_str_sets(&pattern, condition);
 
-	if (git_fs_path_is_dirsep(condition[strlen(condition) - 1]))
+	/* the pattern as it has become: an empty condition is "**" and a slash */
+	if (pattern.size && git_fs_path_is_dirsep(pattern.ptr[pattern.size - 1]))
 		git_str_puts(&pattern, "**");
 
 	if (git_str_oom(&pattern)) {
@@ -690,6 +699,20 @@ static int do_match_gitdir(
 		goto out;
 	}
 
+	/*
+	 * A last part "." meets the folder of a bare repository in Git or not by
+	 * the way Git was started there: not decided.
+	 */
+	condition_end = condition + strlen(condition);
+	if (!git_repository_workdir(repo) && condition_end > condition && condition_end[-1] == '.' &&
+	    (condition_end - 1 == condition || git_fs_path_is_dirsep(condition_end[-2]))) {
+		/* (not known yet while the repository is being opened: see open) */
+		((git_repository *) repo)->config_wants_workdir = 1;
+		*matches = 0;
+		error = CONDITION_UNDECIDED;
+		goto out;
+	}
+
 	if ((error = git_repository__item_path(&gitdir, repo, GIT_REPOSITORY_ITEM_GITDIR)) < 0)
 		goto out;
 
@@ -697,7 +720,7 @@ static int do_match_gitdir(
 		git_str_truncate(&gitdir, gitdir.size - 1);
 
 	error = condition_match(matches, pattern.ptr, gitdir.ptr,
-				WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0));
+				WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0), taken);
 out:
 	git_str_dispose(&pattern);
 	git_str_dispose(&gitdir);
@@ -706,24 +729,27 @@ out:
 
 static int conditional_match_gitdir(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *value)
 {
-	return do_match_gitdir(matches, repo, cfg_file, value, false);
+	return do_match_gitdir(matches, taken, repo, cfg_file, value, false);
 }
 
 static int conditional_match_gitdir_i(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *value)
 {
-	return do_match_gitdir(matches, repo, cfg_file, value, true);
+	return do_match_gitdir(matches, taken, repo, cfg_file, value, true);
 }
 
 static int conditional_match_onbranch(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *condition)
@@ -771,7 +797,7 @@ static int conditional_match_onbranch(
 	    (error = git_str_puts(&buf, "**")) < 0)
 		goto out;
 
-	error = condition_match(matches, buf.ptr, reference.ptr, WM_PATHNAME);
+	error = condition_match(matches, buf.ptr, reference.ptr, WM_PATHNAME, taken);
 
 out:
 	git_str_dispose(&reference);
@@ -792,6 +818,7 @@ out:
  */
 static int do_match_worktree(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *condition,
@@ -876,7 +903,7 @@ static int do_match_worktree(
 		*matches = workdir.size == literal.size;
 	else
 		error = condition_match(matches, git_str_cstr(&pattern), workdir.ptr + literal.size,
-					WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0));
+					WM_PATHNAME | (case_insensitive ? WM_CASEFOLD : 0), taken);
 
 out:
 	git_str_dispose(&folder);
@@ -888,25 +915,27 @@ out:
 
 static int conditional_match_worktree(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *value)
 {
-	return do_match_worktree(matches, repo, cfg_file, value, false);
+	return do_match_worktree(matches, taken, repo, cfg_file, value, false);
 }
 
 static int conditional_match_worktree_i(
 	int *matches,
+	size_t *taken,
 	const git_repository *repo,
 	const char *cfg_file,
 	const char *value)
 {
-	return do_match_worktree(matches, repo, cfg_file, value, true);
+	return do_match_worktree(matches, taken, repo, cfg_file, value, true);
 }
 
 static const struct {
 	const char *prefix;
-	int (*matches)(int *matches, const git_repository *repo, const char *cfg, const char *value);
+	int (*matches)(int *matches, size_t *taken, const git_repository *repo, const char *cfg, const char *value);
 } conditions[] = {
 	{ "gitdir:", conditional_match_gitdir },
 	{ "gitdir/i:", conditional_match_gitdir_i },
@@ -927,6 +956,7 @@ static int config_hasconfig_scan(config_file_parse_data *parse_data)
 		return 0;
 
 	scan.scanning = true;
+	scan.steps = parse_data->hasconfig->steps;
 
 	if ((error = git_repository__config_files(paths, parse_data->repo)) < 0)
 		goto out;
@@ -966,6 +996,7 @@ static int config_hasconfig_scan(config_file_parse_data *parse_data)
 out:
 	for (i = 0; i < GIT_REPOSITORY_CONFIG_FILES; i++)
 		git_str_dispose(&paths[i]);
+	parse_data->hasconfig->steps = scan.steps;
 	config_hasconfig_dispose(&scan);
 	return error;
 }
@@ -1069,7 +1100,7 @@ static int parse_conditional_include(config_file_parse_data *parse_data, const c
 				int one = 0;
 
 				if (condition_match(&one, condition + strlen(hasconfig),
-						    url, WM_PATHNAME) == CONDITION_UNDECIDED)
+						    url, WM_PATHNAME, &parse_data->hasconfig->steps) == CONDITION_UNDECIDED)
 					undecided = 1;
 				matches |= one;
 			}
@@ -1081,6 +1112,7 @@ static int parse_conditional_include(config_file_parse_data *parse_data, const c
 			continue;
 
 		if ((error = conditions[i].matches(&matches,
+						   &parse_data->hasconfig->steps,
 						   parse_data->repo,
 						   parse_data->file->path,
 						   condition + strlen(conditions[i].prefix))) < 0)
diff --git a/libgit2/src/util/wildmatch.c b/libgit2/src/util/wildmatch.c
index 7a044906..e34aa07f 100644
--- a/libgit2/src/util/wildmatch.c
+++ b/libgit2/src/util/wildmatch.c
@@ -327,9 +327,9 @@ int wildmatch(const char *pattern, const char *text, unsigned int flags)
 	return dowild((const uchar*)pattern, (const uchar*)text, flags, &steps);
 }
 
-int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t steps)
+int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t *steps)
 {
-	int result = dowild((const uchar*)pattern, (const uchar*)text, flags, &steps);
+	int result = dowild((const uchar*)pattern, (const uchar*)text, flags, steps);
 
-	return (result != WM_MATCH && !steps) ? WM_GIVEN_UP : result;
+	return (result != WM_MATCH && !*steps) ? WM_GIVEN_UP : result;
 }
diff --git a/libgit2/src/util/wildmatch.h b/libgit2/src/util/wildmatch.h
index 94d6bff2..703c1304 100644
--- a/libgit2/src/util/wildmatch.h
+++ b/libgit2/src/util/wildmatch.h
@@ -22,9 +22,9 @@
 int wildmatch(const char *pattern, const char *text, unsigned int flags);
 
 /*
- * The same, given up after `steps` characters looked at: a pattern with many
+ * The same, given up after `*steps` characters looked at (what is left is left there): a pattern with many
  * stars can need more than any computer has. WM_GIVEN_UP then.
  */
-int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t steps);
+int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t *steps);
 
 #endif
```

### 50. repository.c (`extensions.objectStorage` in a repository of version 0)

Git 2.98.0 stops at this setting in a repository whose `core.repositoryformatversion` is 0 ("repo version is 0, but
v1-only extension found"); 2.56.1 ignores it there. libgit2 looked at extensions from version 1 only. The setting says
that the objects may be kept in another way, so the repository is not opened, whichever way it is reached. In version 1
libgit2 refused it already, as an extension it does not know.

Tests: `cargo test -p sgd_core --test native_open an_object_storage`.

```diff
diff --git a/libgit2/src/libgit2/repository.c b/libgit2/src/libgit2/repository.c
index d48cccb9..a991d51c 100644
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -2024,8 +2024,28 @@ done:
 
 static int check_extensions(git_config *config, int version)
 {
-	if (version < 1)
-		return 0;
+	if (version < 1) {
+		/* Simple Git Desktop: Git 2.98 stops at this one setting in a
+		 * repository of version 0 too: its objects may be kept in
+		 * another way */
+		git_config_entry *entry = NULL;
+		int error = config ?
+			git_config_get_entry(&entry, config, "extensions.objectstorage") :
+			GIT_ENOTFOUND;
+
+		git_config_entry_free(entry);
+
+		if (error == GIT_ENOTFOUND) {
+			git_error_clear();
+			return 0;
+		}
+
+		if (!error)
+			git_error_set(GIT_ERROR_REPOSITORY,
+				"unsupported extension name extensions.objectstorage");
+
+		return -1;
+	}
 
 	return git_config_foreach_match(config, "^extensions\\.", check_valid_extension, NULL);
 }
```

### 58. transports/httpclient.c (closing a connection does not replace what went wrong)

When a request fails, its connection is closed. Over TLS that writes a last message, and when the server has already reset the
connection the close fails and sets an error of its own (`SSL error: ...`). This took the place of the one that ended the request:
with a server that resets, a 403 to a fetch read "Broken pipe" in 22 of 30 runs. A certificate nobody trusts goes the same way, and
the application knows it by its message; there the close was always in time in the runs, so that is from reading the code.

`close_stream`, which every close of this client goes through now, keeps an error that is set. A close that fails with none set
still says its own. Windows has WinHTTP for this and is not changed.

Test: `cargo test -p sgd_core --test native_push_connection closing` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; Linux and macOS).

```diff
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -1173,13 +1173,29 @@
 	return error;
 }
 
-GIT_INLINE(void) close_stream(git_http_server *server)
+/*
+ * Simple Git Desktop: a connection that the other side has closed cannot be
+ * closed politely over TLS. That says nothing about the request, so the error
+ * that is set stays.
+ */
+static void close_stream(git_http_server *server)
 {
-	if (server->stream) {
-		git_stream_close(server->stream);
-		git_stream_free(server->stream);
-		server->stream = NULL;
-	}
+	git_error *failure = NULL;
+
+	if (!server->stream)
+		return;
+
+	if (git_error_save(&failure) < 0)
+		failure = NULL;
+
+	git_stream_close(server->stream);
+
+	/* (without an error before it, that of the close is the one there is) */
+	if (failure && failure->klass != GIT_ERROR_NONE)
+		git_error_restore(failure);
+
+	git_stream_free(server->stream);
+	server->stream = NULL;
 }
 
 /*
@@ -1788,11 +1804,7 @@
 
 GIT_INLINE(void) http_server_close(git_http_server *server)
 {
-	if (server->stream) {
-		git_stream_close(server->stream);
-		git_stream_free(server->stream);
-		server->stream = NULL;
-	}
+	close_stream(server);
 
 	git_net_url_dispose(&server->url);
 
```

### 54. transports/http.c, httpclient.c, httpclient.h, streams/openssl.c, socket.c and socket.h, sys/stream.h (a push that is refused by its own request)

A server, or a proxy, can be open for reading and ask for a sign-in only when objects are sent. The list of references then comes
without a question, and the 401 or 407 is the answer to the request with the push. libgit2 sent a push in chunks while the pack
was made, so the question came when the pack was gone: the push failed although the sign-in was known, and nobody could tell
whether it had arrived.

There are two ways now, as Git has them (`artifacts/nogit/design/push-refused-behaviour.md`, from runs):

- What is pushed is collected in memory (`push_stream_write`). If it ends within the limit it goes as one request with its length,
  and after a 401 or 407 the same bytes go again with the sign-in, on a new connection.
- If it grows beyond, a request of 4 bytes goes first (`push_ask`). It changes nothing, so it may go again: with a sign-in, or when
  a connection that was used before turns out to be closed. Then what was collected and the rest go in chunks, once.

The limit is 1 MiB, or what the application answers (`GIT_SERVER_WAIT_PUSH_KEEP`; the engine reads `http.postBuffer`), and never more
than 16 MiB. The pack is made once in each case. A push goes again only after a 401 or 407, each time with another sign-in, and
never after a lost connection. A redirect is not followed, so a sign-in stays with the server it was asked for.

An answer that comes while the push is still being sent is read (`git_http_client_was_answered`): before each 64 KB, and when sending
fails. One that refuses ends the sending, and nothing more goes out, not even the end of the chunks. "Go on" (100) is passed over,
and the head of a success is kept while the rest goes out. For that a stream says whether bytes of an answer are there without
waiting (`has_answer`); with TLS a session ticket is none.

The application is told what the server may have got (`GIT_SERVER_WAIT_PUSH_NOTHING`, `_SENDING`, `_SENT`): from the first byte of
the request with the push until it is out, and nothing again after a 401 or 407. A push that fails before that has changed nothing.

Windows has WinHTTP for this and is not changed.

Test: `cargo test -p sgd_core --test native_push_connection` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; Linux and macOS).

```diff
--- a/libgit2/include/git2/sys/stream.h
+++ b/libgit2/include/git2/sys/stream.h
@@ -154,6 +154,14 @@
 	 * NULL: then nobody can tell.
 	 */
 	int GIT_CALLBACK(is_quiet)(git_stream *stream);
+
+	/**
+	 * Simple Git Desktop: 1 when bytes of an answer can be read without
+	 * waiting; 0 when there are none, also when the connection has ended
+	 * or what waits is no part of an answer (a TLS session ticket). NULL
+	 * when the stream cannot tell.
+	 */
+	int GIT_CALLBACK(has_answer)(git_stream *stream);
 };
 
 typedef struct {
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -249,6 +249,7 @@
 	SSL *ssl;
 	git_cert_x509 cert_info;
 	int io_error; /* Simple Git Desktop: what `io` failed with last */
+	bool no_wait; /* Simple Git Desktop: read only what is there */
 } openssl_stream;
 
 static int bio_create(BIO *b)
@@ -272,7 +273,16 @@
 static int bio_read(BIO *b, char *buf, int len)
 {
 	openssl_stream *st = (openssl_stream *) BIO_get_data(b);
-	int ret = (int) git_stream_read(st->io, buf, len);
+	int ret;
+
+	BIO_clear_retry_flags(b);
+
+	if (st->no_wait && (!st->io->has_answer || !st->io->has_answer(st->io))) {
+		BIO_set_retry_read(b);
+		return -1;
+	}
+
+	ret = (int) git_stream_read(st->io, buf, len);
 
 	if (ret < 0)
 		st->io_error = ret;
@@ -784,6 +794,34 @@
 	       !SSL_get_shutdown(st->ssl) &&
 	       st->io->is_quiet && st->io->is_quiet(st->io);
 }
+
+/* Simple Git Desktop: takes in what has come, and waits for nothing */
+static int openssl_has_answer(git_stream *stream)
+{
+	openssl_stream *st = (openssl_stream *) stream;
+	char byte;
+	int ret;
+
+	if (!st->connected || (SSL_get_shutdown(st->ssl) & SSL_RECEIVED_SHUTDOWN))
+		return 0;
+
+	if (SSL_pending(st->ssl) > 0)
+		return 1;
+
+	if (openssl_is_quiet(stream))
+		return 0;
+
+	st->no_wait = 1;
+	ret = SSL_peek(st->ssl, &byte, 1);
+	st->no_wait = 0;
+
+	/* (what went wrong is found again by the next read or write) */
+	ERR_clear_error();
+	st->io_error = 0;
+	git_error_clear();
+
+	return ret > 0;
+}
 #endif
 
 static void openssl_free(git_stream *stream)
@@ -839,6 +877,7 @@
 	st->parent.free = openssl_free;
 #ifndef GIT_HTTPS_OPENSSL_DYNAMIC
 	st->parent.is_quiet = openssl_is_quiet;
+	st->parent.has_answer = openssl_has_answer;
 #endif
 
 	*out = (git_stream *) st;
--- a/libgit2/src/libgit2/streams/socket.c
+++ b/libgit2/src/libgit2/streams/socket.c
@@ -54,6 +54,11 @@
 		(void)server_wait_callback(what, 0);
 }
 
+int git_server_wait__ask(int what, int value)
+{
+	return server_wait_callback ? server_wait_callback(what, value) : value;
+}
+
 int git_server_wait__check(uint64_t waited, int limit)
 {
 	if (server_wait_callback &&
@@ -586,6 +591,15 @@
 	return p_poll(&fd, 1, 0) == 0;
 }
 
+static int socket_has_answer(git_stream *stream)
+{
+	git_socket_stream *st = (git_socket_stream *) stream;
+	char byte;
+
+	return st->s != INVALID_SOCKET && !socket_is_quiet(stream) &&
+	       p_recv(st->s, &byte, 1, MSG_PEEK) > 0;
+}
+
 static void socket_free(git_stream *stream)
 {
 	git_socket_stream *st = (git_socket_stream *) stream;
@@ -626,6 +640,7 @@
 	st->parent.close = socket_close;
 	st->parent.free = socket_free;
 	st->parent.is_quiet = socket_is_quiet;
+	st->parent.has_answer = socket_has_answer;
 	st->s = INVALID_SOCKET;
 
 	*out = (git_stream *) st;
--- a/libgit2/src/libgit2/streams/socket.h
+++ b/libgit2/src/libgit2/streams/socket.h
@@ -36,7 +36,17 @@
 	GIT_SERVER_WAIT_TALKS = 2,
 	/* News: what is waited for now can take the server long, in silence: it
 	 * counts the objects of a fetch, or checks a pack it was sent. */
-	GIT_SERVER_WAIT_WORKS = 3
+	GIT_SERVER_WAIT_WORKS = 3,
+	/* News of a push over http (patch 54): nothing of the request with the
+	 * pack is out, or all of it was refused for want of a sign-in; */
+	GIT_SERVER_WAIT_PUSH_NOTHING = 4,
+	/* its first byte goes out now; */
+	GIT_SERVER_WAIT_PUSH_SENDING = 5,
+	/* its last byte is out. */
+	GIT_SERVER_WAIT_PUSH_SENT = 6,
+	/* Asked: how many bytes of a push may be kept in memory, so that they can go
+	 * again after a sign-in? `value` is the usual limit. */
+	GIT_SERVER_WAIT_PUSH_KEEP = 7
 };
 
 typedef int (*git_server_wait_cb)(int what, int value);
@@ -49,6 +59,8 @@
 
 extern bool git_server_wait__asks(void);
 extern void git_server_wait__tell(int what);
+/* For a question whose answer is a number; `value` when nobody answers. */
+extern int git_server_wait__ask(int what, int value);
 
 /*
  * After `waited` milliseconds of silence: 0 to go on, GIT_EUSER or GIT_TIMEOUT
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -24,6 +24,11 @@
 #include "httpclient.h"
 #include "git2/sys/credential.h"
 
+/* Simple Git Desktop: of a push (patch 54) */
+#define PUSH_KEEP     (1024 * 1024)      /* what may be sent again, usually */
+#define PUSH_KEEP_MAX (16 * 1024 * 1024) /* ... and at most */
+#define PUSH_PART     (64 * 1024)        /* between two looks for an answer */
+
 typedef enum {
 	HTTP_STATE_NONE = 0,
 	HTTP_STATE_SENDING_REQUEST,
@@ -46,6 +51,7 @@
 	http_state state;
 	unsigned replay_count;
 	git_str body; /* Simple Git Desktop: of a POST that can be sent again */
+	size_t keep; /* Simple Git Desktop: how much of a push `body` may hold */
 } http_stream;
 
 typedef struct {
@@ -429,7 +435,8 @@
 		 * of references has only just come on it).
 		 */
 		request->new_connection = stream->service->chunked && !needs_probe(stream);
-		request->after_the_list = transport->last_service == &receive_pack_ls_service;
+		request->after_the_list = transport->last_service == &receive_pack_ls_service ||
+		                          transport->last_service == &receive_pack_service;
 	}
 
 	transport->last_service = stream->service;
@@ -722,6 +729,284 @@
 	return error;
 }
 
+/*
+ * Simple Git Desktop: what is pushed (README.md, patch 54). A server can be
+ * open for reading and ask for a sign-in only here. So a push is collected up
+ * to `keep` bytes; when that is all of it, it goes as one request, and the
+ * same bytes go again when the answer asks for a sign-in. For a larger one a
+ * request of 4 bytes settles the sign-in first, and the push goes out once.
+ */
+
+/* A question for a sign-in is answered (`again`); the rest is the result. */
+static int push_answer(
+	bool *again,
+	http_stream *stream,
+	git_http_response *response)
+{
+	bool complete;
+	int error = 0;
+
+	*again = true;
+
+	if (response->status == GIT_HTTP_STATUS_UNAUTHORIZED ||
+	    response->status == GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED) {
+		/* Whoever asks has taken nothing. */
+		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+
+		if (response->resend_credentials)
+			return 0;
+
+		if (response->status == GIT_HTTP_STATUS_UNAUTHORIZED)
+			error = handle_remote_auth(stream, response);
+		else
+			error = handle_proxy_auth(stream, response);
+
+		return error;
+	}
+
+	*again = false;
+
+	return handle_response(&complete, stream, response, false);
+}
+
+static int push_too_many(void)
+{
+	git_error_set(GIT_ERROR_HTTP, "too many redirects or authentication replays");
+	return GIT_ERROR; /* not GIT_EAUTH, because the exact cause is unclear */
+}
+
+/* The small request. It changes nothing, so it may go more than once. */
+static int push_ask(http_stream *stream)
+{
+	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
+	git_http_client *client = transport->http_client;
+	git_net_url url = GIT_NET_URL_INIT;
+	git_http_request request = {0};
+	git_http_response response = {0};
+	bool again = true;
+	int error = 0, tries;
+
+	git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
+	for (tries = 0; again && tries < GIT_HTTP_REPLAY_MAX; tries++) {
+		git_net_url_dispose(&url);
+		git_http_response_dispose(&response);
+
+		if ((error = generate_request(&url, &request, stream, 4)) < 0)
+			goto done;
+
+		request.chunked = 0;
+		request.content_length = 4;
+
+		if ((error = git_http_client_send_request(client, &request)) < 0 ||
+		    (error = git_http_client_send_body(client, "0000", 4)) < 0 ||
+		    (error = git_http_client_read_response(&response, client)) < 0) {
+			/* once more, on a new connection */
+			if (git_http_client_was_closed(client)) {
+				git_error_clear();
+				continue;
+			}
+
+			goto done;
+		}
+
+		/* The answer is read to its end, or its connection given up. */
+		if ((error = git_http_client_skip_body(client)) < 0) {
+			if (error == GIT_EUSER)
+				goto done;
+
+			git_error_clear();
+			git_http_client_drop_connection(client);
+			error = 0;
+		}
+
+		if (response.status == GIT_HTTP_STATUS_OK)
+			goto done;
+
+		if ((error = push_answer(&again, stream, &response)) < 0)
+			goto done;
+	}
+
+	error = push_too_many();
+
+done:
+	git_http_response_dispose(&response);
+	git_net_url_dispose(&url);
+	return error;
+}
+
+/* Sends a part, until an answer comes that ends the sending. */
+static int push_part(
+	bool *answered,
+	http_stream *stream,
+	const char *buffer,
+	size_t len)
+{
+	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
+	int error;
+
+	*answered = false;
+
+	while (len) {
+		size_t part = min(len, PUSH_PART);
+
+		if ((*answered = git_http_client_was_answered(client, false)))
+			return 0;
+
+		if ((error = git_http_client_send_body(client, buffer, part)) < 0) {
+			/* why the server closed the connection may be there to read */
+			if (error == GIT_EUSER ||
+			    !(*answered = git_http_client_was_answered(client, true)))
+				return error;
+
+			git_error_clear();
+			return 0;
+		}
+
+		buffer += part;
+		len -= part;
+	}
+
+	return 0;
+}
+
+/*
+ * The request with the push, and what was collected of it: the `whole`, whose
+ * answer is read too, or the beginning. As long as `body` has everything that
+ * went out, it can go again when a sign-in is asked for.
+ */
+static int push_start(http_stream *stream, bool whole)
+{
+	http_subtransport *transport = OWNING_SUBTRANSPORT(stream);
+	git_http_client *client = transport->http_client;
+	git_net_url url = GIT_NET_URL_INIT;
+	git_http_request request = {0};
+	git_http_response response = {0};
+	bool again = true, answered;
+	int error = 0, tries;
+
+	for (tries = 0; again && tries < GIT_HTTP_REPLAY_MAX; tries++) {
+		git_net_url_dispose(&url);
+		git_http_response_dispose(&response);
+		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
+		if ((error = generate_request(&url, &request, stream, stream->body.size)) < 0)
+			goto done;
+
+		request.chunked = !whole;
+		request.content_length = whole ? stream->body.size : 0;
+		request.is_push = 1;
+
+		if ((error = git_http_client_send_request(client, &request)) < 0)
+			goto done;
+
+		/* (the proxy may have a question before there is a tunnel) */
+		answered = git_http_client_has_response(client);
+
+		if (!answered) {
+			stream->state = HTTP_STATE_SENDING_REQUEST;
+
+			if ((error = push_part(&answered, stream, stream->body.ptr, stream->body.size)) < 0 ||
+			    (!whole && !answered))
+				goto done;
+		}
+
+		if ((error = git_http_client_read_response(&response, client)) < 0 ||
+		    (error = push_answer(&again, stream, &response)) < 0 ||
+		    !again)
+			goto done;
+
+		/*
+		 * A server that refuses a push may close the connection without
+		 * a word, and this must not be sent into that: a new one.
+		 */
+		git_http_client_drop_connection(client);
+		stream->state = HTTP_STATE_NONE;
+	}
+
+	error = push_too_many();
+
+done:
+	git_http_response_dispose(&response);
+	git_net_url_dispose(&url);
+	return error;
+}
+
+/* The answer to a request that can't go again. */
+static int push_end(http_stream *stream)
+{
+	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
+	git_http_response response = {0};
+	bool complete;
+	int error;
+
+	if ((error = git_http_client_read_response(&response, client)) == 0)
+		error = handle_response(&complete, stream, &response, false);
+
+	git_http_response_dispose(&response);
+	return error;
+}
+
+static int push_stream_write(
+	git_smart_subtransport_stream *s,
+	const char *buffer,
+	size_t len)
+{
+	http_stream *stream = GIT_CONTAINER_OF(s, http_stream, parent);
+	bool answered;
+	int error;
+
+	if (stream->state == HTTP_STATE_NONE) {
+		if (len <= stream->keep && stream->body.size <= stream->keep - len)
+			return git_str_put(&stream->body, buffer, len);
+
+		if ((error = push_ask(stream)) < 0 ||
+		    (error = push_start(stream, false)) < 0)
+			return error;
+
+		git_str_dispose(&stream->body);
+	}
+
+	/* The server is done with it already: its report says how. */
+	if (stream->state == HTTP_STATE_RECEIVING_RESPONSE)
+		return 0;
+
+	if ((error = push_part(&answered, stream, buffer, len)) < 0)
+		return error;
+
+	return answered ? push_end(stream) : 0;
+}
+
+static int push_stream_read(
+	git_smart_subtransport_stream *s,
+	char *buffer,
+	size_t buffer_size,
+	size_t *out_len)
+{
+	http_stream *stream = GIT_CONTAINER_OF(s, http_stream, parent);
+	git_http_client *client = OWNING_SUBTRANSPORT(stream)->http_client;
+	int error = 0;
+
+	*out_len = 0;
+
+	if (stream->state == HTTP_STATE_NONE) {
+		if ((needs_probe(stream) && (error = push_ask(stream)) < 0) ||
+		    (error = push_start(stream, true)) < 0)
+			return error;
+	} else if (stream->state == HTTP_STATE_SENDING_REQUEST) {
+		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
+		if ((error = push_end(stream)) < 0)
+			return error;
+	}
+
+	if ((error = git_http_client_read_body(client, buffer, buffer_size)) < 0)
+		return error;
+
+	*out_len = error;
+	return 0;
+}
+
 static void http_stream_free(git_smart_subtransport_stream *stream)
 {
 	http_stream *s = GIT_CONTAINER_OF(stream, http_stream, parent);
@@ -799,6 +1084,11 @@
 
 	if (service->method == GIT_HTTP_METHOD_GET) {
 		stream->parent.read = http_stream_read;
+	} else if (service == &receive_pack_service) {
+		stream->parent.write = push_stream_write;
+		stream->parent.read = push_stream_read;
+		stream->keep = min(max(git_server_wait__ask(GIT_SERVER_WAIT_PUSH_KEEP, PUSH_KEEP), 0), PUSH_KEEP_MAX);
+		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
 	} else {
 		stream->parent.write = http_stream_write;
 		stream->parent.read = http_stream_read_response;
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -132,6 +132,16 @@
 	         was_closed : 1,
 	         is_1_1 : 1; /* the last answer was HTTP/1.1 */
 
+	/*
+	 * Simple Git Desktop: the request carries a push; `early_response` holds
+	 * an answer that came while it was being sent, with `kept_state` as the
+	 * state after it; nothing more of the request is to go out.
+	 */
+	unsigned is_push : 1,
+	         has_kept : 1,
+	         request_ended : 1;
+	http_client_state kept_state;
+
 	/* Simple Git Desktop: when the last byte came (git_time_monotonic) */
 	uint64_t last_read;
 
@@ -1472,6 +1482,8 @@
 		complete_response_body(client);
 
 	client->was_closed = 0;
+	client->is_push = request->is_push;
+	client->request_ended = 0;
 
 	/* If we're waiting for proxy auth, don't sending more requests. */
 	if (client->state == HAS_EARLY_RESPONSE)
@@ -1487,8 +1499,14 @@
 	}
 
 	if ((error = http_client_connect(client, request)) < 0 ||
-	    (error = generate_request(client, request)) < 0 ||
-	    (error = client_write_request(client)) < 0)
+	    (error = generate_request(client, request)) < 0)
+		goto done;
+
+	/* Simple Git Desktop: from here on the server may have got something */
+	if (client->is_push)
+		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENDING);
+
+	if ((error = client_write_request(client)) < 0)
 		goto done;
 
 	client->state = SENT_REQUEST;
@@ -1542,6 +1560,73 @@
 	return true;
 }
 
+/* Simple Git Desktop: the next request goes on a new connection */
+void git_http_client_drop_connection(git_http_client *client)
+{
+	client->was_closed = 0;
+	client->connected = 0;
+	client->proxy_connected = 0;
+	client->keepalive = 0;
+	client->has_kept = 0;
+	client->state = NONE;
+	git_str_clear(&client->read_buf);
+	git_http_response_dispose(&client->early_response);
+}
+
+/*
+ * Simple Git Desktop: is there an answer although the request is not out yet?
+ * One that refuses it ends the sending. A success does not: a server may send
+ * the head of its answer before it has read everything. It is kept for
+ * `git_http_client_read_response`, and ends the sending only when that has
+ * `failed`. Nothing is waited for, but for the rest of a head that has begun.
+ */
+bool git_http_client_was_answered(git_http_client *client, bool failed)
+{
+	git_stream *stream = client->server.stream;
+	git_error *failure = NULL;
+
+	if (failed && git_error_save(&failure) < 0)
+		return false;
+
+	while (client->state == SENDING_BODY && !client->has_kept &&
+	       (client->read_buf.size ||
+	        (stream && stream->has_answer && stream->has_answer(stream)))) {
+		git_http_response response = {0};
+		int error;
+
+		client->state = SENT_REQUEST;
+		error = git_http_client_read_response(&response, client);
+		client->kept_state = client->state;
+		client->state = SENDING_BODY;
+
+		if (error < 0) {
+			/* (the next write finds out what is wrong) */
+			git_http_response_dispose(&response);
+			git_error_clear();
+			break;
+		}
+
+		if (response.status < GIT_HTTP_STATUS_OK) {
+			/* "go on", which nobody asked for */
+			git_http_response_dispose(&response);
+			reset_parser(client);
+			continue;
+		}
+
+		git_http_response_dispose(&client->early_response);
+		memcpy(&client->early_response, &response, sizeof(git_http_response));
+		client->has_kept = 1;
+	}
+
+	if (failed)
+		git_error_restore(failure);
+
+	client->request_ended = client->has_kept &&
+		(failed || client->early_response.status >= 300);
+
+	return client->request_ended;
+}
+
 bool git_http_client_has_response(git_http_client *client)
 {
 	return (client->state == HAS_EARLY_RESPONSE ||
@@ -1624,9 +1709,29 @@
 	GIT_ASSERT_ARG(response);
 	GIT_ASSERT_ARG(client);
 
-	if (client->state == SENDING_BODY) {
-		if ((error = complete_request(client)) < 0)
-			goto done;
+	if (client->state == SENDING_BODY && !client->request_ended) {
+		if ((error = complete_request(client)) < 0) {
+			client->state = SENDING_BODY;
+
+			if (!client->is_push ||
+			    !git_http_client_was_answered(client, true))
+				goto done;
+
+			git_error_clear();
+		} else if (client->is_push) {
+			/* Simple Git Desktop: now the server has it all, and checks it */
+			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENT);
+			git_server_wait__tell(GIT_SERVER_WAIT_WORKS);
+		}
+	}
+
+	if (client->has_kept) {
+		git_http_response_dispose(response);
+		memcpy(response, &client->early_response, sizeof(git_http_response));
+		memset(&client->early_response, 0, sizeof(git_http_response));
+		client->state = client->kept_state;
+		client->has_kept = 0;
+		return 0;
 	}
 
 	if (client->state == HAS_EARLY_RESPONSE) {
@@ -1832,6 +1937,7 @@
 
 	http_client_close(client);
 	git_str_dispose(&client->read_buf);
+	git_http_response_dispose(&client->early_response);
 	git__free(client);
 }
 
--- a/libgit2/src/libgit2/transports/httpclient.h
+++ b/libgit2/src/libgit2/transports/httpclient.h
@@ -48,7 +48,8 @@
 	unsigned chunked : 1,              /**< Post with chunking */
 	         expect_continue : 1,      /**< Use expect/continue negotiation */
 	         new_connection : 1,       /**< Simple Git Desktop: not on a used one */
-	         after_the_list : 1;       /**< ... but for the one the list has just come on */
+	         after_the_list : 1,       /**< ... but for the one the list has just come on */
+	         is_push : 1;              /**< Simple Git Desktop: it carries what is pushed */
 } git_http_request;
 
 typedef struct {
@@ -135,6 +136,20 @@
  */
 extern bool git_http_client_was_closed(git_http_client *client);
 
+/*
+ * Simple Git Desktop: the connection is not used again. The sign-in stays.
+ */
+extern void git_http_client_drop_connection(git_http_client *client);
+
+/*
+ * Simple Git Desktop: whether the server has answered a request that is still
+ * being sent, and nothing more of it should go out: read the response then.
+ *
+ * @param client the client to examine
+ * @param failed sending has failed (the error message is kept)
+ */
+extern bool git_http_client_was_answered(git_http_client *client, bool failed);
+
 /**
  * Sends the given buffer to the remote as part of the request body.  The
  * request must have specified either a content_length or the chunked flag.
```

### 31. pack-objects.c and pack-objects.h, pack.c and pack.h, odb.c and odb.h, odb_pack.c, transports/local.c and smart_protocol.c (what a pack has already goes out as it is)

libgit2 unpacked and compressed every object anew for a push, and looked for deltas between all of them, also where the
repository's own pack had each one ready. Git takes the entries over. Now this does, too: for a push, and for a fetch or clone
from a folder, which make their pack with the same code.

- **What is copied.** An object that a pack has whole, or as a delta whose base goes into the new pack as well. Its compressed
  bytes go out unchanged; a delta gets the name of its base in front of them. Everything else is made as before, also a delta
  whose base stays behind.
- **What is checked.** The kind, size and base in the entry's own header must be those of the object. Before the first byte of an
  entry goes out, all its bytes must have the CRC-32 that the index has for them; with an index of version 1, which has none,
  nothing is copied. A large entry is read twice through mapped windows, never held
  in memory; if the second pass reads something else, the push ends with an error.
- **A damaged entry** is never sent. The object goes whole, from any other copy that has the content of its name
  (`git_odb__read_any_copy`: every pack, then the loose files). Without one the push ends: "object ... is damaged, and there is no
  good copy of it". Objects before it may be on their way by then, but the pack has no end, so the remote is not changed. This is
  stricter than `git push` (2.56.1), which sends the damaged entry and is refused by the server, even when a good copy exists.
- **No new search in one pack.** Two objects that one pack has, the target whole, are not compared: whoever made that pack has
  searched. Git does the same: 90 objects from a pack made with `--window=0` arrive without a delta, the same ones loose with 29.
- **Chains.** A copied chain can be longer than `pack.depth`, as with Git. `write_one` no longer calls itself, so its length does
  not matter. Two packs can have two objects each as a delta on the other; one of such a circle is not copied (`break_circles`).

- **What was never made is not freed.** `git_packbuilder_new` made its mutexes and condition last, and its clean-up frees them after
  every error. On Windows that failed for a condition that was never made, and "unrecoverable internal error" took the place of
  the name of a refused setting. Now they are made first (`init_locks`). The packbuilder is the place for it: `git_cond_free`
  would otherwise hide such a mistake of every other caller.
- **Few writes.** The parts of a pack, often a few bytes long, are collected up to 64 KB, or for a tenth of a second, before
  `git_packbuilder_foreach` hands them on (`write_joined`); a larger part goes on as it is. Each call could be a packet, and in a
  folder it made the receiving side map its pack anew.
- **The first report comes before the pack.** A small pack is one write, and the progress was told only after it: a cancel at the
  first report with numbers came when the push was already on its way. Now `git_smart__push` tells "0 of N" when the pack is
  prepared and the references are named, and looks for a cancel, before the first byte of the pack. No write is added.
  Afterwards a cancel is looked for with every write, so at most what is collected goes out after it.
- **An object that cannot be read.** Also where an object is compressed anew or compared for a delta, any good copy does
  (`read_for_pack`). When there is none, the error says whether the object is missing or damaged, and names it. A failure in the
  search for deltas ends it with that error; before, the rest of the search was left out without a word.

- **Threads.** Upstream compressed every object on the thread that writes, and its search for deltas called the application's
  progress from its threads and did not notice a cancel there. Now the search is cut into pieces (`cut_into_pieces`), the same ones
  for any number of threads, so the pack is the same, too. While the pack is written, threads make the entries that come next
  (`make_entries`), up to 32 MB at once; a larger object is compressed in parts as before. The thread that began writes, tells the
  progress, and looks for a cancel at least every 50 ms of the others' work. A thread is started for each MiB there is to do,
  never more than there are processors; when none can be started, the thread that began does the work. An error of a thread is
  handed over with its text.
- **Settings.** `pack.threads` (0, or not set: one for each processor), `pack.compression` (or `core.compression`) and
  `pack.depth` (at most 4,095), as Git documents them; what Git refuses is refused, and the message names the setting. A depth or
  window below 0 is 0, and a `pack.deltaCacheLimit` below 0 or over 1,048,575 is that. `pack.windowMemory` was read before: when
  it is not set, each thread holds at most 128 MB to compare objects, where Git has no limit; 0 is no limit in both.

A pack can become larger this way, because it is as good as the one it is taken from. A sample of 25,028 objects goes out as
135.7 MB from Git's own push; Git makes 94.3 MB of it when it may not take deltas over (16.7 s of processor time instead of 0.6).
This library made 100.7 MB of it before and sends 135.7 MB now.

A push to an empty folder (medians of 5 rounds in turns on 8 processors, server under load; Git's times include the start of its
programs, `git --version` alone took 0.005 s):

| objects | Git 2.56.1 | before this patch | one thread | now |
|---|---|---|---|---|
| 100, packed | 0.064 s | 0.053 s | 0.007 s | 0.007 s |
| 100, loose | 0.118 s | | 0.065 s | 0.067 s |
| 25,028 (10 MB), packed | 0.55 s | 3.88 s | 0.65 s | 0.65 s |
| the same, loose | 4.39 s | | 5.36 s | 4.72 s |
| 25,028 (133 MB), packed | 5.07 s | 40.5 s | 7.49 s | 7.55 s |
| the same, loose (nothing to copy) | 27.5 s | 40.8 s | 39.1 s | 17.9 s |

The column "before this patch" was measured on another day. What is left with a pack is the work of the receiving side, which
unpacks and hashes every object. With threads the 133 MB need 59 MB of memory of their own instead of 35; copying needs as much as
before, because the packs are read through mapped windows. A cancel was answered within 65 ms while those 133 MB were
searched and written. In a push to a folder it was not looked for while the deltas were resolved after the last object, 3.4 s in
one case; now it is (`transfer_to_push_transfer` in transports/local.c).

Test: `cargo test -p sgd_core --test native_pack_reuse`.

```diff
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1035,6 +1035,102 @@
 	return passthrough ? GIT_PASSTHROUGH : GIT_ENOTFOUND;
 }
 
+int git_odb__find_packed(struct git_pack_entry *out, git_odb *db, const git_oid *id)
+{
+	size_t i;
+	int error;
+
+	if ((error = git_mutex_lock(&db->lock)) < 0) {
+		git_error_set(GIT_ERROR_ODB, "failed to acquire the odb lock");
+		return error;
+	}
+
+	error = GIT_ENOTFOUND;
+
+	for (i = 0; i < db->backends.length; ++i) {
+		backend_internal *internal = git_vector_get(&db->backends, i);
+
+		error = git_odb_backend_pack__find(out, internal->backend, id);
+
+		if (error != GIT_PASSTHROUGH && error != GIT_ENOTFOUND)
+			break;
+
+		error = GIT_ENOTFOUND;
+	}
+
+	git_mutex_unlock(&db->lock);
+	return error;
+}
+
+/* Whether what was read is the object of this name; frees it when not. */
+static bool is_the_object(git_odb *db, git_rawobj *raw, const git_oid *id)
+{
+	git_object_id_options opts = GIT_OBJECT_ID_OPTIONS_INIT;
+	git_oid hashed;
+
+	opts.object_type = raw->type;
+	opts.oid_type = db->options.oid_type;
+
+	if (git_object_id_from_buffer(&hashed, raw->data, raw->len, &opts) == 0 &&
+	    git_oid_equal(id, &hashed))
+		return true;
+
+	git__free(raw->data);
+	raw->data = NULL;
+	return false;
+}
+
+int git_odb__read_any_copy(git_odb_object **out, git_odb *db, const git_oid *id)
+{
+	git_rawobj raw = { NULL };
+	git_odb_object *object;
+	bool found = false;
+	size_t i;
+
+	if (git_mutex_lock(&db->lock) < 0) {
+		git_error_set(GIT_ERROR_ODB, "failed to acquire the odb lock");
+		return -1;
+	}
+
+	for (i = 0; i < db->backends.length && !found; ++i) {
+		backend_internal *internal = git_vector_get(&db->backends, i);
+		git_odb_backend *b = internal->backend;
+		size_t nth = 0;
+		int error;
+
+		while (!found) {
+			error = git_odb_backend_pack__read_nth_copy(&raw, b, id, &nth);
+
+			if (error == GIT_ENOTFOUND || error == GIT_PASSTHROUGH)
+				break;
+
+			found = !error && is_the_object(db, &raw, id);
+		}
+
+		if (!found && error == GIT_PASSTHROUGH && b->read &&
+		    b->read(&raw.data, &raw.len, &raw.type, b, id) == 0)
+			found = is_the_object(db, &raw, id);
+	}
+
+	git_mutex_unlock(&db->lock);
+
+	if (!found) {
+		git_error_set(GIT_ERROR_ODB, "object %s is damaged, and there is no good copy of it",
+			git_oid_tostr_s(id));
+		return -1;
+	}
+
+	git_error_clear();
+
+	if ((object = odb_object__alloc(id, &raw)) == NULL) {
+		git__free(raw.data);
+		return -1;
+	}
+
+	*out = git_cache_store_raw(odb_cache(db), object);
+	return 0;
+}
+
 int git_odb__read_header_or_object(
 	git_odb_object **out, size_t *len_p, git_object_t *type_p,
 	git_odb *db, const git_oid *id)
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -113,6 +113,24 @@
  */
 int git_odb__get_commit_graph_file(git_commit_graph_file **out, git_odb *odb);
 
+/*
+ * Simple Git Desktop: where a pack has an object, as `git_odb_read` would find
+ * it. The pack stays open until `git_mwindow_put_pack`. GIT_ENOTFOUND when it
+ * is in none.
+ */
+struct git_pack_entry;
+int git_odb__find_packed(struct git_pack_entry *out, git_odb *db, const git_oid *id);
+
+/*
+ * Simple Git Desktop: reads an object of which one copy is damaged: each copy
+ * there is, until one has the content of its name.
+ */
+int git_odb__read_any_copy(git_odb_object **out, git_odb *db, const git_oid *id);
+
+/* Of the backend for packs (odb_pack.c); GIT_PASSTHROUGH for any other. */
+int git_odb_backend_pack__find(struct git_pack_entry *out, git_odb_backend *backend, const git_oid *id);
+int git_odb_backend_pack__read_nth_copy(git_rawobj *out, git_odb_backend *backend, const git_oid *id, size_t *nth);
+
 /* freshen an entry in the object database */
 int git_odb__freshen(git_odb *db, const git_oid *id);
 
--- a/libgit2/src/libgit2/odb_pack.c
+++ b/libgit2/src/libgit2/odb_pack.c
@@ -608,6 +608,49 @@
 	return 0;
 }
 
+/* Simple Git Desktop: for a pack that takes entries of others over (README.md, patch 31) */
+int git_odb_backend_pack__find(struct git_pack_entry *out, git_odb_backend *backend, const git_oid *id)
+{
+	int error;
+
+	if (backend->read != &pack_backend__read)
+		return GIT_PASSTHROUGH;
+
+	if ((error = pack_entry_find(out, (struct pack_backend *)backend, id)) == 0)
+		git_atomic32_inc(&out->p->refcount);
+
+	return error;
+}
+
+/*
+ * Simple Git Desktop: the copy in the pack `*nth` or a later one, whether good
+ * or not; `*nth` is then the pack after it. GIT_ENOTFOUND after the last.
+ */
+int git_odb_backend_pack__read_nth_copy(git_rawobj *out, git_odb_backend *_backend, const git_oid *id, size_t *nth)
+{
+	struct pack_backend *backend = (struct pack_backend *)_backend;
+	size_t hexsize;
+
+	if (_backend->read != &pack_backend__read)
+		return GIT_PASSTHROUGH;
+
+	hexsize = git_oid_hexsize(backend->opts.oid_type);
+
+	while (*nth < backend->midx_packs.length + backend->packs.length) {
+		size_t i = (*nth)++;
+		struct git_pack_file *p = i < backend->midx_packs.length ?
+			git_vector_get(&backend->midx_packs, i) :
+			git_vector_get(&backend->packs, i - backend->midx_packs.length);
+		struct git_pack_entry e;
+
+		if (git_pack_entry_find(&e, p, id, hexsize) == 0)
+			/* (GIT_ENOTFOUND is "no more") */
+			return git_packfile_unpack(out, p, &e.offset) < 0 ? -1 : 0;
+	}
+
+	return GIT_ENOTFOUND;
+}
+
 static int pack_backend__read_prefix(
 	git_oid *out_oid,
 	void **buffer_p,
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -7,6 +7,8 @@
 
 #include "pack-objects.h"
 
+#include <zlib.h>
+
 #include "buf.h"
 #include "zstream.h"
 #include "delta.h"
@@ -65,6 +67,20 @@
 /* Size of the buffer to feed to zlib */
 #define COMPRESS_BUFLEN (1024 * 1024)
 
+#define DEPTH_MOST 4095 /* as in Git */
+
+/*
+ * Simple Git Desktop: what a thread holds to compare objects, when
+ * pack.windowMemory doesn't say (0 there: no limit).
+ */
+#define WINDOW_MEMORY (128 * 1024 * 1024)
+
+/* Simple Git Desktop: what pack.deltaCacheLimit can be at most; Git takes this, too, for one that is larger or below 0 */
+#define DELTA_CACHE_LIMIT_MOST 1048575
+
+/* Simple Git Desktop: how much of a copied entry goes out between two looks for a cancel */
+#define COPY_BUFLEN (64 * 1024)
+
 GIT_HASHMAP_OID_FUNCTIONS(git_packbuilder_pobjectmap, GIT_HASHMAP_INLINE, git_pobject *);
 GIT_HASHMAP_OID_FUNCTIONS(git_packbuilder_walk_objectmap, GIT_HASHMAP_INLINE, struct walk_object *);
 
@@ -88,6 +104,78 @@
 	return hash;
 }
 
+/* Simple Git Desktop: a setting that can be negative; `out` stays when it isn't set */
+static int config_int(int *out, git_config *config, const char *key)
+{
+	int32_t value;
+	int error = git_config_get_int32(&value, config, key);
+
+	if (error == GIT_ENOTFOUND) {
+		git_error_clear();
+		return 0;
+	}
+
+	if (error < 0) {
+		git_error_set(GIT_ERROR_CONFIG, "configuration value '%s' is no number of 32 bits", key);
+		return error;
+	}
+
+	*out = value;
+	return 0;
+}
+
+/*
+ * Simple Git Desktop: the settings for packs that upstream does not read. What
+ * Git refuses is refused, and a depth or window below 0 is 0.
+ */
+static int more_config(git_packbuilder *pb, git_config *config)
+{
+	int core = Z_DEFAULT_COMPRESSION, depth = GIT_PACK_DEPTH, window = GIT_PACK_WINDOW, threads = -1, level, error;
+	int cache_limit = GIT_PACK_DELTA_CACHE_LIMIT;
+	int32_t set;
+	bool has_threads;
+
+	if ((error = config_int(&core, config, "core.compression")) < 0)
+		return error;
+
+	level = core;
+
+	if ((error = config_int(&level, config, "pack.compression")) < 0 ||
+	    (error = config_int(&depth, config, "pack.depth")) < 0 ||
+	    (error = config_int(&cache_limit, config, "pack.deltaCacheLimit")) < 0 ||
+	    (error = config_int(&window, config, "pack.window")) < 0)
+		return error;
+
+	has_threads = (git_config_get_int32(&set, config, "pack.threads") != GIT_ENOTFOUND);
+	git_error_clear();
+
+	if (has_threads && (error = config_int(&threads, config, "pack.threads")) < 0)
+		return error;
+
+	if (core < -1 || core > Z_BEST_COMPRESSION || level < -1 || level > Z_BEST_COMPRESSION) {
+		bool is_core = (core < -1 || core > Z_BEST_COMPRESSION);
+
+		git_error_set(GIT_ERROR_CONFIG, "configuration value '%s' is no compression level: %d",
+			is_core ? "core.compression" : "pack.compression", is_core ? core : level);
+		return -1;
+	}
+
+	if (has_threads && threads < 0) {
+		git_error_set(GIT_ERROR_CONFIG, "configuration value 'pack.threads' is no number of threads: %d", threads);
+		return -1;
+	}
+
+	if (cache_limit < 0 || cache_limit > DELTA_CACHE_LIMIT_MOST)
+		cache_limit = DELTA_CACHE_LIMIT_MOST;
+
+	pb->cache_max_small_delta_size = (size_t)cache_limit;
+	pb->compression = level;
+	pb->depth = (size_t)min(max(depth, 0), DEPTH_MOST);
+	pb->window_size = (size_t)max(window, 0);
+	pb->config_threads = threads;
+	return 0;
+}
+
 static int packbuilder_config(git_packbuilder *pb)
 {
 	git_config *config;
@@ -100,9 +188,9 @@
 #define config_get(KEY,DST,DFLT) do { \
 	ret = git_config_get_int64(&val, config, KEY); \
 	if (!ret) { \
-		if (!git__is_sizet(val)) { \
+		if (val < 0 || !git__is_sizet(val)) { \
 			git_error_set(GIT_ERROR_CONFIG, \
-				"configuration value '%s' is too large", KEY); \
+				"configuration value '%s' is %s", KEY, val < 0 ? "below 0" : "too large"); \
 			ret = -1; \
 			goto out; \
 		} \
@@ -110,25 +198,123 @@
 	} else if (ret == GIT_ENOTFOUND) { \
 	    (DST) = (DFLT); \
 	    ret = 0; \
-	} else if (ret < 0) goto out; } while (0)
+	} else if (ret < 0) { \
+		git_error_set(GIT_ERROR_CONFIG, \
+			"configuration value '%s' is no number", KEY); \
+		goto out; \
+	} } while (0)
 
 	config_get("pack.deltaCacheSize", pb->max_delta_cache_size,
 		   GIT_PACK_DELTA_CACHE_SIZE);
-	config_get("pack.deltaCacheLimit", pb->cache_max_small_delta_size,
-		   GIT_PACK_DELTA_CACHE_LIMIT);
 	config_get("core.bigFileThreshold", pb->big_file_threshold,
 		   GIT_PACK_BIG_FILE_THRESHOLD);
-	config_get("pack.window", pb->window_size, GIT_PACK_WINDOW);
-	config_get("pack.windowMemory", pb->window_memory_limit, 0);
+	config_get("pack.windowMemory", pb->window_memory_limit, WINDOW_MEMORY);
 
 #undef config_get
 
+	ret = more_config(pb, config);
+
 out:
 	git_config_free(config);
 
 	return ret;
 }
 
+static int by_address(const void *a, const void *b)
+{
+	return (uintptr_t)a < (uintptr_t)b ? -1 : ((uintptr_t)a > (uintptr_t)b);
+}
+
+static int init_deflate(git_zstream *zstream, git_packbuilder *pb)
+{
+	int error;
+
+	if ((error = git_zstream_init(zstream, GIT_ZSTREAM_DEFLATE)) < 0 ||
+	    pb->compression == Z_DEFAULT_COMPRESSION)
+		return error;
+
+	if (deflateParams(&zstream->z, pb->compression, Z_DEFAULT_STRATEGY) != Z_OK) {
+		git_error_set(GIT_ERROR_ZLIB, "cannot compress at level %d", pb->compression);
+		return -1;
+	}
+
+	return 0;
+}
+
+/* Simple Git Desktop: all of `data` at once, in memory that is the caller's */
+static int deflate_all(unsigned char **out, size_t *out_len, git_zstream *zstream, const void *data, size_t size)
+{
+	size_t room = (size_t)deflateBound(&zstream->z, (uLong)size), len = 0;
+	unsigned char *buf = git__malloc(room), *fitting;
+	int error;
+
+	GIT_ERROR_CHECK_ALLOC(buf);
+	git_zstream_reset(zstream);
+
+	if ((error = git_zstream_set_input(zstream, data, size)) < 0)
+		goto on_error;
+
+	while (!git_zstream_done(zstream)) {
+		size_t more = room - len;
+
+		if (!more) {
+			git_error_set(GIT_ERROR_ZLIB, "an object did not fit when it was compressed");
+			error = -1;
+			goto on_error;
+		}
+
+		if ((error = git_zstream_get_output(buf + len, &more, zstream)) < 0)
+			goto on_error;
+
+		len += more;
+	}
+
+	/* (many of them can wait to be written) */
+	if ((fitting = git__realloc(buf, max(len, 1))) != NULL)
+		buf = fitting;
+
+	*out = buf;
+	*out_len = len;
+	return 0;
+
+on_error:
+	git__free(buf);
+	return error;
+}
+
+/*
+ * Simple Git Desktop: before anything else that can fail, for git_packbuilder_free
+ * frees them always. On Windows freeing a condition that was never made fails,
+ * and its error took the place of the one that is to be told.
+ */
+static int init_locks(git_packbuilder *pb)
+{
+#ifdef GIT_THREADS
+	if (git_mutex_init(&pb->cache_mutex) != 0)
+		goto on_error;
+
+	if (git_mutex_init(&pb->progress_mutex) != 0) {
+		git_mutex_free(&pb->cache_mutex);
+		goto on_error;
+	}
+
+	if (git_cond_init(&pb->progress_cond) != 0) {
+		git_mutex_free(&pb->progress_mutex);
+		git_mutex_free(&pb->cache_mutex);
+		goto on_error;
+	}
+
+	return 0;
+
+on_error:
+	git_error_set(GIT_ERROR_OS, "failed to initialize packbuilder mutex");
+	return -1;
+#else
+	GIT_UNUSED(pb);
+	return 0;
+#endif
+}
+
 int git_packbuilder_new(git_packbuilder **out, git_repository *repo)
 {
 	git_hash_algorithm_t hash_algorithm;
@@ -144,29 +330,24 @@
 	hash_algorithm = git_oid_algorithm(pb->oid_type);
 	GIT_ASSERT(hash_algorithm);
 
+	if (init_locks(pb) < 0) {
+		git__free(pb);
+		return -1;
+	}
+
 	if (git_pool_init(&pb->object_pool, sizeof(struct walk_object)) < 0)
 		goto on_error;
 
 	pb->repo = repo;
 	pb->nr_threads = 1; /* do not spawn any thread by default */
 
-	if (git_hash_ctx_init(&pb->ctx, hash_algorithm) < 0 ||
-		git_zstream_init(&pb->zstream, GIT_ZSTREAM_DEFLATE) < 0 ||
+	if (git_vector_init(&pb->packs, 0, by_address) < 0 ||
+		git_vector_init(&pb->chain, 0, NULL) < 0 ||
+		git_hash_ctx_init(&pb->ctx, hash_algorithm) < 0 ||
 		git_repository_odb(&pb->odb, repo) < 0 ||
-		packbuilder_config(pb) < 0)
-		goto on_error;
-
-#ifdef GIT_THREADS
-
-	if (git_mutex_init(&pb->cache_mutex) ||
-		git_mutex_init(&pb->progress_mutex) ||
-		git_cond_init(&pb->progress_cond))
-	{
-		git_error_set(GIT_ERROR_OS, "failed to initialize packbuilder mutex");
+		packbuilder_config(pb) < 0 ||
+		init_deflate(&pb->zstream, pb) < 0)
 		goto on_error;
-	}
-
-#endif
 
 	*out = pb;
 	return 0;
@@ -275,6 +456,20 @@
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: an object for the new pack. When the copy that is found
+ * first is damaged, any good one does. GIT_ENOTFOUND: there is none at all.
+ */
+static int read_for_pack(git_odb_object **out, git_odb *odb, const git_oid *id)
+{
+	int error = git_odb_read(out, odb, id);
+
+	if (!error || error == GIT_ENOTFOUND || error == GIT_EUSER)
+		return error;
+
+	return git_odb__read_any_copy(out, odb, id);
+}
+
 static int get_delta(void **out, git_odb *odb, git_pobject *po)
 {
 	git_odb_object *src = NULL, *trg = NULL;
@@ -284,9 +479,11 @@
 
 	*out = NULL;
 
-	if (git_odb_read(&src, odb, &po->delta->id) < 0 ||
-	    git_odb_read(&trg, odb, &po->id) < 0)
-		goto on_error;
+	if ((error = read_for_pack(&src, odb, &po->delta->id)) < 0 ||
+	    (error = read_for_pack(&trg, odb, &po->id)) < 0) {
+		git_odb_object_free(src);
+		return error;
+	}
 
 	error = git_delta(&delta_buf, &delta_size,
 		git_odb_object_data(src), git_odb_object_size(src),
@@ -313,9 +510,205 @@
 	return -1;
 }
 
+/*
+ * Simple Git Desktop: a pack has the object as it is needed here, so its entry
+ * goes out without being unpacked (README.md, patch 31). Before the first byte
+ * does, all its bytes have the CRC-32 of the index. When they don't, nothing
+ * is written, and `copied` says so.
+ */
+static int entry_crc(uint32_t *out, git_pobject *po, unsigned char *copy)
+{
+	git_mwindow *w_curs = NULL;
+	off64_t offset = po->pack_offset;
+	uLong crc = crc32(0L, Z_NULL, 0);
+	int error = 0;
+
+	while (offset < po->pack_end) {
+		const unsigned char *bytes;
+		size_t len;
+
+		if ((error = git_server_wait__check(0, 0)) < 0)
+			break;
+
+		if ((bytes = git_packfile_bytes(&len, po->pack, &w_curs, offset, po->pack_end)) == NULL) {
+			error = -1;
+			break;
+		}
+
+		len = min(len, COMPRESS_BUFLEN);
+
+		if (copy) {
+			memcpy(copy, bytes, len);
+			crc = crc32(crc, copy, (uInt)len);
+			copy += len;
+		} else {
+			crc = crc32(crc, bytes, (uInt)len);
+		}
+
+		offset += len;
+	}
+
+	git_mwindow_close(&w_curs);
+	*out = (uint32_t)crc;
+	return error;
+}
+
+static int copy_object(
+	bool *copied,
+	git_packbuilder *pb,
+	git_pobject *po,
+	int (*write_cb)(void *buf, size_t size, void *cb_data),
+	void *cb_data)
+{
+	unsigned char hdr[10], *buf = NULL;
+	git_mwindow *w_curs = NULL;
+	off64_t offset = po->pack_offset;
+	size_t hdr_len, len, oid_size = git_oid_size(pb->oid_type);
+	bool one_copy = (po->pack_end - po->pack_offset <= COPY_BUFLEN);
+	uint32_t crc;
+	uLong sent;
+	int error;
+
+	*copied = false;
+
+	/* (a small one is checked and sent from one copy of its bytes) */
+	if (one_copy) {
+		buf = git__malloc(COPY_BUFLEN);
+		GIT_ERROR_CHECK_ALLOC(buf);
+	}
+
+	if ((error = entry_crc(&crc, po, buf)) < 0 || crc != po->pack_crc) {
+		if (error == -1)
+			error = 0;
+		goto done;
+	}
+
+	*copied = true;
+	sent = crc32(0L, Z_NULL, 0);
+
+	/* A delta gets the name of its base: where that is in the new pack is another place. */
+	if (po->delta) {
+		if ((error = git_packfile__object_header(&hdr_len, hdr, po->delta_size, GIT_PACKFILE_REF_DELTA)) < 0 ||
+		    (error = write_cb(hdr, hdr_len, cb_data)) < 0 ||
+		    (error = git_hash_update(&pb->ctx, hdr, hdr_len)) < 0 ||
+		    (error = write_cb(po->delta->id.id, oid_size, cb_data)) < 0 ||
+		    (error = git_hash_update(&pb->ctx, po->delta->id.id, oid_size)) < 0)
+			goto done;
+	}
+
+	while (offset < po->pack_end) {
+		const unsigned char *bytes;
+		off64_t skip = 0;
+
+		if (one_copy) {
+			bytes = buf;
+			len = (size_t)(po->pack_end - offset);
+		} else {
+			if ((error = git_server_wait__check(0, 0)) < 0)
+				goto done;
+
+			if ((bytes = git_packfile_bytes(&len, po->pack, &w_curs, offset, po->pack_end)) == NULL) {
+				error = -1;
+				goto done;
+			}
+
+			len = min(len, COPY_BUFLEN);
+			sent = crc32(sent, bytes, (uInt)len);
+		}
+
+		/* (what is before the compressed bytes of a delta was written above) */
+		if (po->delta && offset < po->pack_data)
+			skip = min(po->pack_data - offset, (off64_t)len);
+
+		if (len > (size_t)skip &&
+		    ((error = write_cb((void *)(bytes + skip), len - (size_t)skip, cb_data)) < 0 ||
+		     (error = git_hash_update(&pb->ctx, bytes + skip, len - (size_t)skip)) < 0))
+			goto done;
+
+		offset += len;
+	}
+
+	/* A large one was read twice. The new pack has no end yet, so nobody has taken it. */
+	if (!one_copy && (uint32_t)sent != po->pack_crc) {
+		git_error_set(GIT_ERROR_ODB, "the pack '%s' changed while it was read", po->pack->pack_name);
+		error = -1;
+	}
+
+done:
+	git_mwindow_close(&w_curs);
+	git__free(buf);
+	return error;
+}
+
+/* Simple Git Desktop: the data of an entry, compressed; by whoever has time for it */
+struct made_entry {
+	unsigned char *data;
+	size_t len;
+	size_t size; /* before it was compressed */
+	git_object_t type;
+	int error;
+	git_error *why;
+	unsigned int wanted:1, /* one of the threads makes it */
+	             done:1;
+};
+
+/* An object, whole or as the delta it is to be; `data` is freed with `obj`, or by the caller when that is NULL. */
+static int read_entry(
+	void **data,
+	size_t *len,
+	git_object_t *type,
+	git_odb_object **obj,
+	git_packbuilder *pb,
+	git_pobject *po,
+	bool damaged)
+{
+	int error;
+
+	*obj = NULL;
+
+	if (po->delta) {
+		if (po->delta_data) {
+			*data = po->delta_data;
+			po->delta_data = NULL;
+		} else if ((error = get_delta(data, pb->odb, po)) < 0) {
+			return error;
+		}
+
+		*len = po->delta_size;
+		*type = GIT_PACKFILE_REF_DELTA;
+		return 0;
+	}
+
+	if ((error = damaged ?
+			git_odb__read_any_copy(obj, pb->odb, &po->id) :
+			read_for_pack(obj, pb->odb, &po->id)) < 0)
+		return error;
+
+	*data = (void *)git_odb_object_data(*obj);
+	*len = git_odb_object_size(*obj);
+	*type = git_odb_object_type(*obj);
+	return 0;
+}
+
+static int write_and_hash(
+	git_packbuilder *pb,
+	const void *data,
+	size_t len,
+	int (*write_cb)(void *buf, size_t size, void *cb_data),
+	void *cb_data)
+{
+	int error;
+
+	if ((error = write_cb((void *)data, len, cb_data)) < 0)
+		return error;
+
+	return git_hash_update(&pb->ctx, data, len);
+}
+
 static int write_object(
 	git_packbuilder *pb,
 	git_pobject *po,
+	struct made_entry *made,
 	int (*write_cb)(void *buf, size_t size, void *cb_data),
 	void *cb_data)
 {
@@ -323,59 +716,55 @@
 	git_object_t type;
 	unsigned char hdr[10], *zbuf = NULL;
 	void *data = NULL;
-	size_t hdr_len, zbuf_len = COMPRESS_BUFLEN, data_len, oid_size;
+	size_t hdr_len, zbuf_len = COMPRESS_BUFLEN, data_len;
+	bool copied, damaged = false;
 	int error;
 
-	oid_size = git_oid_size(pb->oid_type);
-
-	/* Simple Git Desktop: and the writing, whoever takes the pack */
+	/* Simple Git Desktop: a push or fetch that was cancelled doesn't go on with the next object */
 	if ((error = git_server_wait__check(0, 0)) < 0)
 		return error;
 
-	/*
-	 * If we have a delta base, let's use the delta to save space.
-	 * Otherwise load the whole object. 'data' ends up pointing to
-	 * whatever data we want to put into the packfile.
-	 */
-	if (po->delta) {
-		if (po->delta_data)
-			data = po->delta_data;
-		else if ((error = get_delta(&data, pb->odb, po)) < 0)
-				goto done;
+	if (po->copy) {
+		if ((error = copy_object(&copied, pb, po, write_cb, cb_data)) < 0)
+			return error;
 
-		data_len = po->delta_size;
-		type = GIT_PACKFILE_REF_DELTA;
-	} else {
-		if ((error = git_odb_read(&obj, pb->odb, &po->id)) < 0)
-			goto done;
+		if (copied) {
+			pb->nr_written++;
+			return 0;
+		}
 
-		data = (void *)git_odb_object_data(obj);
-		data_len = git_odb_object_size(obj);
-		type = git_odb_object_type(obj);
+		/* Simple Git Desktop: this copy is damaged, so the object goes whole, from any good one */
+		po->copy = 0;
+		po->delta = NULL;
+		damaged = true;
+	}
+
+	if (made) {
+		data_len = made->size;
+		type = made->type;
+	} else if ((error = read_entry(&data, &data_len, &type, &obj, pb, po, damaged)) < 0) {
+		return error;
 	}
 
 	/* Write header */
 	if ((error = git_packfile__object_header(&hdr_len, hdr, data_len, type)) < 0 ||
-	    (error = write_cb(hdr, hdr_len, cb_data)) < 0 ||
-	    (error = git_hash_update(&pb->ctx, hdr, hdr_len)) < 0)
+	    (error = write_and_hash(pb, hdr, hdr_len, write_cb, cb_data)) < 0)
 		goto done;
 
-	if (type == GIT_PACKFILE_REF_DELTA) {
-		if ((error = write_cb(po->delta->id.id, oid_size, cb_data)) < 0 ||
-		    (error = git_hash_update(&pb->ctx, po->delta->id.id, oid_size)) < 0)
-			goto done;
-	}
+	if (type == GIT_PACKFILE_REF_DELTA &&
+	    (error = write_and_hash(pb, po->delta->id.id, git_oid_size(pb->oid_type), write_cb, cb_data)) < 0)
+		goto done;
 
 	/* Write data */
-	if (po->z_delta_size) {
-		data_len = po->z_delta_size;
-
-		if ((error = write_cb(data, data_len, cb_data)) < 0 ||
-			(error = git_hash_update(&pb->ctx, data, data_len)) < 0)
-			goto done;
+	if (made) {
+		error = write_and_hash(pb, made->data, made->len, write_cb, cb_data);
+	} else if (po->z_delta_size) {
+		error = write_and_hash(pb, data, po->z_delta_size, write_cb, cb_data);
 	} else {
-		zbuf = git__malloc(zbuf_len);
-		GIT_ERROR_CHECK_ALLOC(zbuf);
+		if ((zbuf = git__malloc(zbuf_len)) == NULL) {
+			error = -1;
+			goto done;
+		}
 
 		git_zstream_reset(&pb->zstream);
 
@@ -384,74 +773,65 @@
 
 		while (!git_zstream_done(&pb->zstream)) {
 			if ((error = git_zstream_get_output(zbuf, &zbuf_len, &pb->zstream)) < 0 ||
-				(error = write_cb(zbuf, zbuf_len, cb_data)) < 0 ||
-				(error = git_hash_update(&pb->ctx, zbuf, zbuf_len)) < 0)
+			    (error = write_and_hash(pb, zbuf, zbuf_len, write_cb, cb_data)) < 0)
 				goto done;
 
 			zbuf_len = COMPRESS_BUFLEN; /* reuse buffer */
 		}
 	}
 
-	/*
-	 * If po->delta is true, data is a delta and it is our
-	 * responsibility to free it (otherwise it's a git_object's
-	 * data). We set po->delta_data to NULL in case we got the
-	 * data from there instead of get_delta(). If we didn't,
-	 * there's no harm.
-	 */
-	if (po->delta) {
-		git__free(data);
-		po->delta_data = NULL;
-	}
-
-	pb->nr_written++;
+	if (!error)
+		pb->nr_written++;
 
 done:
+	/* (a delta is ours, an object belongs to `obj`) */
+	if (obj)
+		git_odb_object_free(obj);
+	else
+		git__free(data);
+
 	git__free(zbuf);
-	git_odb_object_free(obj);
 	return error;
 }
 
-enum write_one_status {
-	WRITE_ONE_SKIP = -1, /* already written */
-	WRITE_ONE_BREAK = 0, /* writing this will bust the limit; not written */
-	WRITE_ONE_WRITTEN = 1, /* normal */
-	WRITE_ONE_RECURSIVE = 2 /* already scheduled to be written */
-};
-
-static int write_one(
-	enum write_one_status *status,
-	git_packbuilder *pb,
-	git_pobject *po,
-	int (*write_cb)(void *buf, size_t size, void *cb_data),
-	void *cb_data)
+/*
+ * Simple Git Desktop: puts an object behind the others, and its base before
+ * it. Not by calling itself, as upstream did: a chain that is copied can be of
+ * any length.
+ */
+static int add_with_bases(git_pobject **order, size_t *len, git_packbuilder *pb, git_pobject *po)
 {
 	int error;
 
-	if (po->recursing) {
-		*status = WRITE_ONE_RECURSIVE;
-		return 0;
-	} else if (po->written) {
-		*status = WRITE_ONE_SKIP;
-		return 0;
-	}
+	git_vector_clear(&pb->chain);
+
+	for (; po && !po->written; po = po->delta) {
+		if (po->recursing) {
+			/* A circle: the last one goes without its base. */
+			git_pobject *last = git_vector_last(&pb->chain);
+
+			last->delta = NULL;
+			last->copy = 0;
+			git__free(last->delta_data);
+			last->delta_data = NULL;
+			last->z_delta_size = 0;
+			break;
+		}
 
-	if (po->delta) {
 		po->recursing = 1;
 
-		if ((error = write_one(status, pb, po->delta, write_cb, cb_data)) < 0)
+		if ((error = git_vector_insert(&pb->chain, po)) < 0)
 			return error;
-
-		/* we cannot depend on this one */
-		if (*status == WRITE_ONE_RECURSIVE)
-			po->delta = NULL;
 	}
 
-	*status = WRITE_ONE_WRITTEN;
-	po->written = 1;
-	po->recursing = 0;
+	while ((po = git_vector_last(&pb->chain)) != NULL) {
+		git_vector_pop(&pb->chain);
+		po->written = 1;
+		po->recursing = 0;
+		order[(*len)++] = po;
+	}
 
-	return write_object(pb, po, write_cb, cb_data);
+	return 0;
 }
 
 GIT_INLINE(void) add_to_write_order(git_pobject **wo, size_t *endp,
@@ -626,26 +1006,332 @@
 			add_family_to_write_order(wo, &wo_end, po);
 	}
 
-	if (wo_end != pb->nr_objects) {
-		git__free(wo);
-		git_error_set(GIT_ERROR_INVALID, "invalid write order");
-		return -1;
-	}
+	if (wo_end != pb->nr_objects) {
+		git__free(wo);
+		git_error_set(GIT_ERROR_INVALID, "invalid write order");
+		return -1;
+	}
+
+	*out = wo;
+	return 0;
+}
+
+/*
+ * Simple Git Desktop: more than one thread. They compare objects for deltas,
+ * and compress what isn't copied while the pack is written; the thread that
+ * began writes, tells the progress and looks for a cancel, because only it is
+ * known to the application. `progress_mutex` guards what they share, and
+ * `progress_cond` wakes the one that waits for them.
+ */
+#define LOOK_INTERVAL 50 /* ms: how often it looks for a cancel */
+
+#define BYTES_FOR_A_THREAD (1024 * 1024) /* it has started and ended before it saves time for less */
+
+static size_t threads_for(git_packbuilder *pb, size_t jobs, uint64_t bytes)
+{
+	size_t threads = pb->config_threads >= 0 ? (size_t)pb->config_threads : pb->nr_threads;
+	size_t processors = (size_t)max(git__online_cpus(), 1);
+
+#ifndef GIT_THREADS
+	threads = 1;
+#endif
+	if (!threads || threads > processors)
+		threads = processors;
+
+	threads = min(threads, jobs);
+	return (uint64_t)threads * BYTES_FOR_A_THREAD <= bytes ? threads : (size_t)(bytes / BYTES_FOR_A_THREAD);
+}
+
+/* How many threads can be started from now on: a test counts them, and makes it fewer than there should be. */
+int git_packbuilder__threads_to_be_had = INT_MAX;
+
+#ifdef GIT_THREADS
+
+static int start_thread(git_thread *thread, void *(*work)(void *), void *payload)
+{
+	if (git_packbuilder__threads_to_be_had <= 0)
+		return -1;
+
+	if (git_packbuilder__threads_to_be_had != INT_MAX)
+		git_packbuilder__threads_to_be_had--;
+
+	return git_thread_create(thread, work, payload);
+}
+
+/* With the lock: whoever waits looks for a cancel, but not for each object. */
+static void wake_to_look(git_packbuilder *pb)
+{
+	uint64_t now = git_time_monotonic();
+
+	if (now - pb->last_look >= LOOK_INTERVAL) {
+		pb->last_look = now;
+		git_cond_signal(&pb->progress_cond);
+	}
+}
+
+/* Entries that are made while others are written */
+#define MAKE_AT_ONCE (32 * 1024 * 1024) /* what they may have before it is compressed */
+#define MAKE_LARGEST MAKE_AT_ONCE /* a larger one is compressed in pieces by the one who writes */
+
+static void made_entry_dispose(struct made_entry *made)
+{
+	git__free(made->data);
+	git_error_free(made->why);
+	memset(made, 0, sizeof(*made));
+}
+
+static int make_entry(struct made_entry *made, git_packbuilder *pb, git_pobject *po, git_zstream *zstream)
+{
+	git_odb_object *obj;
+	void *data;
+	int error;
+
+	if ((error = read_entry(&data, &made->size, &made->type, &obj, pb, po, false)) < 0)
+		return error;
+
+	error = deflate_all(&made->data, &made->len, zstream, data, made->size);
+
+	if (obj)
+		git_odb_object_free(obj);
+	else
+		git__free(data);
+
+	return error;
+}
+
+struct makers {
+	git_packbuilder *pb;
+	git_pobject **order;
+	struct made_entry *made;
+	size_t len, next, at_once, nr_threads;
+	git_thread *threads;
+	git_cond room;
+};
+
+static size_t entry_cost(const git_pobject *po)
+{
+	return (po->delta ? po->delta_size : po->size) + 512;
+}
+
+static void *make_entries(void *arg)
+{
+	struct makers *makers = arg;
+	git_packbuilder *pb = makers->pb;
+	git_zstream zstream = GIT_ZSTREAM_INIT;
+	int no_zstream = init_deflate(&zstream, pb);
+
+	if (git_packbuilder__progress_lock(pb) != 0)
+		return NULL;
+
+	while (!git_atomic32_get(&pb->stopped)) {
+		struct made_entry made = { NULL };
+		size_t i, cost;
+
+		while (makers->next < makers->len && !makers->made[makers->next].wanted)
+			makers->next++;
+
+		if ((i = makers->next) == makers->len)
+			break;
+
+		cost = entry_cost(makers->order[i]);
+
+		if (makers->at_once && makers->at_once + cost > MAKE_AT_ONCE) {
+			git_cond_wait(&makers->room, &pb->progress_mutex);
+			continue;
+		}
+
+		makers->next++;
+		makers->at_once += cost;
+		/* (the next one may find room, too, or the end: `room` wakes one at a time) */
+		git_cond_signal(&makers->room);
+		git_packbuilder__progress_unlock(pb);
+
+		made.error = no_zstream ? -1 : make_entry(&made, pb, makers->order[i], &zstream);
+
+		if (made.error < 0)
+			git_error_save(&made.why);
+
+		made.wanted = made.done = 1;
+
+		if (git_packbuilder__progress_lock(pb) != 0)
+			return NULL;
+
+		makers->made[i] = made;
+		git_cond_signal(&pb->progress_cond);
+	}
+
+	git_cond_signal(&makers->room);
+	git_packbuilder__progress_unlock(pb);
+	git_zstream_free(&zstream);
+	return NULL;
+}
+
+static int start_makers(struct makers *makers, git_packbuilder *pb, git_pobject **order, size_t len)
+{
+	size_t i, jobs = 0, threads;
+	uint64_t bytes = 0;
+
+	memset(makers, 0, sizeof(*makers));
+	makers->pb = pb;
+	makers->order = order;
+	makers->len = len;
+
+	if (threads_for(pb, len, UINT64_MAX) < 2)
+		return 0;
+
+	makers->made = git__calloc(len, sizeof(*makers->made));
+	GIT_ERROR_CHECK_ALLOC(makers->made);
+
+	for (i = 0; i < len; i++) {
+		if (order[i]->copy || order[i]->z_delta_size || entry_cost(order[i]) > MAKE_LARGEST)
+			continue;
+
+		makers->made[i].wanted = 1;
+		bytes += entry_cost(order[i]);
+		jobs++;
+	}
+
+	if ((threads = threads_for(pb, jobs, bytes)) > 1) {
+		makers->threads = git__calloc(threads, sizeof(*makers->threads));
+		GIT_ERROR_CHECK_ALLOC(makers->threads);
+
+		if (git_cond_init(&makers->room) != 0) {
+			git__free(makers->threads);
+			makers->threads = NULL;
+			threads = 0;
+		}
+
+		git_atomic32_set(&pb->stopped, 0);
+
+		for (i = 0; i < threads; i++) {
+			if (start_thread(&makers->threads[i], make_entries, makers) != 0)
+				break;
+
+			makers->nr_threads++;
+		}
+	}
+
+	/* (without one the thread that writes does all) */
+	if (!makers->nr_threads) {
+		git__free(makers->made);
+		makers->made = NULL;
+	}
+
+	return 0;
+}
+
+static void stop_makers(struct makers *makers)
+{
+	size_t i;
+
+	if (makers->nr_threads) {
+		git_packbuilder__progress_lock(makers->pb);
+		git_atomic32_set(&makers->pb->stopped, 1);
+		git_cond_signal(&makers->room);
+		git_packbuilder__progress_unlock(makers->pb);
+
+		for (i = 0; i < makers->nr_threads; i++)
+			git_thread_join(&makers->threads[i], NULL);
+
+		for (i = 0; i < makers->len; i++)
+			made_entry_dispose(&makers->made[i]);
+	}
+
+	if (makers->threads)
+		git_cond_free(&makers->room);
+
+	git__free(makers->threads);
+	git__free(makers->made);
+}
+
+/* Waits for an entry; `out` is NULL when nobody makes it. */
+static int wait_for_entry(struct made_entry **out, struct makers *makers, size_t i)
+{
+	struct made_entry *made = makers->made ? &makers->made[i] : NULL;
+	git_packbuilder *pb = makers->pb;
+	int error = 0;
+
+	*out = NULL;
+
+	if (!made || !made->wanted)
+		return 0;
+
+	GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
+
+	while (!made->done) {
+		git_cond_wait(&pb->progress_cond, &pb->progress_mutex);
+		git_packbuilder__progress_unlock(pb);
+
+		if ((error = git_server_wait__check(0, 0)) < 0)
+			return error;
+
+		GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
+	}
+
+	git_packbuilder__progress_unlock(pb);
+
+	if (made->error < 0) {
+		git_error_restore(made->why);
+		made->why = NULL;
+		return made->error;
+	}
+
+	*out = made;
+	return 0;
+}
+
+static int entry_is_written(struct makers *makers, size_t i, size_t cost)
+{
+	made_entry_dispose(&makers->made[i]);
+
+	GIT_ASSERT(git_packbuilder__progress_lock(makers->pb) == 0);
+	makers->at_once -= cost;
+	git_cond_signal(&makers->room);
+	git_packbuilder__progress_unlock(makers->pb);
+	return 0;
+}
+
+#else
+
+struct makers {
+	int unused;
+};
+
+static int start_makers(struct makers *makers, git_packbuilder *pb, git_pobject **order, size_t len)
+{
+	GIT_UNUSED(makers); GIT_UNUSED(pb); GIT_UNUSED(order); GIT_UNUSED(len);
+	return 0;
+}
+
+static void stop_makers(struct makers *makers)
+{
+	GIT_UNUSED(makers);
+}
 
-	*out = wo;
+static int wait_for_entry(struct made_entry **out, struct makers *makers, size_t i)
+{
+	GIT_UNUSED(makers); GIT_UNUSED(i);
+	*out = NULL;
+	return 0;
+}
+
+static int entry_is_written(struct makers *makers, size_t i, size_t cost)
+{
+	GIT_UNUSED(makers); GIT_UNUSED(i); GIT_UNUSED(cost);
 	return 0;
 }
 
+#endif
+
 static int write_pack(git_packbuilder *pb,
 	int (*write_cb)(void *buf, size_t size, void *cb_data),
 	void *cb_data)
 {
-	git_pobject **write_order;
-	git_pobject *po;
-	enum write_one_status status;
+	git_pobject **write_order, **order = NULL;
+	struct makers makers;
 	struct git_pack_header ph;
 	git_oid entry_oid;
-	size_t i = 0;
+	size_t i, len = 0;
 	int error;
 
 	if ((error = compute_write_order(&write_order, pb)) < 0)
@@ -657,45 +1343,60 @@
 		goto done;
 	}
 
+	/* Simple Git Desktop: with the bases where they go, before the first is written */
+	if (pb->nr_objects) {
+		order = git__calloc(pb->nr_objects, sizeof(*order));
+
+		for (i = 0; order && !error && i < pb->nr_objects; i++)
+			error = add_with_bases(order, &len, pb, write_order[i]);
+
+		if (!order || error < 0) {
+			error = -1;
+			goto done;
+		}
+	}
+
 	/* Write pack header */
 	ph.hdr_signature = htonl(PACK_SIGNATURE);
 	ph.hdr_version = htonl(PACK_VERSION);
 	ph.hdr_entries = htonl(pb->nr_objects);
 
-	if ((error = write_cb(&ph, sizeof(ph), cb_data)) < 0 ||
-		(error = git_hash_update(&pb->ctx, &ph, sizeof(ph))) < 0)
+	if ((error = write_and_hash(pb, &ph, sizeof(ph), write_cb, cb_data)) < 0)
 		goto done;
 
-	pb->nr_remaining = pb->nr_objects;
-	do {
-		pb->nr_written = 0;
-		for ( ; i < pb->nr_objects; ++i) {
-			po = write_order[i];
+	pb->nr_written = 0;
 
-			if ((error = write_one(&status, pb, po, write_cb, cb_data)) < 0)
-				goto done;
-		}
+	if ((error = start_makers(&makers, pb, order, len)) < 0)
+		goto stop;
 
-		pb->nr_remaining -= pb->nr_written;
-	} while (pb->nr_remaining && i < pb->nr_objects);
+	for (i = 0; i < len; i++) {
+		size_t cost = (order[i]->delta ? order[i]->delta_size : order[i]->size) + 512;
+		struct made_entry *made;
+
+		if ((error = wait_for_entry(&made, &makers, i)) < 0 ||
+		    (error = write_object(pb, order[i], made, write_cb, cb_data)) < 0 ||
+		    (made && (error = entry_is_written(&makers, i, cost)) < 0))
+			goto stop;
+	}
 
 	memset(&entry_oid, 0, sizeof(git_oid));
 
 	if ((error = git_hash_final(entry_oid.id, &pb->ctx)) < 0)
-		goto done;
+		goto stop;
 
 	error = write_cb(entry_oid.id, git_oid_size(pb->oid_type), cb_data);
 
+stop:
+	stop_makers(&makers);
+
 done:
 	/* if callback cancelled writing, we must still free delta_data */
-	for ( ; i < pb->nr_objects; ++i) {
-		po = write_order[i];
-		if (po->delta_data) {
-			git__free(po->delta_data);
-			po->delta_data = NULL;
-		}
+	for (i = 0; i < pb->nr_objects; i++) {
+		git__free(pb->object_list[i].delta_data);
+		pb->object_list[i].delta_data = NULL;
 	}
 
+	git__free(order);
 	git__free(write_order);
 	return error;
 }
@@ -777,7 +1478,12 @@
 
 	*ret = 0;
 
-	/* TODO: support reuse-delta */
+	/*
+	 * Simple Git Desktop: one pack has both, and at least the target whole.
+	 * Whoever made it has looked for deltas between its objects.
+	 */
+	if (trg_object->pack && trg_object->pack == src_object->pack)
+		return 0;
 
 	/* Let's not bust the allowed depth. */
 	if (src->depth >= max_depth)
@@ -807,8 +1513,10 @@
 
 	/* Load data if not already done */
 	if (!trg->data) {
-		if (git_odb_read(&obj, pb->odb, &trg_object->id) < 0)
-			return -1;
+		int error = read_for_pack(&obj, pb->odb, &trg_object->id);
+
+		if (error < 0)
+			return error;
 
 		sz = git_odb_object_size(obj);
 		trg->data = git__malloc(sz);
@@ -827,9 +1535,12 @@
 	}
 	if (!src->data) {
 		size_t obj_sz;
+		int error = read_for_pack(&obj, pb->odb, &src_object->id);
+
+		if (error < 0)
+			return error;
 
-		if (git_odb_read(&obj, pb->odb, &src_object->id) < 0 ||
-			!git__is_ulong(obj_sz = git_odb_object_size(obj)))
+		if (!git__is_ulong(obj_sz = git_odb_object_size(obj)))
 			return -1;
 
 		sz = obj_sz;
@@ -896,6 +1607,7 @@
 
 	trg_object->delta = src_object;
 	trg_object->delta_size = delta_size;
+	trg_object->copy = 0;
 	trg->depth = src->depth + 1;
 
 	*ret = 1;
@@ -966,10 +1678,10 @@
 }
 
 static int find_deltas(git_packbuilder *pb, git_pobject **list,
-	size_t *list_size, size_t window, size_t depth)
+	size_t *list_size, size_t window, size_t depth, bool is_alone)
 {
 	git_pobject *po;
-	git_str zbuf = GIT_STR_INIT;
+	git_zstream zstream = GIT_ZSTREAM_INIT;
 	struct unpacked *array;
 	size_t idx = 0, count = 0;
 	size_t mem_usage = 0;
@@ -979,6 +1691,9 @@
 	array = git__calloc(window, sizeof(struct unpacked));
 	GIT_ERROR_CHECK_ALLOC(array);
 
+	if ((error = init_deflate(&zstream, pb)) < 0)
+		goto on_error;
+
 	for (;;) {
 		struct unpacked *n = array + idx;
 		size_t max_depth, j, best_base = SIZE_MAX;
@@ -990,10 +1705,17 @@
 		}
 
 		pb->nr_deltified += 1;
-		if ((error = report_delta_progress(pb, pb->nr_deltified, false)) < 0) {
+		if (is_alone) {
+			if ((error = report_delta_progress(pb, pb->nr_deltified, false)) < 0) {
 				GIT_ASSERT(git_packbuilder__progress_unlock(pb) == 0);
 				goto on_error;
+			}
 		}
+#ifdef GIT_THREADS
+		else {
+			wake_to_look(pb);
+		}
+#endif
 
 		po = *list++;
 		(*list_size)--;
@@ -1039,10 +1761,11 @@
 				break;
 
 			/* Simple Git Desktop: and the search for deltas */
-			if ((error = git_server_wait__check(0, 0)) < 0)
+			if ((error = is_alone ? git_server_wait__check(0, 0) :
+					(git_atomic32_get(&pb->stopped) ? GIT_EUSER : 0)) < 0)
 				goto on_error;
 
-			if (try_delta(pb, n, m, max_depth, &mem_usage, &ret) < 0)
+			if ((error = try_delta(pb, n, m, max_depth, &mem_usage, &ret)) < 0)
 				goto on_error;
 			if (ret < 0)
 				break;
@@ -1065,16 +1788,13 @@
 		 * between writes at that moment.
 		 */
 		if (po->delta_data) {
-			if (git_zstream_deflatebuf(&zbuf, po->delta_data, po->delta_size) < 0)
+			unsigned char *z_delta = NULL;
+
+			if ((error = deflate_all(&z_delta, &po->z_delta_size, &zstream, po->delta_data, po->delta_size)) < 0)
 				goto on_error;
 
 			git__free(po->delta_data);
-			po->delta_data = git__malloc(zbuf.size);
-			GIT_ERROR_CHECK_ALLOC(po->delta_data);
-
-			memcpy(po->delta_data, zbuf.ptr, zbuf.size);
-			po->z_delta_size = zbuf.size;
-			git_str_clear(&zbuf);
+			po->delta_data = z_delta;
 
 			GIT_ASSERT(git_packbuilder__cache_lock(pb) == 0);
 			pb->delta_cache_size -= po->delta_size;
@@ -1122,228 +1842,437 @@
 		git__free(array[i].data);
 	}
 	git__free(array);
-	git_str_dispose(&zbuf);
+	git_zstream_free(&zstream);
 
 	return error;
 }
 
-#ifdef GIT_THREADS
+/*
+ * Simple Git Desktop: the list is cut into pieces that are searched on their
+ * own, the same ones for any number of threads, so that the pack is, too.
+ */
+#define PIECE_LEAST 256
+#define PIECES_MOST 64
 
-struct thread_params {
-	git_thread thread;
+struct searchers {
 	git_packbuilder *pb;
-
 	git_pobject **list;
+	size_t ends[PIECES_MOST];
+	size_t nr_pieces, next, window, depth, at_work;
+	int error;
+	git_error *why;
+};
 
-	git_cond cond;
-	git_mutex mutex;
+static void cut_into_pieces(struct searchers *all, size_t len)
+{
+	size_t pieces = min(max(len / PIECE_LEAST, 1), PIECES_MOST), at = 0, i;
 
-	size_t list_size;
-	size_t remaining;
+	for (i = 1; i < pieces; i++) {
+		size_t end = (size_t)((uint64_t)len * i / pieces), latest = min(end + len / pieces / 2, len);
 
-	size_t window;
-	size_t depth;
-	size_t working;
-	size_t data_ready;
+		/* (versions of one file stay together, if they aren't too many) */
+		while (end < latest && all->list[end]->hash && all->list[end]->hash == all->list[end - 1]->hash)
+			end++;
 
-	/* A pb->progress_cb can stop the packing process by returning an error.
-	   When that happens, all threads observe the error and stop voluntarily. */
-	bool stopped;
-};
+		if (end > at && end < len)
+			all->ends[all->nr_pieces++] = at = end;
+	}
 
-static void *threaded_find_deltas(void *arg)
+	all->ends[all->nr_pieces++] = len;
+}
+
+static int search_piece(struct searchers *all, size_t nth, bool is_alone)
 {
-	struct thread_params *me = arg;
+	size_t from = nth ? all->ends[nth - 1] : 0, len = all->ends[nth] - from;
 
-	while (me->remaining) {
-		if (find_deltas(me->pb, me->list, &me->remaining,
-				me->window, me->depth) < 0) {
-			me->stopped = true;
-			GIT_ASSERT_WITH_RETVAL(git_packbuilder__progress_lock(me->pb) == 0, NULL);
-			me->working = false;
-			git_cond_signal(&me->pb->progress_cond);
-			GIT_ASSERT_WITH_RETVAL(git_packbuilder__progress_unlock(me->pb) == 0, NULL);
-			return NULL;
-		}
+	return find_deltas(all->pb, all->list + from, &len, all->window, all->depth, is_alone);
+}
+
+#ifdef GIT_THREADS
+
+static void *search_pieces(void *arg)
+{
+	struct searchers *all = arg;
+	git_packbuilder *pb = all->pb;
+
+	if (git_packbuilder__progress_lock(pb) != 0)
+		return NULL;
 
-		GIT_ASSERT_WITH_RETVAL(git_packbuilder__progress_lock(me->pb) == 0, NULL);
-		me->working = 0;
-		git_cond_signal(&me->pb->progress_cond);
-		GIT_ASSERT_WITH_RETVAL(git_packbuilder__progress_unlock(me->pb) == 0, NULL);
+	while (all->next < all->nr_pieces && !git_atomic32_get(&pb->stopped)) {
+		size_t nth = all->next++;
+		int error;
 
-		if (git_mutex_lock(&me->mutex)) {
-			git_error_set(GIT_ERROR_THREAD, "unable to lock packfile condition mutex");
+		git_packbuilder__progress_unlock(pb);
+		error = search_piece(all, nth, false);
+
+		if (git_packbuilder__progress_lock(pb) != 0)
 			return NULL;
+
+		/* (the first error is the one that is told) */
+		if (error < 0 && !git_atomic32_get(&pb->stopped)) {
+			all->error = error;
+			git_error_save(&all->why);
+			git_atomic32_set(&pb->stopped, 1);
 		}
+	}
 
-		while (!me->data_ready)
-			git_cond_wait(&me->cond, &me->mutex);
+	all->at_work--;
+	git_cond_signal(&pb->progress_cond);
+	git_packbuilder__progress_unlock(pb);
+	return NULL;
+}
 
-		/*
-		 * We must not set ->data_ready before we wait on the
-		 * condition because the main thread may have set it to 1
-		 * before we get here. In order to be sure that new
-		 * work is available if we see 1 in ->data_ready, it
-		 * was initialized to 0 before this thread was spawned
-		 * and we reset it to 0 right away.
-		 */
-		me->data_ready = 0;
-		git_mutex_unlock(&me->mutex);
+static int search_with_threads(struct searchers *all, size_t nr_threads)
+{
+	git_packbuilder *pb = all->pb;
+	git_thread *threads;
+	size_t i, started = 0;
+	int error = 0;
+
+	threads = git__calloc(nr_threads, sizeof(*threads));
+	GIT_ERROR_CHECK_ALLOC(threads);
+
+	git_atomic32_set(&pb->stopped, 0);
+	GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
+
+	for (i = 0; i < nr_threads; i++) {
+		if (start_thread(&threads[i], search_pieces, all) != 0)
+			break;
+
+		started++;
+		all->at_work++;
 	}
-	/* leave ->working 1 so that this doesn't get more work assigned */
-	return NULL;
+
+	while (all->at_work) {
+		uint32_t count = pb->nr_deltified;
+
+		git_cond_wait(&pb->progress_cond, &pb->progress_mutex);
+
+		if (error < 0)
+			continue;
+
+		git_packbuilder__progress_unlock(pb);
+
+		if ((error = git_server_wait__check(0, 0)) < 0 ||
+		    (error = report_delta_progress(pb, count, false)) < 0)
+			git_atomic32_set(&pb->stopped, 1);
+
+		git_packbuilder__progress_lock(pb);
+	}
+
+	git_packbuilder__progress_unlock(pb);
+
+	for (i = 0; i < started; i++)
+		git_thread_join(&threads[i], NULL);
+
+	git__free(threads);
+
+	if (!error && all->error < 0) {
+		git_error_restore(all->why);
+		return all->error;
+	}
+
+	git_error_free(all->why);
+
+	/* (no thread to be had: what is left is done here) */
+	while (!error && all->next < all->nr_pieces)
+		error = search_piece(all, all->next++, true);
+
+	return error;
 }
 
+#endif
+
 static int ll_find_deltas(git_packbuilder *pb, git_pobject **list,
 			  size_t list_size, size_t window, size_t depth)
 {
-	struct thread_params *p;
+	struct searchers all = { pb, list };
+	uint64_t bytes = 0;
+	size_t threads, i;
+	int error = 0;
+
+	all.window = window;
+	all.depth = depth;
+	cut_into_pieces(&all, list_size);
+
+	for (i = 0; i < list_size; i++)
+		bytes += list[i]->size;
+
+	threads = threads_for(pb, all.nr_pieces, bytes);
+
+#ifdef GIT_THREADS
+	if (threads > 1)
+		return search_with_threads(&all, threads);
+#endif
+
+	GIT_UNUSED(threads);
+
+	while (!error && all.next < all.nr_pieces)
+		error = search_piece(&all, all.next++, true);
+
+	return error;
+}
+
+/* Simple Git Desktop: from here to git_packbuilder__prepare, what can be copied (README.md, patch 31) */
+
+static void release_packs(git_packbuilder *pb)
+{
+	struct git_pack_file *p;
 	size_t i;
-	int ret, active_threads = 0;
 
-	if (!pb->nr_threads)
-		pb->nr_threads = git__online_cpus();
+	git_vector_foreach(&pb->packs, i, p)
+		git_mwindow_put_pack(p);
+
+	git_vector_clear(&pb->packs);
+}
+
+static int by_pack_and_offset(const void *_a, const void *_b)
+{
+	const git_pobject *a = _a, *b = _b;
+
+	if (a->pack != b->pack)
+		return (uintptr_t)a->pack < (uintptr_t)b->pack ? -1 : 1;
+
+	return a->pack_offset < b->pack_offset ? -1 : (a->pack_offset > b->pack_offset);
+}
+
+/* Which pack has each object, if one does: a list of those, one pack after the other. */
+static int locate_objects(git_pobject **list, size_t *len, git_packbuilder *pb)
+{
+	struct git_pack_file *last = NULL;
+	size_t i, k;
+	int error;
+
+	*len = 0;
+
+	for (i = 0; i < pb->nr_objects; i++) {
+		git_pobject *po = pb->object_list + i;
+		struct git_pack_entry e;
+
+		if ((i % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
+			return error;
+
+		if (po->copy)
+			po->delta = NULL;
+
+		po->copy = 0;
+		po->pack = NULL;
+
+		if (git_odb__find_packed(&e, pb->odb, &po->id) < 0)
+			continue;
+
+		/* (one of these holds the pack for all its objects) */
+		if (e.p == last || git_vector_search(&k, &pb->packs, e.p) == 0) {
+			git_mwindow_put_pack(e.p);
+		} else if ((error = git_vector_insert_sorted(&pb->packs, e.p, NULL)) < 0) {
+			git_mwindow_put_pack(e.p);
+			return error;
+		}
 
-	if (pb->nr_threads <= 1) {
-		return find_deltas(pb, list, &list_size, window, depth);
+		last = po->pack = e.p;
+		po->pack_offset = e.offset;
+		list[(*len)++] = po;
 	}
 
-	p = git__mallocarray(pb->nr_threads, sizeof(*p));
-	GIT_ERROR_CHECK_ALLOC(p);
+	git_error_clear();
+	git__tsort((void **)list, *len, by_pack_and_offset);
+	return 0;
+}
+
+static int by_place(const void *key, const void *_place)
+{
+	const git_packfile_place *place = _place;
+	off64_t offset = *(const off64_t *)key;
+
+	return offset < place->offset ? -1 : (offset > place->offset);
+}
+
+/* A delta is copied when its base goes into the new pack, too. */
+static void copy_with_base(git_pobject *po, git_pobject *base)
+{
+	if (base && base != po && base->type == po->type) {
+		po->delta = base;
+		po->copy = 1;
+	}
+}
 
-	/* Partition the work among the threads */
-	for (i = 0; i < pb->nr_threads; ++i) {
-		size_t sub_size = list_size / (pb->nr_threads - i);
+static int by_base_offset(const void *_a, const void *_b)
+{
+	const git_pobject *a = _a, *b = _b;
+	return a->offset < b->offset ? -1 : (a->offset > b->offset);
+}
 
-		/* don't use too small segments or no deltas will be found */
-		if (sub_size < 2*window && i+1 < pb->nr_threads)
-			sub_size = 0;
+/* The objects of one pack: which of its entries are what is needed here. */
+static int find_copies_in(git_packbuilder *pb, git_pobject **list, size_t len)
+{
+	struct git_pack_file *p = list[0]->pack;
+	git_packfile_place *places = NULL;
+	git_pobject **orphans = NULL;
+	size_t i, n = 0, nr_orphans = 0;
+	int error = 0;
 
-		p[i].pb = pb;
-		p[i].window = window;
-		p[i].depth = depth;
-		p[i].working = 1;
-		p[i].data_ready = 0;
-		p[i].stopped = 0;
+	places = git__calloc(len, sizeof(*places));
+	orphans = git__calloc(len, sizeof(*orphans));
 
-		/* try to split chunks on "path" boundaries */
-		while (sub_size && sub_size < list_size &&
-		       list[sub_size]->hash &&
-		       list[sub_size]->hash == list[sub_size-1]->hash)
-			sub_size++;
+	if (!places || !orphans) {
+		error = -1;
+		goto done;
+	}
 
-		p[i].list = list;
-		p[i].list_size = sub_size;
-		p[i].remaining = sub_size;
+	for (i = 0; i < len; i++) {
+		if (n && places[n - 1].offset == list[i]->pack_offset)
+			continue;
 
-		list += sub_size;
-		list_size -= sub_size;
+		places[n].offset = list[i]->pack_offset;
+		places[n++].payload = list[i];
 	}
 
-	/* Start work threads */
-	for (i = 0; i < pb->nr_threads; ++i) {
-		if (!p[i].list_size)
+	/* (without a CRC, or with a pack that can't be read, nothing is copied) */
+	if (git_packfile_find_places(p, places, n) < 0)
+		goto done;
+
+	for (i = 0; i < n; i++) {
+		git_packfile_place *place = &places[i], *base;
+		git_pobject *po = place->payload, *base_po = NULL;
+		git_packfile_entry_head head;
+		git_oid id;
+
+		if ((i % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
+			goto done;
+
+		if (place->found != 1 ||
+		    git_packfile_nth_id(&id, p, place->nth) < 0 ||
+		    !git_oid_equal(&id, &po->id) ||
+		    git_packfile_read_entry_head(&head, p, place->offset, place->end) < 0)
 			continue;
 
-		git_mutex_init(&p[i].mutex);
-		git_cond_init(&p[i].cond);
+		po->pack_end = place->end;
+		po->pack_data = head.data;
+		po->pack_crc = place->crc;
 
-		ret = git_thread_create(&p[i].thread,
-					threaded_find_deltas, &p[i]);
-		if (ret) {
-			git_error_set(GIT_ERROR_THREAD, "unable to create thread");
-			return -1;
+		switch ((int)head.type) {
+		case GIT_PACKFILE_REF_DELTA:
+			po->delta_size = head.size;
+
+			if (git_packbuilder_pobjectmap_get(&base_po, &pb->object_ix, &head.base_id) == 0)
+				copy_with_base(po, base_po);
+			break;
+		case GIT_PACKFILE_OFS_DELTA:
+			po->delta_size = head.size;
+			base = bsearch(&head.base_offset, places, n, sizeof(*places), by_place);
+
+			if (base && base->found == 1) {
+				copy_with_base(po, base->payload);
+			} else {
+				po->offset = head.base_offset;
+				orphans[nr_orphans++] = po;
+			}
+			break;
+		default:
+			po->copy = (head.type == po->type && head.size == po->size);
 		}
-		active_threads++;
 	}
 
-	/*
-	 * Now let's wait for work completion.  Each time a thread is done
-	 * with its work, we steal half of the remaining work from the
-	 * thread with the largest number of unprocessed objects and give
-	 * it to that newly idle thread.  This ensure good load balancing
-	 * until the remaining object list segments are simply too short
-	 * to be worth splitting anymore.
-	 */
-	while (active_threads) {
-		struct thread_params *target = NULL;
-		struct thread_params *victim = NULL;
-		size_t sub_size = 0;
-
-		/* Start by locating a thread that has transitioned its
-		 * 'working' flag from 1 -> 0. This indicates that it is
-		 * ready to receive more work using our work-stealing
-		 * algorithm. */
-		GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
-		for (;;) {
-			for (i = 0; !target && i < pb->nr_threads; i++)
-				if (!p[i].working)
-					target = &p[i];
-			if (target)
-				break;
-			git_cond_wait(&pb->progress_cond, &pb->progress_mutex);
+	/* A base that isn't taken from this pack can be taken from another one. */
+	if (!nr_orphans || pb->packs.length < 2)
+		goto done;
+
+	git__tsort((void **)orphans, nr_orphans, by_base_offset);
+	memset(places, 0, len * sizeof(*places));
+
+	for (i = n = 0; i < nr_orphans; i++) {
+		if (!n || places[n - 1].offset != orphans[i]->offset)
+			places[n++].offset = orphans[i]->offset;
+	}
+
+	if (git_packfile_find_places(p, places, n) < 0)
+		goto done;
+
+	for (i = 0; i < nr_orphans; i++) {
+		git_packfile_place *base = bsearch(&orphans[i]->offset, places, n, sizeof(*places), by_place);
+		git_pobject *base_po;
+		git_oid id;
+
+		if (base && base->found == 1 &&
+		    git_packfile_nth_id(&id, p, base->nth) == 0 &&
+		    git_packbuilder_pobjectmap_get(&base_po, &pb->object_ix, &id) == 0)
+			copy_with_base(orphans[i], base_po);
+	}
+
+done:
+	git__free(places);
+	git__free(orphans);
+	return error;
+}
+
+/* Two packs can have two objects each as a delta on the other. One of a circle isn't copied. */
+static void break_circles(git_packbuilder *pb)
+{
+	size_t i;
+
+	/* `filled`: looked at; `recursing`: in this walk */
+	for (i = 0; i < pb->nr_objects; i++)
+		pb->object_list[i].filled = 0;
+
+	for (i = 0; i < pb->nr_objects; i++) {
+		git_pobject *first = pb->object_list + i, *po = first, *last = NULL;
+
+		while (po && !po->filled && !po->recursing) {
+			po->recursing = 1;
+			last = po;
+			po = po->delta;
 		}
 
-		/* At this point we hold the progress lock and have located
-		 * a thread to receive more work. We still need to locate a
-		 * thread from which to steal work (the victim). */
-		for (i = 0; i < pb->nr_threads; i++)
-			if (p[i].remaining > 2*window &&
-			    (!victim || victim->remaining < p[i].remaining))
-				victim = &p[i];
-
-		if (victim && !target->stopped) {
-			sub_size = victim->remaining / 2;
-			list = victim->list + victim->list_size - sub_size;
-			while (sub_size && list[0]->hash &&
-			       list[0]->hash == list[-1]->hash) {
-				list++;
-				sub_size--;
-			}
-			if (!sub_size) {
-				/*
-				 * It is possible for some "paths" to have
-				 * so many objects that no hash boundary
-				 * might be found.  Let's just steal the
-				 * exact half in that case.
-				 */
-				sub_size = victim->remaining / 2;
-				list -= sub_size;
-			}
-			target->list = list;
-			victim->list_size -= sub_size;
-			victim->remaining -= sub_size;
+		if (po && po->recursing) {
+			last->delta = NULL;
+			last->copy = 0;
+			last->pack = NULL;
 		}
-		target->list_size = sub_size;
-		target->remaining = sub_size;
-		target->working = 1; /* even when target->stopped, so that we don't process this thread again */
-		GIT_ASSERT(git_packbuilder__progress_unlock(pb) == 0);
 
-		if (git_mutex_lock(&target->mutex)) {
-			git_error_set(GIT_ERROR_THREAD, "unable to lock packfile condition mutex");
-			git__free(p);
-			return -1;
+		for (po = first; po && po->recursing; po = po->delta) {
+			po->recursing = 0;
+			po->filled = 1;
 		}
+	}
+}
+
+static int find_copies(git_packbuilder *pb)
+{
+	git_pobject **list;
+	size_t i, from, len;
+	int error;
 
-		target->data_ready = 1;
-		git_cond_signal(&target->cond);
-		git_mutex_unlock(&target->mutex);
+	release_packs(pb);
 
-		if (target->stopped || !sub_size) {
-			git_thread_join(&target->thread, NULL);
-			git_cond_free(&target->cond);
-			git_mutex_free(&target->mutex);
-			active_threads--;
-		}
+	list = git__mallocarray(pb->nr_objects, sizeof(*list));
+	GIT_ERROR_CHECK_ALLOC(list);
+
+	if ((error = locate_objects(list, &len, pb)) < 0)
+		goto done;
+
+	for (from = i = 0; i < len; i++) {
+		if (i + 1 < len && list[i + 1]->pack == list[i]->pack)
+			continue;
+
+		if ((error = find_copies_in(pb, list + from, i + 1 - from)) < 0)
+			goto done;
+
+		from = i + 1;
 	}
 
-	git__free(p);
-	return pb->failure;
-}
+	/* What isn't copied counts as in no pack. */
+	for (i = 0; i < len; i++) {
+		if (!list[i]->copy)
+			list[i]->pack = NULL;
+	}
 
-#else
-#define ll_find_deltas(pb, l, ls, w, d) find_deltas(pb, l, &ls, w, d)
-#endif
+	break_circles(pb);
+	git_error_clear();
+
+done:
+	git__free(list);
+	return error;
+}
 
 int git_packbuilder__prepare(git_packbuilder *pb)
 {
@@ -1351,9 +2280,17 @@
 	size_t i, n = 0;
 	int error;
 
-	if (pb->nr_objects == 0 || pb->done || pb->window_size == 0)
+	if (pb->nr_objects == 0 || pb->done)
 		return 0; /* nothing to do */
 
+	if ((error = find_copies(pb)) < 0)
+		return error;
+
+	if (pb->window_size == 0) {
+		pb->done = true;
+		return 0;
+	}
+
 	/*
 	 * Although we do not report progress during deltafication, we
 	 * at least report that we are in the deltafication stage
@@ -1369,6 +2306,10 @@
 	for (i = 0; i < pb->nr_objects; ++i) {
 		git_pobject *po = pb->object_list + i;
 
+		/* Simple Git Desktop: it goes out as the delta it is */
+		if (po->copy && po->delta)
+			continue;
+
 		/* Make sure the item is within our size limits */
 		if (po->size < 50 || po->size > pb->big_file_threshold)
 			continue;
@@ -1380,7 +2321,7 @@
 		git__tsort((void **)delta_list, n, type_size_sort);
 		if ((error = ll_find_deltas(pb, delta_list, n,
 				   pb->window_size + 1,
-				   GIT_PACK_DEPTH)) < 0) {
+				   pb->depth)) < 0) {
 			git__free(delta_list);
 			return error;
 		}
@@ -1395,11 +2336,65 @@
 
 #define PREPARE_PACK error = git_packbuilder__prepare(pb); if (error < 0) { return error; }
 
+/*
+ * Simple Git Desktop: the parts of a pack are often a few bytes long, and each
+ * call may become a packet, or costs the indexer its mapped windows. They are
+ * collected, but what waits doesn't get old while the next objects are made.
+ */
+#define JOIN_BUFLEN (64 * 1024)
+#define JOIN_MAX_AGE 100 /* ms */
+
+struct joined_writes {
+	int (*cb)(void *buf, size_t size, void *payload);
+	void *payload;
+	unsigned char *buf;
+	size_t len;
+	uint64_t since;
+};
+
+static int flush_joined(struct joined_writes *joined)
+{
+	size_t len = joined->len;
+
+	joined->len = 0;
+	return len ? joined->cb(joined->buf, len, joined->payload) : 0;
+}
+
+static int write_joined(void *buf, size_t size, void *payload)
+{
+	struct joined_writes *joined = payload;
+	uint64_t now = git_time_monotonic();
+	int error;
+
+	if (size > JOIN_BUFLEN - joined->len && (error = flush_joined(joined)) < 0)
+		return error;
+
+	if (size >= JOIN_BUFLEN)
+		return joined->cb(buf, size, joined->payload);
+
+	if (!joined->len)
+		joined->since = now;
+
+	memcpy(joined->buf + joined->len, buf, size);
+	joined->len += size;
+
+	return now - joined->since >= JOIN_MAX_AGE ? flush_joined(joined) : 0;
+}
+
 int git_packbuilder_foreach(git_packbuilder *pb, int (*cb)(void *buf, size_t size, void *payload), void *payload)
 {
+	struct joined_writes joined = { cb, payload };
 	int error;
 	PREPARE_PACK;
-	return write_pack(pb, cb, payload);
+
+	joined.buf = git__malloc(JOIN_BUFLEN);
+	GIT_ERROR_CHECK_ALLOC(joined.buf);
+
+	if ((error = write_pack(pb, write_joined, &joined)) == 0)
+		error = flush_joined(&joined);
+
+	git__free(joined.buf);
+	return error;
 }
 
 int git_packbuilder__write_buf(git_str *buf, git_packbuilder *pb)
@@ -1418,7 +2413,10 @@
 static int write_cb(void *buf, size_t len, void *payload)
 {
 	struct pack_write_context *ctx = payload;
-	return git_indexer_append(ctx->indexer, buf, len, ctx->stats);
+	int error = git_indexer_append(ctx->indexer, buf, len, ctx->stats);
+
+	/* Simple Git Desktop: a cancel while the last part was read, too */
+	return error < 0 ? error : git_server_wait__check(0, 0);
 }
 
 int git_packbuilder_write(
@@ -1872,5 +2870,9 @@
 
 	git__free(pb->pack_name);
 
+	release_packs(pb);
+	git_vector_dispose(&pb->packs);
+	git_vector_dispose(&pb->chain);
+
 	git__free(pb);
 }
--- a/libgit2/src/libgit2/pack-objects.h
+++ b/libgit2/src/libgit2/pack-objects.h
@@ -45,7 +45,17 @@
 	size_t delta_size;
 	size_t z_delta_size;
 
-	unsigned int written:1,
+	/*
+	 * Simple Git Desktop: where a pack has it (README.md, patch 31): the
+	 * whole entry, its compressed bytes (`pack_data`) and its CRC-32. With
+	 * `copy` it goes out as it stands there, `delta` being its base there.
+	 */
+	struct git_pack_file *pack;
+	off64_t pack_offset, pack_data, pack_end;
+	uint32_t pack_crc;
+
+	unsigned int copy:1,
+	             written:1,
 	             recursing:1,
 	             tagged:1,
 	             filled:1;
@@ -78,6 +88,9 @@
 	git_packbuilder_walk_objectmap walk_objects;
 	git_pool object_pool;
 
+	git_vector packs; /* Simple Git Desktop: those that entries are copied from */
+	git_vector chain; /* Simple Git Desktop: what is being written: an object, its base, its base's base... */
+
 #ifndef GIT_DEPRECATE_HARD
 	git_oid pack_oid; /* hash of written pack */
 #endif
@@ -98,6 +111,13 @@
 
 	unsigned int nr_threads; /* nr of threads to use */
 
+	/* Simple Git Desktop */
+	int config_threads; /* pack.threads, or -1 */
+	size_t depth; /* pack.depth */
+	int compression; /* pack.compression, or core.compression */
+	git_atomic32 stopped; /* for the threads: cancelled, or another one failed */
+	uint64_t last_look; /* when the thread that waits for them was woken to look for a cancel */
+
 	git_packbuilder_progress progress_cb;
 	void *payload;
 
--- a/libgit2/src/libgit2/pack.c
+++ b/libgit2/src/libgit2/pack.c
@@ -1672,3 +1672,160 @@
 	git_oid_cpy(&e->id, &found_oid);
 	return 0;
 }
+
+/*
+ * Simple Git Desktop: from here on the entries of a pack as they stand there
+ * (README.md, patch 31).
+ */
+int git_packfile_find_places(struct git_pack_file *p, git_packfile_place *places, size_t len)
+{
+	const unsigned char *crcs;
+	off64_t first = sizeof(struct git_pack_header), last;
+	uint32_t nth;
+	size_t i;
+	int error = 0;
+
+	if (git_mutex_lock(&p->lock) < 0)
+		return packfile_error("failed to get lock for git_packfile_find_places");
+
+	if (git_mutex_lock(&p->mwf.lock) < 0) {
+		git_mutex_unlock(&p->lock);
+		return packfile_error("failed to get lock for git_packfile_find_places");
+	}
+
+	if (p->mwf.fd == -1)
+		error = packfile_open_locked(p);
+
+	last = p->mwf.size - p->oid_size;
+	git_mutex_unlock(&p->mwf.lock);
+
+	if (error < 0)
+		goto done;
+
+	if (p->index_version != 2) {
+		error = GIT_ENOTFOUND;
+		goto done;
+	}
+
+	for (i = 0; i < len; i++) {
+		places[i].end = last;
+		places[i].found = 0;
+	}
+
+	crcs = (const unsigned char *)p->index_map.data + 8 + 4 * 256 + (size_t)p->num_objects * p->oid_size;
+
+	for (nth = 0; nth < p->num_objects; nth++) {
+		off64_t offset = nth_packed_object_offset_locked(p, nth);
+		size_t lo = 0, hi = len;
+
+		if (offset < first || offset >= last)
+			continue;
+
+		/* the first place that does not begin before this entry */
+		while (lo < hi) {
+			size_t mid = lo + (hi - lo) / 2;
+
+			if (places[mid].offset < offset)
+				lo = mid + 1;
+			else
+				hi = mid;
+		}
+
+		/* this entry is the end of the place before it */
+		if (lo > 0 && offset < places[lo - 1].end)
+			places[lo - 1].end = offset;
+
+		if (lo < len && places[lo].offset == offset) {
+			uint32_t crc;
+
+			memcpy(&crc, crcs + (size_t)nth * 4, sizeof(crc));
+			places[lo].found++;
+			places[lo].nth = nth;
+			places[lo].crc = ntohl(crc);
+		}
+	}
+
+	/* (where nothing was found, the end belongs to the place before, too) */
+	for (i = len; i > 1; i--) {
+		if (!places[i - 1].found && places[i - 1].end < places[i - 2].end)
+			places[i - 2].end = places[i - 1].end;
+	}
+
+done:
+	git_mutex_unlock(&p->lock);
+	return error;
+}
+
+int git_packfile_nth_id(git_oid *out, struct git_pack_file *p, uint32_t nth)
+{
+	int error = -1;
+
+	if (git_mutex_lock(&p->lock) < 0)
+		return packfile_error("failed to get lock for git_packfile_nth_id");
+
+	if (p->index_map.data && p->index_version == 2 && nth < p->num_objects)
+		error = git_oid_from_raw(out,
+			(const unsigned char *)p->index_map.data + 8 + 4 * 256 + (size_t)nth * p->oid_size,
+			p->oid_type);
+
+	git_mutex_unlock(&p->lock);
+	return error;
+}
+
+int git_packfile_read_entry_head(git_packfile_entry_head *out, struct git_pack_file *p, off64_t offset, off64_t end)
+{
+	git_mwindow *w_curs = NULL;
+	const unsigned char *name;
+	unsigned int left;
+	int error;
+
+	out->data = offset;
+
+	if ((error = git_packfile_unpack_header(&out->size, &out->type, p, &w_curs, &out->data)) < 0)
+		goto done;
+
+	switch (out->type) {
+	case GIT_OBJECT_COMMIT:
+	case GIT_OBJECT_TREE:
+	case GIT_OBJECT_BLOB:
+	case GIT_OBJECT_TAG:
+		break;
+	case GIT_PACKFILE_OFS_DELTA:
+		error = get_delta_base(&out->base_offset, p, &w_curs, &out->data, out->type, offset);
+		break;
+	case GIT_PACKFILE_REF_DELTA:
+		if ((name = pack_window_open(p, &w_curs, out->data, &left)) == NULL)
+			error = packfile_error("the entry is not complete");
+		else if ((error = git_oid_from_raw(&out->base_id, name, p->oid_type)) == 0)
+			out->data += p->oid_size;
+		break;
+	default:
+		error = packfile_error("unknown object type");
+	}
+
+	if (!error && out->data >= end)
+		error = packfile_error("the entry is not complete");
+
+done:
+	git_mwindow_close(&w_curs);
+	return error;
+}
+
+const unsigned char *git_packfile_bytes(
+	size_t *len,
+	struct git_pack_file *p,
+	git_mwindow **w_curs,
+	off64_t offset,
+	off64_t end)
+{
+	const unsigned char *bytes;
+	unsigned int left;
+
+	if ((bytes = pack_window_open(p, w_curs, offset, &left)) == NULL) {
+		packfile_error("the pack cannot be read");
+		return NULL;
+	}
+
+	*len = (off64_t)left < end - offset ? left : (size_t)(end - offset);
+	return bytes;
+}
--- a/libgit2/src/libgit2/pack.h
+++ b/libgit2/src/libgit2/pack.h
@@ -204,6 +204,44 @@
 		struct git_pack_file *p,
 		const git_oid *short_id,
 		size_t len);
+
+/*
+ * Simple Git Desktop: an entry of a pack as it stands there, for a pack that
+ * takes it over without unpacking it (README.md, patch 31).
+ */
+typedef struct {
+	off64_t offset; /* asked for */
+	off64_t end; /* where the next entry begins, or the checksum of the pack */
+	uint32_t nth; /* its number in the index, */
+	uint32_t crc; /* and the CRC-32 there of all its bytes */
+	uint32_t found; /* 1: an entry begins at `offset` */
+	void *payload;
+} git_packfile_place;
+
+typedef struct {
+	git_object_t type; /* one of GIT_PACKFILE_*_DELTA, too */
+	size_t size; /* unpacked: of the object, or of the delta */
+	off64_t data; /* where the compressed bytes begin */
+	off64_t base_offset; /* OFS_DELTA */
+	git_oid base_id; /* REF_DELTA */
+} git_packfile_entry_head;
+
+/*
+ * Fills in the places, which are sorted by their offset and have one each.
+ * GIT_ENOTFOUND when the index has no CRC (version 1).
+ */
+int git_packfile_find_places(struct git_pack_file *p, git_packfile_place *places, size_t len);
+int git_packfile_nth_id(git_oid *out, struct git_pack_file *p, uint32_t nth);
+int git_packfile_read_entry_head(git_packfile_entry_head *out, struct git_pack_file *p, off64_t offset, off64_t end);
+
+/* The bytes at `offset`, as many of those before `end` as a window has. */
+const unsigned char *git_packfile_bytes(
+		size_t *len,
+		struct git_pack_file *p,
+		git_mwindow **w_curs,
+		off64_t offset,
+		off64_t end);
+
 int git_pack_foreach_entry(
 		struct git_pack_file *p,
 		git_odb_foreach_cb cb,
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -19,6 +19,7 @@
 #include "hashmap_oid.h"
 #include "oidarray.h"
 #include "pool.h"
+#include "streams/socket.h"
 
 #include "git2/types.h"
 #include "git2/net.h"
@@ -384,9 +385,11 @@
 static int transfer_to_push_transfer(const git_indexer_progress *stats, void *payload)
 {
 	const git_remote_callbacks *cbs = payload;
+	int error;
 
-	if (!cbs || !cbs->push_transfer_progress)
-		return 0;
+	/* Simple Git Desktop: a cancel is also noticed after the last object, while deltas are resolved (README.md, patch 31) */
+	if ((error = git_server_wait__check(0, 0)) < 0 || !cbs || !cbs->push_transfer_progress)
+		return error;
 
 	return cbs->push_transfer_progress(stats->received_objects, stats->total_objects, stats->received_bytes,
 					   cbs->payload);
--- a/libgit2/src/libgit2/transports/smart_protocol.c
+++ b/libgit2/src/libgit2/transports/smart_protocol.c
@@ -18,6 +18,7 @@
 #include "remote.h"
 #include "util.h"
 #include "revwalk.h"
+#include "streams/socket.h"
 
 #define NETWORK_XFER_THRESHOLD (100*1024)
 /* The minimal interval between progress updates (in seconds). */
@@ -1260,6 +1261,15 @@
 		(error = packbuilder_payload.stream->write(packbuilder_payload.stream, git_str_cstr(&pktline), git_str_len(&pktline))) < 0)
 		goto done;
 
+	/*
+	 * Simple Git Desktop: told before the first byte of the pack goes out, for a small
+	 * pack is one write. A cancel at this report leaves the remote as it was (README.md, patch 31).
+	 */
+	if (need_pack && packbuilder_payload.cb &&
+	    ((error = packbuilder_payload.cb(0, push->pb->nr_objects, 0, packbuilder_payload.cb_payload)) < 0 ||
+	     (error = git_server_wait__check(0, 0)) < 0))
+		goto done;
+
 	if (need_pack &&
 		(error = git_packbuilder_foreach(push->pb, &stream_thunk, &packbuilder_payload)) < 0)
 		goto done;
```

### 55. transports/winhttp.c (a push that is refused by its own request, on Windows)

Patch 54 for WinHTTP. A push was sent in chunks while its pack was made. When a server, or a proxy, asked for a sign-in only there,
the client asked for it and sent the request again without the pack, so the push could not arrive.

- What is pushed is collected (`winhttp_push_write`) up to the limit of patch 54 and goes as one request with its length. After a
  401 or 407 the same bytes go again with the sign-in, from a new session, so not on a connection the server may be closing.
- A larger push is preceded by a request of 4 bytes (`push_ask`), which settles the sign-in. That one may go again, also when a
  connection fails; the push itself goes once.
- With NTLM, Negotiate or Digest WinHTTP can ask for the whole request again on the same handle
  (`ERROR_WINHTTP_RESEND_REQUEST`), because the server has only gone on with the sign-in. The same bytes go then. A large push that
  is asked so after its small request is told as refused.
- The application is told what the server may have got, as in patch 54: from the first byte of the pack request's body (its head
  alone changes nothing) until it is out, and nothing again after a 401 or 407.
- When a part can't be sent, the answer is read if there is one, and nothing more goes out. WinHTTP does not let a program look for
  an answer while it sends, so one that comes early is seen only then or at the end.
- A redirect of a push is never followed, a large push's included, and is refused with the messages of `http.c`.

Compiled, and not run on Windows yet.

Tests, on Windows: `cargo test -p sgd_core --test native_push_connection` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`). How a push
ends is required there as on the other systems, and that the server never takes it twice; the order of the requests is printed.

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -128,6 +128,10 @@ typedef enum {
  */
 static const int asynchronous = 1;
 
+/* Simple Git Desktop: of a push that may be sent again (as in http.c, patch 54) */
+#define PUSH_KEEP     (1024 * 1024)      /* usually */
+#define PUSH_KEEP_MAX (16 * 1024 * 1024) /* ... and at most */
+
 typedef struct {
 	volatile LONG owners;
 	/* the request's handle until somebody closes it */
@@ -164,9 +168,15 @@ typedef struct {
 	HANDLE post_body;
 	DWORD post_body_len;
 	winhttp_exchange *exchange;
+	git_str push; /* Simple Git Desktop: what is pushed, while it can be sent again */
+	size_t keep; /* Simple Git Desktop: how much of it `push` may hold */
 	unsigned sent_request : 1,
 		received_response : 1,
-		chunked : 1;
+		chunked : 1,
+		is_push : 1,
+		is_ask : 1, /* the small request before a large push */
+		answered : 1, /* the answer to a push is there: nothing more is sent */
+		resend : 1; /* WinHTTP wants the request again, for its sign-in */
 } winhttp_stream;
 
 typedef struct {
@@ -516,6 +526,8 @@ static void winhttp_stream_close(winhttp_stream *s)
 	}
 
 	s->sent_request = 0;
+	s->answered = 0;
+	s->resend = 0;
 }
 
 /*
@@ -1082,12 +1094,68 @@ static int winhttp_write_failure(winhttp_stream *s, int error, const char *what,
 	return winhttp_failure(error, what, code);
 }
 
+/*
+ * Simple Git Desktop: waits for the answer to a push. With NTLM, Negotiate and
+ * Digest WinHTTP can want the whole request again on the same handle, because
+ * the server has only gone on with the sign-in.
+ */
+static int push_receive(winhttp_stream *s)
+{
+	int error = winhttp_receive_response(s);
+
+	if (error == -1 && GetLastError() == ERROR_WINHTTP_RESEND_REQUEST) {
+		s->resend = 1;
+		error = 0;
+	}
+
+	if (!error)
+		s->answered = 1;
+
+	return error;
+}
+
+/* One part of a push. When it can't be sent the server may have answered already, and that says why. */
+static int push_buffer(winhttp_stream *s, size_t len, const char *what)
+{
+	winhttp_exchange *x = s->exchange;
+	DWORD code;
+	int error;
+
+	if (s->answered)
+		return 0;
+
+	if ((error = winhttp_begin(s)) == 0) {
+		if (!s->is_ask)
+			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENDING);
+
+		error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false);
+	}
+
+	if (!error) {
+		GIT_ASSERT(x->bytes == (DWORD)len);
+		return 0;
+	}
+
+	code = GetLastError();
+
+	if (error == GIT_EUSER || code == ERROR_WINHTTP_TIMEOUT)
+		return winhttp_failure(error, what, code);
+
+	if ((error = push_receive(s)) == 0 || error == GIT_EUSER)
+		return error;
+
+	return winhttp_failure(-1, what, code);
+}
+
 /* Sends what is in the exchange's buffer. */
 static int send_buffer(winhttp_stream *s, size_t len, const char *what)
 {
 	winhttp_exchange *x = s->exchange;
 	int error;
 
+	if (s->is_push)
+		return push_buffer(s, len, what);
+
 	if ((error = winhttp_begin(s)) < 0 ||
 	    (error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false)) < 0)
 		return winhttp_write_failure(s, error, what, GetLastError());
@@ -1628,6 +1696,37 @@ static int acquire_credentials(
 	return error;
 }
 
+/*
+ * Simple Git Desktop: the answer to a push leads elsewhere. It is never
+ * followed; one to another server is refused by its address, as in http.c.
+ */
+static int push_redirected(winhttp_subtransport *t, const char *location)
+{
+	git_net_url moved = GIT_NET_URL_INIT;
+	int error = git_net_url_dup(&moved, &t->server.url);
+
+	if (!error)
+		error = git_net_url_apply_redirect(&moved, location, true, NULL);
+
+	git_net_url_dispose(&moved);
+
+	if (!error)
+		git_error_set(GIT_ERROR_HTTP, "unexpected redirect");
+
+	return -1;
+}
+
+/*
+ * Simple Git Desktop: a new session has no connection of the old one. A server
+ * that refuses a push may close its connection without a word, and the push must
+ * not be sent into that.
+ */
+static int push_reconnect(winhttp_subtransport *t)
+{
+	winhttp_close_connection(t);
+	return winhttp_connect(t);
+}
+
 static int winhttp_stream_read(
 	git_smart_subtransport_stream *stream,
 	char *buffer,
@@ -1655,9 +1754,12 @@ replay:
 		char expected_content_type_8[MAX_CONTENT_TYPE_LEN];
 		wchar_t expected_content_type[MAX_CONTENT_TYPE_LEN], content_type[MAX_CONTENT_TYPE_LEN];
 
+		if (s->is_push)
+			git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
 		if (!s->sent_request) {
 
-			if ((error = send_request(s, s->post_body_len, false)) < 0)
+			if ((error = send_request(s, s->is_push ? s->push.size : s->post_body_len, false)) < 0)
 				return error;
 
 			s->sent_request = 1;
@@ -1677,6 +1779,10 @@ replay:
 			if ((error = send_data(s, "0\r\n\r\n", 5)) < 0)
 				return error;
 		}
+		else if (s->is_push) {
+			if ((error = send_data(s, s->push.ptr, s->push.size)) < 0)
+				return error;
+		}
 		else if (s->post_body) {
 			char *buffer;
 			DWORD len = s->post_body_len, bytes_read;
@@ -1716,9 +1822,34 @@ replay:
 			s->post_body = NULL;
 		}
 
-		if ((error = winhttp_receive_response(s)) < 0)
+		/* Simple Git Desktop: now the server has all of a push, and checks it */
+		if (s->is_push && !s->is_ask && !s->answered) {
+			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENT);
+			git_server_wait__tell(GIT_SERVER_WAIT_WORKS);
+		}
+
+		if (!s->answered &&
+		    (error = s->is_push ? push_receive(s) : winhttp_receive_response(s)) < 0)
 			return winhttp_failure(error, "failed to receive response", GetLastError());
 
+		if (s->resend) {
+			s->resend = 0;
+			s->answered = 0;
+
+			/* Simple Git Desktop: whoever asks for a sign-in has taken nothing. */
+			if (!s->is_ask)
+				git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+
+			/* (a large push is out, and is not kept) */
+			if (s->chunked) {
+				git_error_set(GIT_ERROR_HTTP, "unexpected authentication failure");
+				return GIT_EAUTH;
+			}
+
+			s->sent_request = 0;
+			goto replay;
+		}
+
 		/* Verify that we got a 200 back */
 		status_code_length = sizeof(status_code);
 
@@ -1736,11 +1867,11 @@ replay:
 		 * as part of their DoS mitigation strategy. Check first to see if we
 		 * have a redirect status code, and that we haven't already streamed
 		 * a post body. (We can't replay a streamed POST.) */
-		if (!s->chunked &&
+		if ((!s->chunked || s->is_push) &&
 			(HTTP_STATUS_MOVED == status_code ||
 			 HTTP_STATUS_REDIRECT == status_code ||
 			 (HTTP_STATUS_REDIRECT_METHOD == status_code &&
-			  get_verb == s->verb) ||
+			  (get_verb == s->verb || s->is_push)) ||
 			 HTTP_STATUS_REDIRECT_KEEP_VERB == status_code ||
 			 HTTP_STATUS_PERMANENT_REDIRECT == status_code)) {
 
@@ -1785,6 +1916,12 @@ replay:
 
 			git__free(location);
 
+			if (s->is_push) {
+				error = push_redirected(t, location8);
+				git__free(location8);
+				return error;
+			}
+
 			/* Replay the request */
 			winhttp_stream_close(s);
 
@@ -1840,6 +1977,17 @@ replay:
 			goto replay;
 		}
 
+		/* Simple Git Desktop: whoever asks for a sign-in has taken nothing. A large push is out, and is not kept. */
+		if (s->is_push && (status_code == HTTP_STATUS_DENIED || status_code == HTTP_STATUS_PROXY_AUTH_REQ)) {
+			if (!s->is_ask)
+				git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+
+			if (s->chunked) {
+				git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
+				return -1;
+			}
+		}
+
 		/* Handle authentication failures */
 		if (status_code == HTTP_STATUS_DENIED) {
 			git_str address = GIT_STR_INIT;
@@ -1860,6 +2008,10 @@ replay:
 			} else if (!error) {
 				GIT_ASSERT(t->server.cred);
 				winhttp_stream_close(s);
+
+				if (s->is_push && push_reconnect(t) < 0)
+					return -1;
+
 				goto replay;
 			}
 		} else if (status_code == HTTP_STATUS_PROXY_AUTH_REQ) {
@@ -1875,6 +2027,10 @@ replay:
 			} else if (!error) {
 				GIT_ASSERT(t->proxy.cred);
 				winhttp_stream_close(s);
+
+				if (s->is_push && push_reconnect(t) < 0)
+					return -1;
+
 				goto replay;
 			}
 		}
@@ -1884,6 +2040,10 @@ replay:
 			return -1;
 		}
 
+		/* Simple Git Desktop: the small request settles the sign-in only */
+		if (s->is_ask)
+			goto received;
+
 		/* Verify that we got the correct content-type back */
 		if (post_verb == s->verb)
 			p_snprintf(expected_content_type_8, MAX_CONTENT_TYPE_LEN, "application/x-git-%s-result", s->service);
@@ -1911,6 +2071,7 @@ replay:
 			return -1;
 		}
 
+received:
 		s->received_response = 1;
 	}
 
@@ -2130,6 +2291,7 @@ static void winhttp_stream_free(git_smart_subtransport_stream *stream)
 	winhttp_stream *s = (winhttp_stream *)stream;
 
 	winhttp_stream_close(s);
+	git_str_dispose(&s->push);
 	git__free(s);
 }
 
@@ -2148,11 +2310,93 @@ static int winhttp_stream_alloc(winhttp_subtransport *t, winhttp_stream **stream
 	s->parent.write = winhttp_stream_write_single;
 	s->parent.free = winhttp_stream_free;
 
+	git_str_init(&s->push, 0);
+
 	*stream = s;
 
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: what is pushed (README.md, patch 55), as in http.c: up to
+ * `keep` bytes are collected and go as one request, which goes again when the
+ * answer asks for a sign-in. Before a larger push a request of 4 bytes settles
+ * the sign-in, and the push goes out once. The 4 bytes change nothing, so they
+ * may go again when a connection turns out to be closed.
+ */
+static int push_ask(winhttp_stream *s)
+{
+	winhttp_subtransport *t = OWNING_SUBTRANSPORT(s);
+	int error, tries = 0;
+
+	git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
+
+	do {
+		winhttp_stream *ask;
+		char buffer[256];
+		size_t len = 1;
+		bool settled;
+
+		if ((error = winhttp_stream_alloc(t, &ask)) < 0)
+			return error;
+
+		ask->service = s->service;
+		ask->service_url = s->service_url;
+		ask->verb = s->verb;
+		ask->is_push = 1;
+		ask->is_ask = 1;
+
+		if ((error = git_str_puts(&ask->push, "0000")) == 0) {
+			/* (read to its end, so that its connection can be used again) */
+			while (len && (error = winhttp_stream_read(&ask->parent, buffer, sizeof(buffer), &len)) == 0)
+				;
+		}
+
+		settled = ask->received_response;
+		winhttp_stream_free(&ask->parent);
+
+		if (!error || error == GIT_EUSER)
+			return error;
+
+		/* The connection failed and nothing was answered: once more. */
+		if (!settled && (error != -1 || tries || git_error_last()->klass != GIT_ERROR_OS))
+			return error;
+
+		git_error_clear();
+
+		if ((error = push_reconnect(t)) < 0 || settled)
+			return error;
+	} while (tries++ == 0);
+
+	return error;
+}
+
+static int winhttp_push_write(
+	git_smart_subtransport_stream *stream,
+	const char *buffer,
+	size_t len)
+{
+	winhttp_stream *s = (winhttp_stream *)stream;
+	int error;
+
+	if (!s->chunked) {
+		if (len <= s->keep && s->push.size <= s->keep - len)
+			return git_str_put(&s->push, buffer, len);
+
+		if ((error = push_ask(s)) < 0)
+			return error;
+
+		s->chunked = 1;
+
+		if ((error = winhttp_stream_write_chunked(stream, s->push.ptr, s->push.size)) < 0)
+			return error;
+
+		git_str_dispose(&s->push);
+	}
+
+	return winhttp_stream_write_chunked(stream, buffer, len);
+}
+
 static int winhttp_uploadpack_ls(
 	winhttp_subtransport *t,
 	winhttp_stream *s)
@@ -2200,12 +2444,15 @@ static int winhttp_receivepack(
 
 	/* WinHTTP only supports Transfer-Encoding: chunked
 	 * on Windows Vista (NT 6.0) and higher. */
-	s->chunked = git_has_win32_version(6, 0, 0);
-
-	if (s->chunked)
-		s->parent.write = winhttp_stream_write_chunked;
-	else
+	if (git_has_win32_version(6, 0, 0)) {
+		/* Simple Git Desktop: `chunked` is set when a push turns out to be a large one */
+		s->is_push = 1;
+		s->keep = min(max(git_server_wait__ask(GIT_SERVER_WAIT_PUSH_KEEP, PUSH_KEEP), 0), PUSH_KEEP_MAX);
+		s->parent.write = winhttp_push_write;
+		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+	} else {
 		s->parent.write = winhttp_stream_write_buffered;
+	}
 
 	s->service = receive_pack_service;
 	s->service_url = receive_pack_service_url;
```

### 64. transports/winhttp.c (a fetch whose second request is redirected, on Windows)

Patch 55 told a push that is redirected within the same server as `http.c` does ("unexpected redirect"). The second request of a
fetch or a clone (a POST, too) was still refused as if every address were another server's. Every request with a body goes that
way now: not followed, "unexpected redirect" within the same server, and refused by its address when that is another one (another
port or scheme, too). A 303 is told in the same way, as on the other systems.

Compiled, and not run on Windows yet.

Tests, on Windows: `cargo test -p sgd_core --test native_http_settings` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`).

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -1697,10 +1697,10 @@ static int acquire_credentials(
 }
 
 /*
- * Simple Git Desktop: the answer to a push leads elsewhere. It is never
- * followed; one to another server is refused by its address, as in http.c.
+ * Simple Git Desktop: the answer to a request with a body leads elsewhere. It is
+ * not followed; one to another server is refused by its address, as in http.c.
  */
-static int push_redirected(winhttp_subtransport *t, const char *location)
+static int post_redirected(winhttp_subtransport *t, const char *location)
 {
 	git_net_url moved = GIT_NET_URL_INIT;
 	int error = git_net_url_dup(&moved, &t->server.url);
@@ -1738,6 +1738,10 @@ static int winhttp_stream_read(
 	char replay_count = 0;
 	int error;
 
+	/* Simple Git Desktop: only the first request (a GET) may be sent on, and a push never */
+	bool stays = s->is_push || (s->verb == post_verb &&
+		t->owner->connect_opts.follow_redirects != GIT_REMOTE_REDIRECT_ALL);
+
 replay:
 	/* Enforce a reasonable cap on the number of replays */
 	if (replay_count++ >= GIT_HTTP_REPLAY_MAX) {
@@ -1871,7 +1875,7 @@ replay:
 			(HTTP_STATUS_MOVED == status_code ||
 			 HTTP_STATUS_REDIRECT == status_code ||
 			 (HTTP_STATUS_REDIRECT_METHOD == status_code &&
-			  (get_verb == s->verb || s->is_push)) ||
+			  (get_verb == s->verb || stays)) ||
 			 HTTP_STATUS_REDIRECT_KEEP_VERB == status_code ||
 			 HTTP_STATUS_PERMANENT_REDIRECT == status_code)) {
 
@@ -1916,8 +1920,8 @@ replay:
 
 			git__free(location);
 
-			if (s->is_push) {
-				error = push_redirected(t, location8);
+			if (stays) {
+				error = post_redirected(t, location8);
 				git__free(location8);
 				return error;
 			}
```

### 65. pack.c and pack.h (which bases of deltas are kept)

To read an object that a pack has as a delta, its base is needed, and libgit2 keeps bases that it has unpacked. When the 16 MB
that each pack has for them were full, it dropped all that were used less than the newest one: nearly all, among them the ones
that the next object of the same chain needed. Listing the objects of a repository with 350,231 objects unpacked 838,714 bases a
second time.

- **What goes first.** The base that was not used for the longest time, one after the other, until the new one fits. A base that
  somebody reads at that moment stays. When not even that makes room, the new one is not kept.
- **How much there is.** Each pack has 16 MB, as before, and its own lock. Beyond that it borrows from 80 MB that all packs of the
  program have together; what is borrowed is counted in one atomic number, and there is no lock over all packs. A pack that can't
  borrow drops bases of its own. What it has borrowed goes back when a base is dropped and when the pack is closed.
- **What a base costs** is its bytes and what is stored about it; before, only the bytes were counted.
- `core.deltaBaseCacheLimit` is not read: Git's limit is for one program that does one thing, and this one is there for all
  repositories that are open.

Seconds, medians of 3 to 15 runs in turns, before and after:

| | before | after |
|---|---|---|
| list the objects of a repository with 350,231 objects in one pack | 13.70 | 10.97 |
| 220,976 objects, 20,000 commits, chains of up to 222 | 10.09 | 4.38 |
| the first history in 50 packs | 15.35 | 14.96 |
| read every object of the first one by its name, in the order of the names | 17.25 | 10.85 |
| read all from the 50 packs in this order, 1 thread | 5.52 | 5.62 |
| the same, 8 threads | 1.98 | 1.99 |

Where nothing has to be dropped, keeping the order costs 1 to 2 %. The program had 898 MB after the first listing before and 979
MB now, with 50 packs 1,191 and 1,194 MB.

`git_pack_cache__set_limits` and `git_pack_cache__borrowed` are for the test: `a_small_cache_changes_no_object` in `cargo test -p
sgd_core --test native_pack_reuse`. Six threads read one pack in different orders, while there is room for all bases, for a few,
for one and for none; every object is what Git reads.

```diff
--- a/libgit2/src/libgit2/pack.c
+++ b/libgit2/src/libgit2/pack.c
@@ -72,6 +72,32 @@
 	return e;
 }
 
+/*
+ * Simple Git Desktop: each pack may have so much, and borrow more from what is
+ * there for all together. No lock is over all packs: one that can't borrow
+ * drops entries of its own.
+ */
+static git_atomic_ssize cache_each = { GIT_PACK_CACHE_MEMORY_LIMIT };
+static git_atomic_ssize cache_shared = { GIT_PACK_CACHE_SHARED_LIMIT };
+static git_atomic_ssize cache_borrowed;
+
+size_t git_pack_cache__borrowed(void)
+{
+	return (size_t)git_atomic_ssize_get(&cache_borrowed);
+}
+
+void git_pack_cache__set_limits(size_t each, size_t shared)
+{
+	git_atomic_ssize_set(&cache_each, (ssize_t)each);
+	git_atomic_ssize_set(&cache_shared, (ssize_t)shared);
+}
+
+/* (with what the entry and its place in the map need) */
+static size_t cache_cost(const git_rawobj *raw)
+{
+	return raw->len + sizeof(git_pack_cache_entry) + 32;
+}
+
 static void free_cache_object(void *o)
 {
 	git_pack_cache_entry *e = (git_pack_cache_entry *)o;
@@ -90,13 +116,15 @@
 	while (git_pack_offsetmap_iterate(&iter, NULL, &entry, &cache->entries) == 0)
 		free_cache_object(entry);
 
+	git_atomic_ssize_add(&cache_borrowed, -(ssize_t)cache->memory_borrowed);
+	cache->memory_used = cache->memory_borrowed = 0;
+	cache->oldest = cache->newest = NULL;
+
 	git_pack_offsetmap_dispose(&cache->entries);
 }
 
 static int cache_init(git_pack_cache *cache)
 {
-	cache->memory_limit = GIT_PACK_CACHE_MEMORY_LIMIT;
-
 	if (git_mutex_init(&cache->lock)) {
 		git_error_set(GIT_ERROR_OS, "failed to initialize pack cache mutex");
 		return -1;
@@ -105,6 +133,21 @@
 	return 0;
 }
 
+/* Simple Git Desktop: with the lock of the cache held, as the next ones */
+static void cache_unlink(git_pack_cache *cache, git_pack_cache_entry *entry)
+{
+	*(entry->older ? &entry->older->newer : &cache->oldest) = entry->newer;
+	*(entry->newer ? &entry->newer->older : &cache->newest) = entry->older;
+	entry->older = entry->newer = NULL;
+}
+
+static void cache_link(git_pack_cache *cache, git_pack_cache_entry *entry)
+{
+	entry->older = cache->newest;
+	*(cache->newest ? &cache->newest->newer : &cache->oldest) = entry;
+	cache->newest = entry;
+}
+
 static git_pack_cache_entry *cache_get(git_pack_cache *cache, off64_t offset)
 {
 	git_pack_cache_entry *entry = NULL;
@@ -114,7 +157,8 @@
 
 	if (git_pack_offsetmap_get(&entry, &cache->entries, offset) == 0) {
 		git_atomic32_inc(&entry->refcount);
-		entry->last_usage = cache->use_ctr++;
+		cache_unlink(cache, entry);
+		cache_link(cache, entry);
 	}
 
 	git_mutex_unlock(&cache->lock);
@@ -122,20 +166,50 @@
 	return entry;
 }
 
-/* Run with the cache lock held */
-static void free_lowest_entry(git_pack_cache *cache)
+/* What a pack has beyond its own share is borrowed. False when there is not so much. */
+static bool cache_borrow(git_pack_cache *cache, size_t memory)
 {
-	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
-	git_pack_cache_entry *entry;
-	off64_t offset;
+	size_t each = (size_t)git_atomic_ssize_get(&cache_each);
+	size_t borrow = memory > each ? memory - each : 0;
+	ssize_t more = (ssize_t)borrow - (ssize_t)cache->memory_borrowed;
 
-	while (git_pack_offsetmap_iterate(&iter, &offset, &entry, &cache->entries) == 0) {
-		if (entry && git_atomic32_get(&entry->refcount) == 0) {
-			cache->memory_used -= entry->raw.len;
-			git_pack_offsetmap_remove(&cache->entries, offset);
-			free_cache_object(entry);
-		}
+	if (!more)
+		return true;
+
+	if (git_atomic_ssize_add(&cache_borrowed, more) > git_atomic_ssize_get(&cache_shared) && more > 0) {
+		git_atomic_ssize_add(&cache_borrowed, -more);
+		return false;
+	}
+
+	cache->memory_borrowed = borrow;
+	return true;
+}
+
+/*
+ * Room for `cost` more: when it can't be borrowed, the entries go that weren't
+ * used for the longest time, but none that is in use now. False when that is
+ * not enough.
+ */
+static bool cache_make_room(git_pack_cache *cache, size_t cost)
+{
+	git_pack_cache_entry *entry = cache->oldest, *newer;
+
+	while (!cache_borrow(cache, cache->memory_used + cost)) {
+		while (entry && git_atomic32_get(&entry->refcount) != 0)
+			entry = entry->newer;
+
+		if (!entry)
+			return false;
+
+		newer = entry->newer;
+		cache->memory_used -= cache_cost(&entry->raw);
+		git_pack_offsetmap_remove(&cache->entries, entry->offset);
+		cache_unlink(cache, entry);
+		free_cache_object(entry);
+		entry = newer;
 	}
+
+	return true;
 }
 
 static int cache_add(
@@ -160,16 +234,19 @@
 		/* Add it to the cache if nobody else has */
 		exists = git_pack_offsetmap_contains(&cache->entries, offset);
 		if (!exists) {
-			while (cache->memory_used + base->len > cache->memory_limit)
-				free_lowest_entry(cache);
-
-			git_pack_offsetmap_put(&cache->entries, offset, entry);
-			cache->memory_used += entry->raw.len;
-
-			*cached_out = entry;
+			if (!cache_make_room(cache, cache_cost(base))) {
+				exists = 1;
+			} else if (git_pack_offsetmap_put(&cache->entries, offset, entry) < 0) {
+				exists = 1;
+			} else {
+				cache->memory_used += cache_cost(base);
+				entry->offset = offset;
+				cache_link(cache, entry);
+				*cached_out = entry;
+			}
 		}
 		git_mutex_unlock(&cache->lock);
-		/* Somebody beat us to adding it into the cache */
+		/* Somebody beat us to adding it into the cache, or there is no room */
 		if (exists) {
 			git__free(entry);
 			return -1;
--- a/libgit2/src/libgit2/pack.h
+++ b/libgit2/src/libgit2/pack.h
@@ -69,9 +69,11 @@
 };
 
 typedef struct git_pack_cache_entry {
-	size_t last_usage; /* enough? */
 	git_atomic32 refcount;
 	git_rawobj raw;
+	/* Simple Git Desktop: in the order they were used */
+	off64_t offset;
+	struct git_pack_cache_entry *older, *newer;
 } git_pack_cache_entry;
 
 struct pack_chain_elem {
@@ -83,7 +85,9 @@
 
 typedef git_array_t(struct pack_chain_elem) git_dependency_chain;
 
-#define GIT_PACK_CACHE_MEMORY_LIMIT 16 * 1024 * 1024
+/* Simple Git Desktop: what each pack may have, and what all together may borrow beyond (README.md, patch 65) */
+#define GIT_PACK_CACHE_MEMORY_LIMIT (16 * 1024 * 1024)
+#define GIT_PACK_CACHE_SHARED_LIMIT (80 * 1024 * 1024)
 #define GIT_PACK_CACHE_SIZE_LIMIT 1024 * 1024 /* don't bother caching anything over 1MB */
 
 struct git_pack_entry {
@@ -100,12 +104,16 @@
 
 typedef struct {
 	size_t memory_used;
-	size_t memory_limit;
-	size_t use_ctr;
+	size_t memory_borrowed;
 	git_mutex lock;
 	git_pack_offsetmap entries;
+	git_pack_cache_entry *oldest, *newest;
 } git_pack_cache;
 
+/* Simple Git Desktop: what all packs have borrowed now; and other limits, for a test */
+size_t git_pack_cache__borrowed(void);
+void git_pack_cache__set_limits(size_t each, size_t shared);
+
 struct git_pack_file {
 	git_mwindow_file mwf;
 	git_map index_map;
```

### 66. pack-objects.c, odb.c and odb.h (each tree is read once to list what goes into a pack)

To list the objects for a push, or for a fetch or clone from a folder, libgit2 looked every folder of every commit up and parsed
it, and only then saw that it had been there before. Most folders of a commit are those of its parent. It also kept every parsed
tree in the cache of the repository's objects: 790 of 1,011 MB for a repository with 350,231 objects.

- **Seen first.** `pack_objects_insert_tree` takes the name of a tree and reads it only when it has not been read as a tree in
  this listing. A blob that is in the list already is not looked up in the second map any more.
- **Read once.** `git_odb__read_once` is `git_odb_read` without the cache, with the same check of the content against the name.
  The tree is parsed, gone through and dropped (`read_tree`, `release_tree`).
- **What is refused stays refused,** with the same words: a tree that is missing, damaged or something else than a tree. An entry
  can say "blob" of a tree. That one is put into the list as before, and when another entry names it as a tree, it is read. Only
  what was read as a tree is passed over.

Listing the objects, medians of 5 to 7 runs in turns, seconds and memory of the program after it:

| repository | before | after |
|---|---|---|
| 350,231 objects in one pack | 10.97 s, 979 MB | 7.13 s, 206 MB |
| the same history, packed anew | 11.01 s, 976 MB | 6.91 s, 203 MB |
| the same in 50 packs | 14.96 s, 1,194 MB | 10.49 s, 424 MB |
| 20,000 commits, long chains | 4.38 s, 394 MB | 3.57 s, 155 MB |
| 20,000 commits, short chains | 2.89 s, 363 MB | 2.16 s, 124 MB |

The pack is the same, byte for byte. That was compared for 142 cases with the program before this patch: SHA-1 and SHA-256; loose,
packed and both; parts of a history; merges; shallow; replaced objects and grafts; one tree and one blob under two names;
submodules; and objects that are missing, damaged or of another kind, where the errors were compared.

The test keeps these cases: 71 of them, each with both kinds of ids. What goes is compared with the list that Git makes; where Git
refuses such a tree, with what is known to be in it. An earlier version of this patch got eight wrong: with each kind of ids it
refused a tree that is named as a file, and one that is named as a file and then as a tree, and gave another kind of error for a
tree with two entries of one name, alone and when the rest is there.

Test: `trees_that_come_again_hide_nothing` in `cargo test -p sgd_core --test native_pack_reuse`.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -47,7 +47,9 @@
 struct walk_object {
 	git_oid id;
 	unsigned int uninteresting:1,
-		seen:1;
+		seen:1,
+		is_tree:1, /* it was read as one */
+		is_added:1; /* as a blob */
 };
 
 #ifdef GIT_THREADS
@@ -2645,10 +2647,47 @@
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: each tree is read once and dropped after it, so nothing is
+ * kept in the caches (README.md, patch 66). `tree` is for release_tree only.
+ */
+static int read_tree(git_tree *tree, git_packbuilder *pb, const git_oid *id)
+{
+	git_odb_object *object;
+	int error;
+
+	memset(tree, 0, sizeof(*tree));
+
+	if ((error = git_odb__read_once(&object, pb->odb, id)) < 0)
+		return error;
+
+	if (git_odb_object_type(object) != GIT_OBJECT_TREE) {
+		git_error_set(GIT_ERROR_INVALID, "the requested type does not match the type in the ODB");
+		error = GIT_ENOTFOUND;
+	} else if (git_tree__parse_raw(tree, git_odb_object_data(object), git_odb_object_size(object), pb->oid_type) < 0) {
+		error = -1;
+	}
+
+	if (error < 0) {
+		git_array_clear(tree->entries);
+		git_odb_object_free(object);
+		return error;
+	}
+
+	tree->odb_obj = object;
+	return 0;
+}
+
+static void release_tree(git_tree *tree)
+{
+	git_array_clear(tree->entries);
+	git_odb_object_free(tree->odb_obj);
+}
+
 static int mark_tree_uninteresting(git_packbuilder *pb, const git_oid *id)
 {
 	struct walk_object *obj;
-	git_tree *tree;
+	git_tree tree;
 	int error;
 	size_t i;
 
@@ -2659,21 +2698,20 @@
 		return 0;
 
 	obj->uninteresting = 1;
+	obj->is_tree = 1;
 
-	if ((error = git_tree_lookup(&tree, pb->repo, id)) < 0)
+	if ((error = read_tree(&tree, pb, id)) < 0)
 		return error;
 
-	for (i = 0; i < git_tree_entrycount(tree); i++) {
-		const git_tree_entry *entry = git_tree_entry_byindex(tree, i);
-		const git_oid *entry_id = git_tree_entry_id(entry);
+	for (i = 0; !error && i < tree.entries.size; i++) {
+		const git_tree_entry *entry = git_array_get(tree.entries, i);
+
 		switch (git_tree_entry_type(entry)) {
 		case GIT_OBJECT_TREE:
-			if ((error = mark_tree_uninteresting(pb, entry_id)) < 0)
-				goto cleanup;
+			error = mark_tree_uninteresting(pb, &entry->oid);
 			break;
 		case GIT_OBJECT_BLOB:
-			if ((error = mark_blob_uninteresting(pb, entry_id)) < 0)
-				goto cleanup;
+			error = mark_blob_uninteresting(pb, &entry->oid);
 			break;
 		default:
 			/* it's a submodule or something unknown, we don't want it */
@@ -2681,8 +2719,7 @@
 		}
 	}
 
-cleanup:
-	git_tree_free(tree);
+	release_tree(&tree);
 	return error;
 }
 
@@ -2714,48 +2751,46 @@
 	return 0;
 }
 
-static int pack_objects_insert_tree(git_packbuilder *pb, git_tree *tree)
+static int pack_objects_insert_tree(git_packbuilder *pb, const git_oid *id)
 {
+	struct walk_object *obj;
+	git_tree tree;
 	size_t i;
 	int error;
-	git_tree *subtree;
-	struct walk_object *obj;
-	const char *name;
 
-	if ((error = retrieve_object(&obj, pb, git_tree_id(tree))) < 0)
+	if ((error = retrieve_object(&obj, pb, id)) < 0)
 		return error;
 
-	if (obj->seen || obj->uninteresting)
+	/* (most trees of a commit are those of its parent: that is known before one is read) */
+	if (obj->is_tree && (obj->seen || obj->uninteresting))
 		return 0;
 
-	obj->seen = 1;
-
-	if ((error = git_packbuilder_insert(pb, &obj->id, NULL)))
+	if ((error = read_tree(&tree, pb, id)) < 0)
 		return error;
 
-	for (i = 0; i < git_tree_entrycount(tree); i++) {
-		const git_tree_entry *entry = git_tree_entry_byindex(tree, i);
-		const git_oid *entry_id = git_tree_entry_id(entry);
-		switch (git_tree_entry_type(entry)) {
-		case GIT_OBJECT_TREE:
-			if ((error = git_tree_lookup(&subtree, pb->repo, entry_id)) < 0)
-				return error;
+	/* (what was named as a blob that is there already) */
+	if (obj->uninteresting) {
+		release_tree(&tree);
+		return 0;
+	}
 
-			error = pack_objects_insert_tree(pb, subtree);
-			git_tree_free(subtree);
+	obj->seen = 1;
+	obj->is_tree = 1;
+	error = git_packbuilder_insert(pb, id, NULL);
 
-			if (error < 0)
-				return error;
+	for (i = 0; !error && i < tree.entries.size; i++) {
+		const git_tree_entry *entry = git_array_get(tree.entries, i);
 
+		switch (git_tree_entry_type(entry)) {
+		case GIT_OBJECT_TREE:
+			error = pack_objects_insert_tree(pb, &entry->oid);
 			break;
 		case GIT_OBJECT_BLOB:
-			if ((error = retrieve_object(&obj, pb, entry_id)) < 0)
-				return error;
-			if (obj->uninteresting)
-				continue;
-			name = git_tree_entry_name(entry);
-			if ((error = git_packbuilder_insert(pb, entry_id, name)) < 0)
-				return error;
+			if ((error = retrieve_object(&obj, pb, &entry->oid)) < 0 || obj->is_added || obj->uninteresting)
+				break;
+
+			obj->is_added = 1;
+			error = git_packbuilder_insert(pb, &entry->oid, entry->filename);
 			break;
 		default:
 			/* it's a submodule or something unknown, we don't want it */
@@ -2763,7 +2798,7 @@
 		}
 	}
 
-
+	release_tree(&tree);
 	return error;
 }
 
@@ -2771,7 +2806,6 @@
 {
 	int error;
 	git_commit *commit = NULL;
-	git_tree *tree = NULL;
 
 	obj->seen = 1;
 
@@ -2781,15 +2815,8 @@
 	if ((error = git_commit_lookup(&commit, pb->repo, &obj->id)) < 0)
 		return error;
 
-	if ((error = git_tree_lookup(&tree, pb->repo, git_commit_tree_id(commit))) < 0)
-		goto cleanup;
-
-	if ((error = pack_objects_insert_tree(pb, tree)) < 0)
-		goto cleanup;
-
-cleanup:
+	error = pack_objects_insert_tree(pb, git_commit_tree_id(commit));
 	git_commit_free(commit);
-	git_tree_free(tree);
 	return error;
 }
 
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1191,7 +1191,8 @@
 	git_odb_object **out,
 	git_odb *db,
 	const git_oid *id,
-	bool only_refreshed)
+	bool only_refreshed,
+	bool keep)
 {
 	size_t i;
 	git_rawobj raw;
@@ -1256,7 +1257,13 @@
 		goto out;
 	}
 
-	*out = git_cache_store_raw(odb_cache(db), object);
+	if (keep) {
+		*out = git_cache_store_raw(odb_cache(db), object);
+	} else {
+		object->cached.flags = GIT_CACHE_STORE_RAW;
+		git_cached_obj_incref(object);
+		*out = object;
+	}
 
 out:
 	if (error)
@@ -1264,7 +1271,7 @@
 	return error;
 }
 
-int git_odb_read(git_odb_object **out, git_odb *db, const git_oid *id)
+static int odb_read(git_odb_object **out, git_odb *db, const git_oid *id, bool keep)
 {
 	int error;
 
@@ -1282,10 +1289,10 @@
 	if (*out != NULL)
 		return 0;
 
-	error = odb_read_1(out, db, id, false);
+	error = odb_read_1(out, db, id, false, keep);
 
 	if (error == GIT_ENOTFOUND && !git_odb_refresh(db))
-		error = odb_read_1(out, db, id, true);
+		error = odb_read_1(out, db, id, true, keep);
 
 	if (error == GIT_ENOTFOUND)
 		return git_odb__error_notfound("no match for id", id, git_oid_hexsize(git_oid_type(id)));
@@ -1293,6 +1300,17 @@
 	return error;
 }
 
+int git_odb_read(git_odb_object **out, git_odb *db, const git_oid *id)
+{
+	return odb_read(out, db, id, true);
+}
+
+/* Simple Git Desktop: for whoever reads an object once and never again: it isn't put into the cache */
+int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id)
+{
+	return odb_read(out, db, id, false);
+}
+
 static int odb_otype_fast(git_object_t *type_p, git_odb *db, const git_oid *id)
 {
 	git_odb_object *object;
@@ -1311,7 +1329,7 @@
 	error = odb_read_header_1(&_unused, type_p, db, id, false);
 
 	if (error == GIT_PASSTHROUGH) {
-		error = odb_read_1(&object, db, id, false);
+		error = odb_read_1(&object, db, id, false, true);
 		if (!error)
 			*type_p = object->cached.type;
 		git_odb_object_free(object);
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -123,6 +123,9 @@
 struct git_pack_entry;
 int git_odb__find_packed(struct git_pack_entry *out, git_odb *db, const git_oid *id);
 
+/* Simple Git Desktop: as git_odb_read, but the object isn't put into the cache */
+int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id);
+
 /*
  * Simple Git Desktop: reads an object of which one copy is damaged: each copy
  * there is, until one has the content of its name.
```

### 67. pack-objects.c (a tag that leads nowhere does not stop a pack)

Before a pack is written its objects are put in order, those a tag names first. Every tag was read for that with
`git_tag_foreach`, which stops at the first one that can't be followed: a symbolic tag to a reference that is not there, or to
itself. The pack was not written then, so a push of any branch failed, where Git goes on. Such a tag is left out of the order now.
What is in the pack does not depend on the tags.

Test: `cargo test -p sgd_core --test native_broken_loose` (`a_push_the_status_and_the_lists_go_on_as_gits_do`).

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -694,14 +694,25 @@ static void add_family_to_write_order(git_pobject **wo, size_t *endp,
 	add_descendants_to_write_order(wo, endp, root);
 }
 
-static int cb_tag_foreach(const char *name, git_oid *oid, void *data)
+/*
+ * Simple Git Desktop: the tags only say in which order the objects go out, so one
+ * that leads nowhere is left out. git_tag_foreach stops at it, and with it the pack.
+ */
+static int cb_tag_foreach(const char *name, void *data)
 {
 	git_packbuilder *pb = data;
 	git_pobject *po;
+	git_oid oid;
+
+	if (git__prefixcmp(name, GIT_REFS_TAGS_DIR) != 0)
+		return 0;
 
-	GIT_UNUSED(name);
+	if (git_reference_name_to_id(&oid, pb->repo, name) < 0) {
+		git_error_clear();
+		return 0;
+	}
 
-	if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, oid) != 0)
+	if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, &oid) != 0)
 		return 0;
 
 	po->tagged = 1;
@@ -749,7 +760,7 @@ static int compute_write_order(git_pobject ***out, git_packbuilder *pb)
 	/*
 	 * Mark objects that are at the tip of tags.
 	 */
-	if (git_tag_foreach(pb->repo, &cb_tag_foreach, pb) < 0) {
+	if (git_reference_foreach_name(pb->repo, &cb_tag_foreach, pb) < 0) {
 		git__free(wo);
 		return -1;
 	}
```

### 68. transports/winhttp.c (a push that breaks off because the server refuses it unread, on Windows)

A server that refuses a push before it has read it answers and closes the connection. WinHTTP fails to write the rest then, and a
look for the answer (patch 55) fails, too: seen in a run on GitHub. (The likely reason, not measured: the connection is reset, and
Windows drops what has come on it.) The push was told as one that may have arrived, and a sign-in the server had asked for was not
sent.

- The end of a push decides: as long as WinHTTP was never given the last part, the server has no push, and the application is told
  so. Once it was given, "may have arrived" stays, also when that very call fails.
- A push that is kept (patch 55) is followed by the request of 4 bytes that a large push begins with. When that settles a sign-in,
  the push goes again, once, in the same way as the first time. When it is refused, that is the reason that is told. When it is
  not, the connection was at fault, and the push is not sent again.
- A large one is not kept, and the reason can be lost: then the error of the connection is told.
- What is collected for a chunk goes out only when more follows. So the checksum a pack ends with is never in a chunk that fails
  while the pack is still being written.

Compiled, and not run on Windows yet. Test there: `native_push_connection` (`sign_in`).

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -170,13 +170,16 @@ typedef struct {
 	winhttp_exchange *exchange;
 	git_str push; /* Simple Git Desktop: what is pushed, while it can be sent again */
 	size_t keep; /* Simple Git Desktop: how much of it `push` may hold */
+	size_t handed; /* Simple Git Desktop: how much of `push` WinHTTP was given, the part that failed included */
 	unsigned sent_request : 1,
 		received_response : 1,
 		chunked : 1,
 		is_push : 1,
 		is_ask : 1, /* the small request before a large push */
 		answered : 1, /* the answer to a push is there: nothing more is sent */
-		resend : 1; /* WinHTTP wants the request again, for its sign-in */
+		resend : 1, /* WinHTTP wants the request again, for its sign-in */
+		signed_in : 1, /* a sign-in was asked for, and there is one */
+		cut_off : 1; /* the push broke off once, and was looked into */
 } winhttp_stream;
 
 typedef struct {
@@ -1128,6 +1131,7 @@ static int push_buffer(winhttp_stream *s, size_t len, const char *what)
 		if (!s->is_ask)
 			git_server_wait__tell(GIT_SERVER_WAIT_PUSH_SENDING);
 
+		s->handed += len;
 		error = winhttp_wait(s, WinHttpWriteData(s->request, x->buffer, (DWORD)len, moved_bytes(s)), false);
 	}
 
@@ -1727,6 +1731,46 @@ static int push_reconnect(winhttp_subtransport *t)
 	return winhttp_connect(t);
 }
 
+static int push_ask(winhttp_stream *s);
+
+/*
+ * Simple Git Desktop: a push could not be sent to its end. A server that refuses
+ * it unread closes the connection, and its answer can't be read then. As long as
+ * WinHTTP was never given the last part the server has no push, so a request of
+ * 4 bytes may ask what it wants. 0 when that settled a sign-in: the
+ * push goes again then, and only then, and once.
+ */
+static int push_cut_off(winhttp_stream *s, int error)
+{
+	git_error *first = NULL;
+	int asked;
+
+	/* (a cancel, a time limit; the last part may have arrived) */
+	if (error != -1 || s->is_ask || s->handed >= s->push.size)
+		return error;
+
+	git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+
+	if (s->cut_off || git_error_save(&first) < 0)
+		return error;
+
+	s->cut_off = 1;
+	s->signed_in = 0;
+	winhttp_stream_close(s);
+
+	if ((asked = push_reconnect(OWNING_SUBTRANSPORT(s))) == 0)
+		asked = push_ask(s);
+
+	if (asked < 0 || s->signed_in) {
+		git_error_free(first);
+		return asked;
+	}
+
+	/* it would take a push: the connection was at fault */
+	git_error_restore(first);
+	return error;
+}
+
 static int winhttp_stream_read(
 	git_smart_subtransport_stream *stream,
 	char *buffer,
@@ -1784,8 +1828,14 @@ replay:
 				return error;
 		}
 		else if (s->is_push) {
-			if ((error = send_data(s, s->push.ptr, s->push.size)) < 0)
-				return error;
+			s->handed = 0;
+
+			if ((error = send_data(s, s->push.ptr, s->push.size)) < 0) {
+				if ((error = push_cut_off(s, error)) < 0)
+					return error;
+
+				goto replay;
+			}
 		}
 		else if (s->post_body) {
 			char *buffer;
@@ -2011,6 +2061,7 @@ replay:
 				return error;
 			} else if (!error) {
 				GIT_ASSERT(t->server.cred);
+				s->signed_in = 1;
 				winhttp_stream_close(s);
 
 				if (s->is_push && push_reconnect(t) < 0)
@@ -2030,6 +2081,7 @@ replay:
 				return error;
 			} else if (!error) {
 				GIT_ASSERT(t->proxy.cred);
+				s->signed_in = 1;
 				winhttp_stream_close(s);
 
 				if (s->is_push && push_reconnect(t) < 0)
@@ -2308,18 +2360,16 @@ static int winhttp_stream_write_chunked(
 		buffer += count;
 		len -= count;
 
-		/* Is the buffer full? If so, then flush */
-		if (CACHED_POST_BODY_BUF_SIZE == s->chunk_buffer_len) {
+		/*
+		 * Is the buffer full? If so, then flush. Simple Git Desktop: only when
+		 * more follows, so what is flushed here is never the end of a push.
+		 */
+		if (CACHED_POST_BODY_BUF_SIZE == s->chunk_buffer_len && len > 0) {
 			if ((error = write_chunk(s, s->chunk_buffer, s->chunk_buffer_len)) < 0)
 				return error;
 
-			s->chunk_buffer_len = 0;
-
-			/* Is there any remaining data from the source? */
-			if (len > 0) {
-				memcpy(s->chunk_buffer, buffer, len);
-				s->chunk_buffer_len = (unsigned int)len;
-			}
+			memcpy(s->chunk_buffer, buffer, len);
+			s->chunk_buffer_len = (unsigned int)len;
 		}
 	}
 
@@ -2393,6 +2443,7 @@ static int push_ask(winhttp_stream *s)
 		}
 
 		settled = ask->received_response;
+		s->signed_in |= ask->signed_in;
 		winhttp_stream_free(&ask->parent);
 
 		if (!error || error == GIT_EUSER)
@@ -2411,6 +2462,24 @@ static int push_ask(winhttp_stream *s)
 	return error;
 }
 
+/*
+ * Simple Git Desktop: a pack ends with its checksum, which is written by itself
+ * and goes out in winhttp_stream_read. So whatever fails here, the server has no
+ * whole pack. (A deletion has none, and is so short that it goes out there, too.)
+ */
+static int push_write_chunked(
+	git_smart_subtransport_stream *stream,
+	const char *buffer,
+	size_t len)
+{
+	int error = winhttp_stream_write_chunked(stream, buffer, len);
+
+	if (error == -1)
+		git_server_wait__tell(GIT_SERVER_WAIT_PUSH_NOTHING);
+
+	return error;
+}
+
 static int winhttp_push_write(
 	git_smart_subtransport_stream *stream,
 	const char *buffer,
@@ -2428,13 +2497,13 @@ static int winhttp_push_write(
 
 		s->chunked = 1;
 
-		if ((error = winhttp_stream_write_chunked(stream, s->push.ptr, s->push.size)) < 0)
+		if ((error = push_write_chunked(stream, s->push.ptr, s->push.size)) < 0)
 			return error;
 
 		git_str_dispose(&s->push);
 	}
 
-	return winhttp_stream_write_chunked(stream, buffer, len);
+	return push_write_chunked(stream, buffer, len);
 }
 
 static int winhttp_uploadpack_ls(
```

### 69. indexer.c (a pack that is there already, on Windows)

When a fetch finds that something is missing it asks once more, and may get the pack it already has. On Windows a file that is open
can't be replaced, so moving the pack to its place failed, without words ("no error"). (That this is the pack's own rename is read
from the source: it is the only step there that failed without words.) When the pack of that name is there with the same size, and it and
its index are whole (all of both is read, and their checksums are the ones of the new files), it stays, and the new copy goes. A
damaged one never counts: the fetch fails then, with words, as after any other failure of that step.

Compiled, and not run on Windows yet. Tests there: `native_whole_history`
(`a_server_that_does_not_send_everything_changes_no_reference`) and `native_built_on`
(`a_pack_is_marked_when_its_remote_has_what_is_missing`).

```diff
--- a/libgit2/src/libgit2/indexer.c
+++ b/libgit2/src/libgit2/indexer.c
@@ -1574,6 +1574,67 @@ static int update_header_and_rehash(git_indexer *idx, git_indexer_progress *stat
 	return 0;
 }
 
+#define WHOLE_PIECE (64 * 1024)
+
+/*
+ * Simple Git Desktop: whether the file ends with this checksum, and it is the
+ * one of all that is before it.
+ */
+static bool is_whole(const char *path, const unsigned char *checksum, git_indexer *idx)
+{
+	git_hash_algorithm_t algorithm = indexer_hash_algorithm(idx);
+	size_t size = git_hash_size(algorithm), left, part;
+	unsigned char end[GIT_HASH_MAX_SIZE], found[GIT_HASH_MAX_SIZE];
+	git_hash_ctx ctx;
+	struct stat st;
+	char *buffer = NULL;
+	bool whole = false;
+	int fd;
+
+	if (p_stat(path, &st) < 0 || !S_ISREG(st.st_mode) || (uint64_t)st.st_size <= size ||
+	    (uint64_t)st.st_size > SIZE_MAX || git_hash_ctx_init(&ctx, algorithm) < 0)
+		return false;
+
+	if ((fd = p_open(path, O_RDONLY)) < 0 || (buffer = git__malloc(WHOLE_PIECE)) == NULL)
+		goto done;
+
+	for (left = (size_t)st.st_size - size; left > 0; left -= part) {
+		part = min(left, WHOLE_PIECE);
+
+		if (p_read(fd, buffer, part) != (ssize_t)part ||
+		    git_hash_update(&ctx, buffer, part) < 0)
+			goto done;
+	}
+
+	whole = p_read(fd, end, size) == (ssize_t)size &&
+		git_hash_final(found, &ctx) == 0 &&
+		!memcmp(end, checksum, size) && !memcmp(found, checksum, size);
+
+done:
+	if (fd >= 0)
+		p_close(fd);
+	git__free(buffer);
+	git_hash_ctx_cleanup(&ctx);
+	return whole;
+}
+
+/*
+ * Simple Git Desktop: on Windows a pack that is open can't be replaced. When the
+ * same one is there already, whole and with the same index, it stays; a damaged
+ * one never does.
+ */
+static bool is_there_already(git_indexer *idx, git_str *path, const unsigned char *index_checksum)
+{
+	struct stat st;
+
+	return index_path(path, idx, ".idx") == 0 &&
+		is_whole(path->ptr, index_checksum, idx) &&
+		index_path(path, idx, ".pack") == 0 &&
+		p_stat(path->ptr, &st) == 0 &&
+		(uint64_t)st.st_size == (uint64_t)idx->pack->mwf.size &&
+		is_whole(path->ptr, idx->checksum, idx);
+}
+
 int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 {
 	git_mwindow *w = NULL;
@@ -1738,8 +1799,12 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 		goto on_error;
 
 	/* Commit file */
-	if (git_filebuf_commit_at(&index_file, filename.ptr) < 0)
-		goto on_error;
+	if (git_filebuf_commit_at(&index_file, filename.ptr) < 0) {
+		if (!is_there_already(idx, &filename, checksum))
+			goto on_error;
+
+		git_error_clear();
+	}
 
 	if (git_mwindow_free_all(&idx->pack->mwf) < 0)
 		goto on_error;
@@ -1776,8 +1841,15 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 		goto on_error;
 
 	/* And don't forget to rename the packfile to its new place. */
-	if (p_rename(idx->pack->pack_name, git_str_cstr(&filename)) < 0)
-		goto on_error;
+	if (p_rename(idx->pack->pack_name, git_str_cstr(&filename)) < 0) {
+		git_error_set(GIT_ERROR_OS, "failed to rename the pack to '%s'", git_str_cstr(&filename));
+
+		if (!is_there_already(idx, &filename, checksum))
+			goto on_error;
+
+		git_error_clear();
+		p_unlink(idx->pack->pack_name);
+	}
 
 	/* And fsync the parent directory if we're asked to. */
 	if ((idx->fsync_how & P_FSYNC_HOW_FOLDER) &&
```

### 71. transports/http.c (a cancel after a push is collected and before it goes out)

A push of up to `http.postBuffer` is collected and goes out as one request (patch 54). Its pack is written in one piece when it is
small (patch 31), so a cancel that comes with the first progress was looked at only when the push was on its way: the server could get
it, and the person was told that it may have arrived. Now it is looked at before each time the push goes out. Then nothing is
sent, and the push is just cancelled.

Test: `cargo test -p sgd_core --test native_g2` with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`
(`a_cancel_after_the_point_of_no_return_does_not_turn_a_finished_push_into_a_cancelled_one`).

```diff
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -900,6 +900,10 @@ static int push_start(http_stream *stream, bool whole)
 		git_http_response_dispose(&response);
 		git_server_wait__tell(GIT_SERVER_WAIT_TALKS);
 
+		/* (a cancel while the push was collected: nothing of it is out) */
+		if ((error = git_server_wait__check(0, 0)) < 0)
+			goto done;
+
 		if ((error = generate_request(&url, &request, stream, stream->body.size)) < 0)
 			goto done;
 
```

### 72. transports/local.c, refs.h and refdb_fs.c (the references of a folder are read once)

libgit2's transport for a folder listed the names of the other repository's references, which reads the store, and then looked
each name up again. With files as the store that is three questions to the disk for a packed reference. Now the values are
taken as the walk over the references gives them. The list and the errors are the same as before:

- A symbolic reference and a name that is not valid are still looked up by name, for the answer or the error of that. So is
  a name with an accent where libgit2 is built to change the spelling of accents (macOS).
- The walk leaves out a loose file that can't be read and gives the packed value behind it, an older one. `refdb_fs.c` marks
  such a reference (`by_name`, set by the walk alone), and `local.c` looks it up by name, which is an error. It also marks
  every packed reference when the header of `packed-refs` says `sorted` and the lines are not, or end as on Windows: the
  search by name misses some of them.
- Every object is read as before: one that is missing is an error, and what an annotated tag leads to comes from the tag,
  never from the lines of `packed-refs`.

A reference that changes or goes between the two readings had its new value or stopped the fetch. There is no second reading
now; a change during the walk gives the value it met. When the list ends with an error, its entries are freed, which they were not.

Tests: `cargo test -p sgd_core --test native_folder_list`. `by_name` there is the older way, and both have to give the same.

```diff
diff --git a/libgit2/src/libgit2/refdb_fs.c b/libgit2/src/libgit2/refdb_fs.c
index d5534402..0531f428 100644
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -34,7 +34,8 @@ enum {
 	PACKREF_HAS_PEEL = 1,
 	PACKREF_WAS_LOOSE = 2,
 	PACKREF_CANNOT_PEEL = 4,
-	PACKREF_SHADOWED = 8
+	PACKREF_SHADOWED = 8,
+	PACKREF_BY_NAME = 16 /* Simple Git Desktop: README.md, patch 72 */
 };
 
 enum {
@@ -113,6 +114,9 @@ static int packed_reload(refdb_fs_backend *backend)
 	git_str packedrefs = GIT_STR_INIT;
 	size_t oid_hexsize = git_oid_hexsize(backend->oid_type);
 	char *scan, *eof, *eol;
+	const char *previous = NULL;
+	bool unsearchable = false;
+	size_t i;
 
 	if (!backend->gitpath)
 		return 0;
@@ -166,8 +170,15 @@ static int packed_reload(refdb_fs_backend *backend)
 		if (!(eol = strchr(scan, '\n')))
 			goto parse_failed;
 		*eol = '\0';
-		if (eol[-1] == '\r')
+		if (eol[-1] == '\r') {
 			eol[-1] = '\0';
+			unsearchable = true;
+		}
+
+		/* Simple Git Desktop: README.md, patch 72 */
+		if (previous && strcmp(previous, scan) >= 0)
+			unsearchable = true;
+		previous = scan;
 
 		if (git_sortedcache_upsert((void **)&ref, backend->refcache, scan) < 0)
 			goto parse_failed;
@@ -197,6 +208,18 @@ static int packed_reload(refdb_fs_backend *backend)
 			ref->flags |= PACKREF_CANNOT_PEEL;
 	}
 
+	/*
+	 * Simple Git Desktop: README.md, patch 72. The header promises an order
+	 * that the lines don't have: packed_lookup may not find them.
+	 */
+	if (backend->sorted && unsearchable) {
+		for (i = 0; i < git_sortedcache_entrycount(backend->refcache); i++) {
+			struct packref *ref = git_sortedcache_entry(backend->refcache, i);
+			if (ref)
+				ref->flags |= PACKREF_BY_NAME;
+		}
+	}
+
 	git_sortedcache_wunlock(backend->refcache);
 	git_str_dispose(&packedrefs);
 
@@ -1060,6 +1083,9 @@ static int refdb_fs_backend__iterator_next(
 			return 0;
 		}
 
+		if ((ref = git_sortedcache_lookup(iter->cache, path)) != NULL)
+			ref->flags |= PACKREF_BY_NAME;
+
 		git_error_clear();
 	}
 
@@ -1076,6 +1102,8 @@ static int refdb_fs_backend__iterator_next(
 
 		*out = git_reference__alloc(ref->name, &ref->oid, &ref->peel);
 		error = (*out != NULL) ? 0 : -1;
+		if (*out)
+			(*out)->by_name = (ref->flags & PACKREF_BY_NAME) != 0;
 		break;
 	}
 
diff --git a/libgit2/src/libgit2/refs.h b/libgit2/src/libgit2/refs.h
index 9354f2f2..1017db87 100644
--- a/libgit2/src/libgit2/refs.h
+++ b/libgit2/src/libgit2/refs.h
@@ -76,6 +76,15 @@ struct git_reference {
 	} target;
 
 	git_oid peel;
+
+	/*
+	 * Simple Git Desktop: README.md, patch 72. From an iterator only: a
+	 * look-up by name can have another answer. The value is a packed one,
+	 * and there is a loose file of that name that can't be read, or
+	 * `packed-refs` isn't in the order it promises.
+	 */
+	bool by_name;
+
 	char name[GIT_FLEX_ARRAY];
 };
 
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 381e21a6..0bb433ad 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -67,14 +67,12 @@ static void free_heads(git_vector *heads)
 	git_vector_dispose(heads);
 }
 
+/* Simple Git Desktop: README.md, patch 72 */
+static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target);
+
 static int add_ref(transport_local *t, const char *name)
 {
-	const char peeled[] = "^{}";
 	git_reference *ref, *resolved;
-	git_remote_head *head;
-	git_oid obj_id;
-	git_object *obj = NULL, *target = NULL;
-	git_str buf = GIT_STR_INIT;
 	int error;
 
 	if ((error = git_reference_lookup(&ref, t->repo, name)) < 0)
@@ -92,8 +90,21 @@ static int add_ref(transport_local *t, const char *name)
 		return error;
 	}
 
-	git_oid_cpy(&obj_id, git_reference_target(resolved));
+	error = add_head(t, name, git_reference_target(resolved),
+		git_reference_symbolic_target(ref));
+
 	git_reference_free(resolved);
+	git_reference_free(ref);
+	return error;
+}
+
+static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target)
+{
+	const char peeled[] = "^{}";
+	git_remote_head *head;
+	git_object *obj = NULL, *target = NULL;
+	git_str buf = GIT_STR_INIT;
+	int error;
 
 	head = git__calloc(1, sizeof(git_remote_head));
 	GIT_ERROR_CHECK_ALLOC(head);
@@ -101,13 +112,12 @@ static int add_ref(transport_local *t, const char *name)
 	head->name = git__strdup(name);
 	GIT_ERROR_CHECK_ALLOC(head->name);
 
-	git_oid_cpy(&head->oid, &obj_id);
+	git_oid_cpy(&head->oid, id);
 
-	if (git_reference_type(ref) == GIT_REFERENCE_SYMBOLIC) {
-		head->symref_target = git__strdup(git_reference_symbolic_target(ref));
+	if (symref_target) {
+		head->symref_target = git__strdup(symref_target);
 		GIT_ERROR_CHECK_ALLOC(head->symref_target);
 	}
-	git_reference_free(ref);
 
 	if ((error = git_vector_insert(&t->refs, head)) < 0) {
 		free_head(head);
@@ -151,46 +161,90 @@ static int add_ref(transport_local *t, const char *name)
 	return error;
 }
 
+static int reference_name_cmp(const void *a, const void *b)
+{
+	return strcmp(git_reference_name(a), git_reference_name(b));
+}
+
+/*
+ * The value is the iterator's where a look-up by name would give the same.
+ * All else is looked up, for its answer or its error: what leads to another
+ * name, a name that is not valid, and what the iterator marks.
+ */
+static int add_listed(transport_local *t, const git_reference *ref)
+{
+	const char *name = git_reference_name(ref);
+	int valid = 0;
+
+#ifdef GIT_I18N_ICONV
+	/* (a look-up by name can take the other spelling of an accent) */
+	if (git_fs_path_has_non_ascii(name, strlen(name)))
+		return add_ref(t, name);
+#endif
+
+	if (git_reference_type(ref) == GIT_REFERENCE_DIRECT &&
+	    !ref->by_name) {
+		if (git_reference_name_is_valid(&valid, name) < 0)
+			return -1;
+		if (valid)
+			return add_head(t, name, git_reference_target(ref), NULL);
+	}
+
+	return add_ref(t, name);
+}
+
 static int store_refs(transport_local *t)
 {
+	git_vector listed = GIT_VECTOR_INIT;
+	git_reference_iterator *iter = NULL;
+	git_reference *ref;
 	size_t i;
-	git_remote_head *head;
-	git_strarray ref_names = {0};
+	int error;
 
 	GIT_ASSERT_ARG(t);
 
-	if (git_reference_list(&ref_names, t->repo) < 0)
-		goto on_error;
+	if ((error = git_vector_init(&listed, 8, reference_name_cmp)) < 0 ||
+	    (error = git_reference_iterator_new(&iter, t->repo)) < 0)
+		goto done;
 
-	/* Clear all heads we might have fetched in a previous connect */
-	git_vector_foreach(&t->refs, i, head) {
-		git__free(head->name);
-		git__free(head);
+	while ((error = git_reference_next(&ref, iter)) == 0) {
+		if ((error = git_vector_insert(&listed, ref)) < 0) {
+			git_reference_free(ref);
+			goto done;
+		}
 	}
+	if (error != GIT_ITEROVER)
+		goto done;
 
-	/* Clear the vector so we can reuse it */
-	git_vector_clear(&t->refs);
+	/* Clear all heads we might have fetched in a previous connect */
+	free_heads(&t->refs);
 
-	/* Sort the references first */
-	git__tsort((void **)ref_names.strings, ref_names.count, &git__strcmp_cb);
+	git_vector_sort(&listed);
 
 	/* Add HEAD iff direction is fetch */
-	if (t->direction == GIT_DIRECTION_FETCH && add_ref(t, GIT_HEAD_REF) < 0)
-		goto on_error;
+	if (t->direction == GIT_DIRECTION_FETCH &&
+	    (error = add_ref(t, GIT_HEAD_REF)) < 0)
+		goto done;
 
-	for (i = 0; i < ref_names.count; ++i) {
-		if (add_ref(t, ref_names.strings[i]) < 0)
-			goto on_error;
+	git_vector_foreach(&listed, i, ref) {
+		if ((error = add_listed(t, ref)) < 0)
+			goto done;
 	}
 
 	t->have_refs = 1;
-	git_strarray_dispose(&ref_names);
-	return 0;
+	error = 0;
 
-on_error:
-	git_vector_dispose(&t->refs);
-	git_strarray_dispose(&ref_names);
-	return -1;
+done:
+	git_reference_iterator_free(iter);
+	git_vector_foreach(&listed, i, ref)
+		git_reference_free(ref);
+	git_vector_dispose(&listed);
+
+	if (error < 0) {
+		free_heads(&t->refs);
+		return -1;
+	}
+	return 0;
 }
 
 /*
```

### 73. pack-objects.c (the ids of the tags are read once for the order of a pack)

A pack is written in an order that the tags take part in: a tagged object goes before older ones. For that every tag's name was
listed and then looked up, one by one, also when none of the tagged objects goes. With 20,000 tags that was the most of a push of
one commit. Now `mark_tagged` takes the ids with the list, from the packed file in one go, and passes over each tag whose object
is not in the pack.

- **The name still decides.** A tag whose object is in the pack, and a symbolic one, is looked up by its name as before, and only
  what that says marks an object. So the order is the same, byte for byte, in the cases where the list alone would say something
  else: a tag file that cannot be read hides the packed tag of its name (the list gives the packed one), and a tag that was moved
  or deleted after it was listed counts as it is then. One difference: a tag that is moved onto an object of this pack just in
  that moment was marked and is not now; it takes its place without a mark, and the pack holds the same objects.
- **A tag of a tag** counts by its own id, the tag object, as before; it is not followed to the commit.
- **A tag that leads nowhere** is left out as with patch 67. The folder of the tags only is read, not all references.

A push of one new commit to a folder that has the rest (medians of 21 and 11 rounds in turns, server under load):

| tags in the repository | Git 2.56.1 | before this patch | now |
|---|---|---|---|
| 20,000, packed | 0.099 s | 0.175 s | 0.034 s |
| 20,000, each a file | 0.500 s | 0.430 s | 0.271 s |
| 10 | 0.027 s | 0.009 s | 0.008 s |

28 packs were compared byte for byte with those of the program before: 20,000 tags whose commits or tag objects go, and random
repositories with light, annotated, nested, symbolic, dangling and unreadable tags, with and without `push.followTags`.

Test: `cargo test -p sgd_core --test native_pack_reuse tags_decide`, and patch 67's in native_broken_loose.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -899,30 +899,36 @@
 
 /*
  * Simple Git Desktop: the tags only say in which order the objects go out, so one
- * that leads nowhere is left out. git_tag_foreach stops at it, and with it the pack.
+ * that leads nowhere is left out. Their ids are read once, with the list; only for
+ * a tag whose object is in the pack the name is looked up, which decides.
  */
-static int cb_tag_foreach(const char *name, void *data)
+static int mark_tagged(git_packbuilder *pb)
 {
-	git_packbuilder *pb = data;
+	git_reference_iterator *iter;
+	git_reference *ref;
 	git_pobject *po;
-	git_oid oid;
-
-	if (git__prefixcmp(name, GIT_REFS_TAGS_DIR) != 0)
-		return 0;
+	git_oid id;
+	int error;
 
-	if (git_reference_name_to_id(&oid, pb->repo, name) < 0) {
-		git_error_clear();
-		return 0;
-	}
+	if ((error = git_reference_iterator_glob_new(&iter, pb->repo, GIT_REFS_TAGS_DIR "*")) < 0)
+		return error;
 
-	if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, &oid) != 0)
-		return 0;
+	while (!(error = git_reference_next(&ref, iter))) {
+		const git_oid *target = git_reference_target(ref);
 
-	po->tagged = 1;
+		/* (a symbolic one has no id of its own) */
+		if (!target || git_packbuilder_pobjectmap_get(&po, &pb->object_ix, target) == 0) {
+			if (git_reference_name_to_id(&id, pb->repo, git_reference_name(ref)) < 0)
+				git_error_clear();
+			else if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, &id) == 0)
+				po->tagged = 1;
+		}
 
-	/* TODO: peel objects */
+		git_reference_free(ref);
+	}
 
-	return 0;
+	git_reference_iterator_free(iter);
+	return error == GIT_ITEROVER ? 0 : error;
 }
 
 static int compute_write_order(git_pobject ***out, git_packbuilder *pb)
@@ -963,7 +969,7 @@
 	/*
 	 * Mark objects that are at the tip of tags.
 	 */
-	if (git_reference_foreach_name(pb->repo, &cb_tag_foreach, pb) < 0) {
+	if (mark_tagged(pb) < 0) {
 		git__free(wo);
 		return -1;
 	}
```

### 74. odb.c, odb.h and odb_loose.c (loose objects are read without the lock)

One lock keeps the list of an object database's places, and libgit2 held it while it read an object, too. Threads that make a
pack of loose objects waited for one another there: reading and unpacking the files is most of that work. Now the lock is let go
while libgit2's own backend for loose objects reads (`odb_read_1`).

- **Who reads that way.** Everything that asks for an object's content: `git_odb_read`, and with it the lookup of commits, trees,
  blobs and tags, checkout, diff and the threads that make a pack; and `git_odb_read_header`, where a place has no answer of its
  own for size and kind. As before under the lock: packs, places that an application adds, the header alone, a shortened name,
  "is it there", writing, and the search for any good copy (`git_odb__read_any_copy`).
- **Nothing of the backend is written by a read.** `loose_backend__read` builds the path in memory of its own from the folder and
  options, which don't change after the backend was made, and reads one file. A backend is freed with the whole database only.
  It is recognised by its function (`git_odb_backend_loose__is`), not by its place in the list.
- **The list may grow meanwhile**, and it is sorted anew then. `backends_added` counts that. When it has changed, the list is gone
  through from its start, and each place that was not asked is. With more than 16 places all is read under the lock.
- **Two threads may read the same object at the same time.** Each checks its content against the name as before; both get the one
  object that comes first into the cache, and the other is freed there (`git_cache_store_raw`, as before for a read that raced
  with a store).
- **Other programs** never knew this lock. What a read says while a file is replaced or removed is what it said before, on Windows
  too: the file is opened with the same sharing. Within the application a write still has the lock, and only sets the time of a
  file that is there. One case is new: two threads write the same new object at the same time and a third reads it just then. On
  Windows the second rename finds the file open; it is tried again (`p_rename`), and a read of a loose file is short.

A push to an empty folder, all objects loose (medians of 5 rounds in turns on 8 processors, server under load):

| objects | threads | Git 2.56.1 | before this patch | now |
|---|---|---|---|---|
| 25,028 (10 MB) | 1 | 4.23 s | 5.46 s | 5.32 s |
| | 2 | 3.67 s | 3.92 s | 3.10 s |
| | 8 | 4.21 s | 4.82 s | 2.36 s |
| 25,028 (133 MB) | 1 | 29.4 s | 36.7 s | 36.7 s |
| | 2 | 26.5 s | 19.5 s | 18.0 s |
| | 8 | 25.0 s | 11.8 s | 8.0 s |

With one thread nothing is gained, and Git is a quarter faster there. The packs are the same as before.

Test: `cargo test -p sgd_core --test native_loose_reads`; `git_odb__on_read_without_lock` is the place where the test adds one.

```diff
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -378,6 +378,7 @@
 		return -1;
 	}
 	git_vector_sort(&odb->backends);
+	odb->backends_added++;
 	internal->backend->odb = odb;
 	git_mutex_unlock(&odb->lock);
 	return 0;
@@ -1187,6 +1188,11 @@
 	return error;
 }
 
+/* Simple Git Desktop: so many are asked without the lock; more than that are asked as upstream does */
+#define ASKED_MOST 16
+
+void (*git_odb__on_read_without_lock)(git_odb *db);
+
 static int odb_read_1(
 	git_odb_object **out,
 	git_odb *db,
@@ -1198,7 +1204,9 @@
 	git_rawobj raw;
 	git_odb_object *object;
 	git_oid hashed;
-	bool found = false;
+	bool found = false, is_locked = true;
+	const git_odb_backend *asked[ASKED_MOST];
+	size_t nr_asked = 0, j;
 	int error = 0;
 
 	if (!only_refreshed) {
@@ -1213,24 +1221,65 @@
 	for (i = 0; i < db->backends.length && !found; ++i) {
 		backend_internal *internal = git_vector_get(&db->backends, i);
 		git_odb_backend *b = internal->backend;
+		size_t added = db->backends_added;
 
 		if (only_refreshed && !b->refresh)
 			continue;
 
-		if (b->read != NULL) {
-			error = b->read(&raw.data, &raw.len, &raw.type, b, id);
-			if (error == GIT_PASSTHROUGH || error == GIT_ENOTFOUND)
-				continue;
+		for (j = 0; j < nr_asked && asked[j] != b; j++)
+			/* nothing */;
 
-			if (error < 0) {
+		if (j < nr_asked || !b->read)
+			continue;
+
+		/*
+		 * Simple Git Desktop: loose objects are read without the lock, so that
+		 * threads can do it at the same time. The backend stays: they are freed
+		 * with the whole database only.
+		 */
+		if (db->backends.length <= ASKED_MOST && nr_asked < ASKED_MOST) {
+			asked[nr_asked++] = b;
+
+			if (git_odb_backend_loose__is(b)) {
 				git_mutex_unlock(&db->lock);
-				return error;
+				is_locked = false;
+
+				if (git_odb__on_read_without_lock)
+					git_odb__on_read_without_lock(db);
 			}
+		}
 
-			found = true;
+		error = b->read(&raw.data, &raw.len, &raw.type, b, id);
+
+		if (error == GIT_PASSTHROUGH || error == GIT_ENOTFOUND) {
+			if (!is_locked) {
+				if ((error = git_mutex_lock(&db->lock)) < 0) {
+					git_error_set(GIT_ERROR_ODB, "failed to acquire the odb lock");
+					return error;
+				}
+
+				is_locked = true;
+
+				/* (one was added, perhaps before this one: those that weren't asked are) */
+				if (db->backends_added != added)
+					i = (size_t)-1;
+			}
+
+			continue;
 		}
+
+		if (error < 0) {
+			if (is_locked)
+				git_mutex_unlock(&db->lock);
+
+			return error;
+		}
+
+		found = true;
 	}
-	git_mutex_unlock(&db->lock);
+
+	if (is_locked)
+		git_mutex_unlock(&db->lock);
 
 	if (!found)
 		return GIT_ENOTFOUND;
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -49,6 +49,7 @@
 	git_mutex lock;  /* protects backends */
 	git_odb_options options;
 	git_vector backends;
+	size_t backends_added; /* Simple Git Desktop: grows with the list */
 	git_cache own_cache;
 	git_commit_graph *cgraph;
 	unsigned int do_fsync :1;
@@ -123,6 +124,12 @@
 struct git_pack_entry;
 int git_odb__find_packed(struct git_pack_entry *out, git_odb *db, const git_oid *id);
 
+/* Simple Git Desktop: called by a read after it let go of the lock (for tests) */
+extern void (*git_odb__on_read_without_lock)(git_odb *db);
+
+/* Simple Git Desktop: whether it is libgit2's own for loose objects. Nothing of that one changes once it is made. */
+bool git_odb_backend_loose__is(const git_odb_backend *backend);
+
 /* Simple Git Desktop: as git_odb_read, but the object isn't put into the cache */
 int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id);
 
--- a/libgit2/src/libgit2/odb_loose.c
+++ b/libgit2/src/libgit2/odb_loose.c
@@ -653,6 +653,11 @@
 	return error;
 }
 
+bool git_odb_backend_loose__is(const git_odb_backend *backend)
+{
+	return backend->read == &loose_backend__read;
+}
+
 static int loose_backend__read_prefix(
 	git_oid *out_oid,
 	void **buffer_p,
```

### 77. odb_loose.c (a loose object is opened with one step for its path)

libgit2 went to the path of a loose object three times for each reading: whether it is there, how large it is, and to
open it (two times for the header alone). An action that reads very many trees, such as unstaging thousands of files, does that
for each of them. Now the file is opened at once, and its size
is asked of the open file, so what is read is the file that was looked at. `exists` takes one step and is as it was.

The answers are the ones of before (`crates/sgd_core/tests/native_loose_objects.rs` passes with and without the patch):

| the open says | the answer |
|---|---|
| no such file, no such folder, a file in the place of the folder, a name the system cannot have | not found |
| anything else, and the path cannot be looked at (a folder closed to this program) | not found, so the next place is asked |
| anything else, and a folder is there (Windows opens none: "access denied") | not found |
| access denied, or held by another program after libgit2's own waiting (Windows: no reason is given then) | locked |
| any other error | that error |

`errno` is cleared before the open: `p_open` leaves it alone when it gives up waiting on Windows, and an old "no such file"
would say that an object is missing which is there. Nothing is kept in the backend: it is read by several threads at once.

```diff
--- a/libgit2/src/libgit2/odb_loose.c
+++ b/libgit2/src/libgit2/odb_loose.c
@@ -356,6 +356,74 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 77. Opens the loose object `oid` with one
+ * step for its path, where it was asked for first and looked at next. Its path is
+ * left in `path`. GIT_ENOTFOUND as before: an object that is held by another
+ * program, or that this one has no right to read, is there.
+ */
+static int open_object(
+	git_file *out, git_str *path, const loose_backend *backend, const git_oid *oid)
+{
+	struct stat st;
+	int error, reason;
+
+	if ((error = object_file_name(path, backend, oid)) < 0)
+		return error;
+
+	/* (on Windows an open that gave up waiting says no reason, and an old one would count) */
+	errno = 0;
+
+	if ((*out = p_open(path->ptr, O_RDONLY)) >= 0)
+		return 0;
+
+	reason = errno;
+
+	switch (reason) {
+	case ENOENT:
+	case ENOTDIR:
+	case EINVAL:
+	case ENAMETOOLONG:
+		return GIT_ENOTFOUND;
+	}
+
+	/* As before: what cannot even be looked at, and a folder, is no object (Windows opens no folder). */
+	if (!git_fs_path_exists(path->ptr) ||
+		(p_stat(path->ptr, &st) == 0 && S_ISDIR(st.st_mode)))
+		return GIT_ENOTFOUND;
+
+	errno = reason ? reason : EACCES;
+	return git_fs_path_set_error(errno, path->ptr, "open");
+}
+
+static int read_loose_content(git_rawobj *out, git_str *obj);
+
+/* [read_loose] from the open file, whose size is the size that is read. */
+static int read_loose_open(git_rawobj *out, git_file fd, const char *path)
+{
+	git_str obj = GIT_STR_INIT;
+	struct stat st;
+	int error;
+
+	out->data = NULL;
+	out->len = 0;
+	out->type = GIT_OBJECT_INVALID;
+
+	if (p_fstat(fd, &st) < 0) {
+		error = git_fs_path_set_error(errno, path, "stat");
+	} else if (S_ISDIR(st.st_mode)) {
+		error = GIT_ENOTFOUND;
+	} else if (!git__is_sizet(st.st_size + 1)) {
+		git_error_set(GIT_ERROR_OS, "invalid regular file stat for '%s'", path);
+		error = -1;
+	} else if ((error = git_futils_readbuffer_fd(&obj, fd, (size_t)st.st_size)) == 0) {
+		error = read_loose_content(out, &obj);
+	}
+
+	git_str_dispose(&obj);
+	return error;
+}
+
 static int read_loose(git_rawobj *out, git_str *loc)
 {
 	int error;
@@ -374,16 +442,21 @@ static int read_loose(git_rawobj *out, git_str *loc)
 	if ((error = git_futils_readbuffer(&obj, loc->ptr)) < 0)
 		goto done;
 
-	if (!is_zlib_compressed_data((unsigned char *)obj.ptr, obj.size))
-		error = read_loose_packlike(out, &obj);
-	else
-		error = read_loose_standard(out, &obj);
+	error = read_loose_content(out, &obj);
 
 done:
 	git_str_dispose(&obj);
 	return error;
 }
 
+static int read_loose_content(git_rawobj *out, git_str *obj)
+{
+	if (!is_zlib_compressed_data((unsigned char *)obj->ptr, obj->size))
+		return read_loose_packlike(out, obj);
+
+	return read_loose_standard(out, obj);
+}
+
 static int read_header_loose_packlike(
 	git_rawobj *out, const unsigned char *data, size_t len)
 {
@@ -423,23 +496,17 @@ done:
 	return error;
 }
 
-static int read_header_loose(git_rawobj *out, git_str *loc)
+/* (closes `fd`) */
+static int read_header_loose(git_rawobj *out, git_file fd)
 {
 	unsigned char obj[1024];
 	ssize_t obj_len;
-	int fd, error;
+	int error;
 
 	GIT_ASSERT_ARG(out);
-	GIT_ASSERT_ARG(loc);
-
-	if (git_str_oom(loc))
-		return -1;
 
 	out->data = NULL;
 
-	if ((error = fd = git_futils_open_ro(loc->ptr)) < 0)
-		goto done;
-
 	if ((obj_len = p_read(fd, obj, sizeof(obj))) < 0) {
 		error = (int)obj_len;
 		goto done;
@@ -457,8 +524,7 @@ static int read_header_loose(git_rawobj *out, git_str *loc)
 	}
 
 done:
-	if (fd >= 0)
-		p_close(fd);
+	p_close(fd);
 	return error;
 }
 
@@ -605,6 +671,7 @@ static int loose_backend__read_header(size_t *len_p, git_object_t *type_p, git_o
 {
 	git_str object_path = GIT_STR_INIT;
 	git_rawobj raw;
+	git_file fd;
 	int error;
 
 	GIT_ASSERT_ARG(backend);
@@ -613,12 +680,12 @@ static int loose_backend__read_header(size_t *len_p, git_object_t *type_p, git_o
 	raw.len = 0;
 	raw.type = GIT_OBJECT_INVALID;
 
-	if ((error = locate_object(&object_path,
+	if ((error = open_object(&fd, &object_path,
 			(loose_backend *)backend, oid)) < 0) {
 		if (error == GIT_ENOTFOUND)
 			error = git_odb__error_notfound("no matching loose object",
 				oid, ((struct loose_backend *)backend)->oid_hexsize);
-	} else if ((error = read_header_loose(&raw, &object_path)) == 0) {
+	} else if ((error = read_header_loose(&raw, fd)) == 0) {
 		*len_p = raw.len;
 		*type_p = raw.type;
 	}
@@ -632,17 +699,22 @@ static int loose_backend__read(void **buffer_p, size_t *len_p, git_object_t *typ
 {
 	git_str object_path = GIT_STR_INIT;
 	git_rawobj raw;
+	git_file fd = -1;
 	int error = 0;
 
 	GIT_ASSERT_ARG(backend);
 	GIT_ASSERT_ARG(oid);
 
-	if ((error = locate_object(&object_path,
-			(loose_backend *)backend, oid)) < 0) {
-		if (error == GIT_ENOTFOUND)
-			error = git_odb__error_notfound("no matching loose object",
-				oid, ((struct loose_backend *)backend)->oid_hexsize);
-	} else if ((error = read_loose(&raw, &object_path)) == 0) {
+	if ((error = open_object(&fd, &object_path,
+			(loose_backend *)backend, oid)) == 0) {
+		error = read_loose_open(&raw, fd, object_path.ptr);
+		p_close(fd);
+	}
+
+	if (error == GIT_ENOTFOUND) {
+		error = git_odb__error_notfound("no matching loose object",
+			oid, ((struct loose_backend *)backend)->oid_hexsize);
+	} else if (!error) {
 		*buffer_p = raw.data;
 		*len_p = raw.len;
 		*type_p = raw.type;
```

### 78. pack-objects.c, odb_pack.c, indexer.h and pack_resolve.c (a push to a folder works out its deltas on several threads)

A push to a folder stores the pack there itself (`git_packbuilder_write`), and its indexer was never told how many threads it may
have, so the deltas were worked out on one (patch 26). It has now what a fetch has: `git_indexer__use_settings` takes
`pack.threads` and `core.deltaBaseCacheLimit` from the settings, as `pack_backend__writepack` did by itself before. The settings
are those of the repository that pushes; Git's receiving side reads the ones of the folder.

This was the only place that makes an indexer without them. Everything else that stores a pack goes through
`pack_backend__writepack`: a fetch, a clone, also from a folder, a submodule's, and a bundle; the backend for loose objects
stores no packs.

- **The files are the same**, pack and index, to the byte, with one thread, with eight, and when none can be started: then the
  deltas are done in the way of before.
- **A cancel** is looked for by the thread that began, with each report, while the others work. What the others began ends with
  the delta they are at, and nothing stays in `objects/pack`.
- **Memory**: each thread keeps up to 96 MB of bases, as with a fetch, and only while there are deltas.
- **A broken base** cannot come this way: the pack is the one made here, each entry checked as it is written (patch 31). The code
  that would meet one is that of the fetch.

A push to an empty folder (medians of 5 rounds in turns on 8 processors, server under load):

| 25,028 objects | threads | Git 2.56.1 | before this patch | now |
|---|---|---|---|---|
| 133 MB, packed | 1 | 5.09 s | 6.97 s | 6.96 s |
| | 8 | 4.71 s | 6.94 s | 5.51 s |
| 133 MB, loose | 1 | 29.6 s | 36.7 s | 36.9 s |
| | 8 | 27.0 s | 8.95 s | 7.71 s |
| 10 MB, packed | 8 | 0.50 s | 0.64 s | 0.65 s |
| 10 MB, loose | 8 | 3.93 s | 2.17 s | 2.11 s |

The 10 MB have few deltas, and nothing is gained there. With eight threads the push of the packed 133 MB needed 57 MB of memory of
its own instead of 42.

`git_pack_resolve__started` and `git_pack_resolve__threads_to_be_had` are for tests.

Test: `cargo test -p sgd_core --test native_pack_threads -- a_push a_cancel_of_a_push`.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -2478,6 +2478,9 @@
 	if (!git_repository__configmap_lookup(&t, pb->repo, GIT_CONFIGMAP_FSYNCOBJECTFILES) && t)
 		git_indexer__set_fsync(indexer, 1);
 
+	/* Simple Git Desktop: as for a fetch */
+	git_indexer__use_settings(indexer, pb->odb);
+
 	ctx.indexer = indexer;
 	ctx.stats = &stats;
 
--- a/libgit2/src/libgit2/odb_pack.c
+++ b/libgit2/src/libgit2/odb_pack.c
@@ -800,6 +800,11 @@
 	return bytes < 0 ? 0 : (size_t)min((uint64_t)bytes, (uint64_t)SIZE_MAX);
 }
 
+void git_indexer__use_settings(git_indexer *idx, git_odb *odb)
+{
+	git_indexer__set_threads(idx, resolve_threads(odb), resolve_keep_most(odb));
+}
+
 static int pack_backend__writepack(struct git_odb_writepack **out,
 	git_odb_backend *_backend,
         git_odb *odb,
@@ -836,7 +841,7 @@
 
 	git_indexer__set_promisor(writepack->indexer, odb->promisor);
 	git_indexer__set_outside(writepack->indexer, odb->outside);
-	git_indexer__set_threads(writepack->indexer, resolve_threads(odb), resolve_keep_most(odb));
+	git_indexer__use_settings(writepack->indexer, odb);
 
 	writepack->parent.backend = _backend;
 	writepack->parent.append = pack_backend__writepack_append;
--- a/libgit2/src/libgit2/indexer.h
+++ b/libgit2/src/libgit2/indexer.h
@@ -16,4 +16,7 @@
 extern void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside);
 extern void git_indexer__set_threads(git_indexer *idx, unsigned int threads, size_t keep_most);
 
+/* The same, with what `pack.threads` and `core.deltaBaseCacheLimit` of the repository say (odb_pack.c) */
+extern void git_indexer__use_settings(git_indexer *idx, git_odb *odb);
+
 #endif
--- a/libgit2/src/libgit2/pack_resolve.c
+++ b/libgit2/src/libgit2/pack_resolve.c
@@ -42,6 +42,9 @@
 
 /* Deltas that were unpacked here (for tests, like p_fsync__cnt) */
 size_t git_pack_resolve__count;
+/* Threads that were started for it, and how many can be from now on (for tests) */
+size_t git_pack_resolve__started;
+int git_pack_resolve__threads_to_be_had = INT_MAX;
 
 struct on_offset {
 	off64_t base;
@@ -909,11 +912,13 @@
 	git_mutex_lock(&resolve->lock);
 	for (i = 0; i < count; i++) {
 		if (!worker_init(&workers[i], resolve) ||
+		    i >= (unsigned int)git_pack_resolve__threads_to_be_had ||
 		    git_thread_create(&threads[started], work, &workers[i]) != 0)
 			break;
 		started++;
 	}
 	resolve->workers = started;
+	git_pack_resolve__started += started;
 	git_mutex_unlock(&resolve->lock);
 
 	if (started)
```

### 83. pack-objects.c and pack-objects.h (what lies whole in a pack stays whole beside a delta that is made anew)

A delta whose base does not go out cannot be copied (patch 31); it is made anew, and a new base is looked for among its
neighbours. Such an object counted as "in no pack", so its neighbours that lie whole in that same pack were compared with it as
well, to become deltas of it. Whoever made the pack has looked for deltas between its objects already. An object now remembers
its pack also when it is made anew (`remade`), and one that goes out whole is not compared with anything of its own pack.

What is still compared, both with one thread and with several:

| the one that would become a delta | its possible base | compared |
|---|---|---|
| made anew | anything of its kind | yes, as before |
| whole in a pack | in the same pack, copied | no, as before (patch 31) |
| whole in a pack | in the same pack, made anew | **no longer** |
| whole in a pack | in another pack, or loose | yes, as before |
| loose | anything of its kind | yes, as before |

Why an object lies whole there does not count, also when it is only because it was the largest or the first of its kind.

Git 2.56.1 does the same: the test makes a pack with such a pair in both orders of the paths and of the sizes, with the whole one
in the same pack, in another one and loose, and every object of the pushed pack has the base that it has with Git.

A whole push to an empty folder, packed, medians of 7 rounds in turns, server under load (12 to 18). `real` is a real history:
9,700 of its 23,244 objects go, and about 140 of them have to be made anew.

| | threads | Git 2.56.1 | before this patch | now | pack: Git, before, now |
|---|---|---|---|---|---|
| `real`, 11 MB | 1 | 0.80 s | 1.26 s | 1.09 s | 11,006,631, 11,129,532, 11,130,030 |
| | 8 | 0.73 s | 0.89 s | 0.83 s | the same |
| 10 MB | 1 | 0.59 s | 0.68 s | 0.69 s | 9,629,791, 9,629,826, 9,629,826 |
| 133 MB | 1 | 4.91 s | 6.96 s | 7.04 s | 135,690,968, 135,737,498, 135,737,498 |

Nothing has to be made anew in the 10 and the 133 MB. 50 pushes after each other from `real` into one folder: the same objects in
each push, and the packs together 0.1 % larger (21,706,964 bytes instead of 21,684,190).

Test: `cargo test -p sgd_core --test native_pack_reuse -- what_lies_whole`.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -1498,10 +1498,12 @@
 	*ret = 0;
 
 	/*
-	 * Simple Git Desktop: one pack has both, and at least the target whole.
-	 * Whoever made it has looked for deltas between its objects.
+	 * Simple Git Desktop: one pack has both, and the target goes out whole
+	 * as it lies there, also when the source has to be made anew. Whoever
+	 * made the pack has looked for deltas between its objects.
 	 */
-	if (trg_object->pack && trg_object->pack == src_object->pack)
+	if (trg_object->pack && trg_object->pack == src_object->pack &&
+	    !trg_object->remade)
 		return 0;
 
 	/* Let's not bust the allowed depth. */
@@ -2075,6 +2077,7 @@
 			po->delta = NULL;
 
 		po->copy = 0;
+		po->remade = 0;
 		po->pack = NULL;
 
 		if (git_odb__find_packed(&e, pb->odb, &po->id) < 0)
@@ -2245,7 +2248,7 @@
 		if (po && po->recursing) {
 			last->delta = NULL;
 			last->copy = 0;
-			last->pack = NULL;
+			last->remade = 1;
 		}
 
 		for (po = first; po && po->recursing; po = po->delta) {
@@ -2279,11 +2282,8 @@
 		from = i + 1;
 	}
 
-	/* What isn't copied counts as in no pack. */
-	for (i = 0; i < len; i++) {
-		if (!list[i]->copy)
-			list[i]->pack = NULL;
-	}
+	for (i = 0; i < len; i++)
+		list[i]->remade = !list[i]->copy;
 
 	break_circles(pb);
 	git_error_clear();
--- a/libgit2/src/libgit2/pack-objects.h
+++ b/libgit2/src/libgit2/pack-objects.h
@@ -49,12 +49,14 @@
 	 * Simple Git Desktop: where a pack has it (README.md, patch 31): the
 	 * whole entry, its compressed bytes (`pack_data`) and its CRC-32. With
 	 * `copy` it goes out as it stands there, `delta` being its base there.
+	 * `remade`: it can't, for its base there doesn't go (patch 83).
 	 */
 	struct git_pack_file *pack;
 	off64_t pack_offset, pack_data, pack_end;
 	uint32_t pack_crc;
 
 	unsigned int copy:1,
+	             remade:1,
 	             written:1,
 	             recursing:1,
 	             tagged:1,
```

### 85. pack-objects.c (what the other side has from the parents of the pushed commits is not sent again)

A push, and a fetch or clone from a folder, left out only what is in the tips of the other side's branches. A branch that started
from an older commit brought that commit's files again, though the other side has them. Now the trees of a pushed commit's parents
count as known as well, when such a parent is hidden: that is, when it can be reached from a tip that the other side named (the
remote's references for a push, the receiver's own for a fetch from a folder). An object that merely exists somewhere never counts.
All commits are walked first, for the walk forgets at its end which ones were hidden; they are inserted in the same order as before.

The content of still older commits goes again, as with Git. A parent that is missing here or cannot be read (a partial clone, a
damaged object) stops nothing: more is sent then.

50 pushes after each other from a real history into one folder:

| | objects | the 49 later packs together | time of these, one thread |
|---|---|---|---|
| Git 2.56.1 | 11,037 | 9.98 MB | 3.8 s |
| Git with `--no-thin` | 9,705 | 8.48 MB | 3.8 s |
| before this patch | 11,833 | 13.91 MB | 4.7 s |
| now | 9,704 | 8.46 MB | 3.0 s |

Git's own number depends on `pack.useSparse`: with its full listing the objects are the same as these in each of the 50 pushes.
(Git's packs without `--no-thin` were counted as they lie in the folder, with the bases that the receiving side adds.)

What it costs, one small commit among 100,000 files in 1,000 folders, a push to a folder (Git, before, now): on the tip 0.092, 0.096
and 0.097 s; on a branch from an older commit, all folders changed since, 0.088, 0.165 and 0.169 s; with 20 such branches merged
0.197, 0.350 and 0.260 s.

A receiver that is a partial clone gets the commit without the files that it left out itself, as with Git: `git fsck` accepts that
where it left out files (`blob:none`).

Test: `cargo test -p sgd_core --test native_shallow -- a_push_sends` compares what goes with Git's push, over a folder, `file://`
and http; `trees_that_come_again` in `native_pack_reuse` compares the lists.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -2771,6 +2771,36 @@
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: the other side has the parents of the pushed commits that
+ * are hidden, with all their files (README.md, patch 85). That one is missing on
+ * this side, or can't be read, only means that more is sent.
+ */
+static int mark_parents_uninteresting(git_packbuilder *pb, git_revwalk *walk, const git_oid *id)
+{
+	git_commit_list_node *node = git_revwalk__commit_lookup(walk, id);
+	git_commit *parent;
+	uint16_t i;
+	int error;
+
+	GIT_ERROR_CHECK_ALLOC(node);
+
+	for (i = 0; i < node->out_degree; i++) {
+		if (!node->parents[i]->uninteresting)
+			continue;
+
+		if ((error = git_commit_lookup(&parent, pb->repo, &node->parents[i]->oid)) == 0) {
+			error = mark_tree_uninteresting(pb, git_commit_tree_id(parent));
+			git_commit_free(parent);
+		}
+
+		if (error < 0)
+			git_error_clear();
+	}
+
+	return 0;
+}
+
 static int pack_objects_insert_tree(git_packbuilder *pb, const git_oid *id)
 {
 	struct walk_object *obj;
@@ -2845,6 +2875,9 @@
 	int error;
 	git_oid id;
 	struct walk_object *obj;
+	git_array_t(struct walk_object *) commits = GIT_ARRAY_INIT;
+	struct walk_object **commit;
+	size_t i;
 
 	GIT_ASSERT_ARG(pb);
 	GIT_ASSERT_ARG(walk);
@@ -2853,27 +2886,39 @@
 		return error;
 
 	/*
-	 * TODO: git marks the parents of the edges
-	 * uninteresting. This may provide a speed advantage, but does
-	 * seem to assume the remote does not have a single-commit
-	 * history on the other end.
+	 * Simple Git Desktop: all commits first, for what the other side has must
+	 * be known before the first tree. (At its end the walk forgets what is hidden.)
 	 */
-
-	/* walk down each tree up to the blobs and insert them, stopping when uninteresting */
 	while ((error = git_revwalk_next(&id, walk)) == 0) {
-		if ((error = retrieve_object(&obj, pb, &id)) < 0)
-			return error;
+		if ((commits.size % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
+			goto done;
 
-		if (obj->seen || obj->uninteresting)
-			continue;
+		if ((error = mark_parents_uninteresting(pb, walk, &id)) < 0 ||
+		    (error = retrieve_object(&obj, pb, &id)) < 0)
+			goto done;
 
-		if ((error = pack_objects_insert_commit(pb, obj)) < 0)
-			return error;
+		if ((commit = git_array_alloc(commits)) == NULL) {
+			error = -1;
+			goto done;
+		}
+		*commit = obj;
 	}
 
-	if (error == GIT_ITEROVER)
-		error = 0;
+	if (error != GIT_ITEROVER)
+		goto done;
+
+	error = 0;
+
+	/* walk down each tree up to the blobs and insert them, stopping when uninteresting */
+	for (i = 0; !error && i < commits.size; i++) {
+		obj = commits.ptr[i];
+
+		if (!obj->seen && !obj->uninteresting)
+			error = pack_objects_insert_commit(pb, obj);
+	}
 
+done:
+	git_array_clear(commits);
 	return error;
 }
 
```

### 89. A cancel ends the work on a large object (interrupt.c, zstream.c, hash.c, delta.c, odb.c, pack.c, pack-objects.c)

While a pack is made a cancel was looked for between two objects only. Reading, comparing or compressing one large object went on
to its end, and the threads of patch 31 were waited for as well. How long a push to a folder went on after the cancel, the longest of
7 to 11 moments, with 1 or 8 threads:

| | before | now |
|---|---|---|
| 6 files of 25 MB that have nothing in common | 2.7 s | 19 ms |
| one file of 133 MB | 1.0 s | 57 ms |
| two similar files of 133 MB | 3.6 s | 116 ms |

`git_interrupt__begin` and `git_interrupt__end` stand around the reading, comparing and compressing of a pack's objects. Between
them unpacking, hashing, compressing, the index for the comparison and the comparison itself ask about every 256 KB whether to go on.
It belongs to the thread: whoever reads the same objects at the same time on another thread is not stopped, and everything outside
of these two calls does its work in one go as before. The thread that began the push asks for the cancel, as before; the others look at
the flag `stopped`, and wake that thread every 50 ms, for it may be waiting for one of them.

- Work that was stopped ends with GIT_EUSER. In the comparison that isn't "no delta": the search ends instead of going on with a
  larger pack.
- An object that was read halfway is freed and never comes into a cache, and it doesn't count as damaged.
- Two leaks are closed that a stop would have made more frequent: the base of a delta that could not be read, when it was too large for the
  cache, and the deltas that were found before the search was stopped.
- What was made by a thread is written in pieces of 1 MB, with a look for a cancel between them.
- The writing thread looks with the lock held whether an entry is made by another thread (it did without, which ThreadSanitizer reports).

The packs are the same, byte for byte. The questions stand outside of the innermost loops of the comparison: inside, 25 similar files of
4 MB took 10 % longer.

Test: `cargo test -p sgd_core --test native_pack_reuse -- a_cancel_ends_the_work_on_a_large_object`. Its limit is a quarter of the time
of the same push without a cancel. Another thread reads the two files meanwhile. Without this
patch the test fails.

```diff
--- /dev/null
+++ b/libgit2/src/util/interrupt.h
@@ -0,0 +1,39 @@
+/*
+ * Copyright (C) the libgit2 contributors. All rights reserved.
+ *
+ * This file is part of libgit2, distributed under the GNU GPL v2 with
+ * a Linking Exception. For full terms see the included COPYING file.
+ */
+#ifndef INCLUDE_interrupt_h__
+#define INCLUDE_interrupt_h__
+
+#include "git2_util.h"
+
+/*
+ * Simple Git Desktop: long work on one large object (unpacking, hashing,
+ * compressing, comparing) that can be stopped halfway; see README.md, patch 89.
+ *
+ * It belongs to the thread that began it, and ends with git_interrupt__end:
+ * what other threads do at the same time goes on, and so does everything that
+ * was not begun with it.
+ */
+typedef struct git_interrupt {
+	int (*ask)(void *payload); /* less than 0 stops the work; sets the error */
+	void *payload;
+	size_t done; /* bytes since it was asked */
+	int error; /* once stopped it stays so: nobody goes on with half an object */
+	struct git_interrupt *outer;
+} git_interrupt;
+
+#define GIT_INTERRUPT_EVERY (256 * 1024) /* bytes */
+
+extern void git_interrupt__begin(git_interrupt *interrupt, int (*ask)(void *payload), void *payload);
+extern void git_interrupt__end(git_interrupt *interrupt);
+
+/* Can the work of this thread be stopped? */
+extern bool git_interrupt__asks(void);
+
+/* After work on so many bytes: 0, or the error that the work ends with. */
+extern int git_interrupt__check(size_t bytes);
+
+#endif
--- /dev/null
+++ b/libgit2/src/util/interrupt.c
@@ -0,0 +1,53 @@
+/*
+ * Copyright (C) the libgit2 contributors. All rights reserved.
+ *
+ * This file is part of libgit2, distributed under the GNU GPL v2 with
+ * a Linking Exception. For full terms see the included COPYING file.
+ */
+
+#include "interrupt.h"
+
+#if defined(_MSC_VER)
+static __declspec(thread) git_interrupt *current;
+#else
+static __thread git_interrupt *current;
+#endif
+
+void git_interrupt__begin(git_interrupt *interrupt, int (*ask)(void *payload), void *payload)
+{
+	interrupt->ask = ask;
+	interrupt->payload = payload;
+	interrupt->done = 0;
+	interrupt->error = 0;
+	interrupt->outer = current;
+	current = interrupt;
+}
+
+void git_interrupt__end(git_interrupt *interrupt)
+{
+	current = interrupt->outer;
+}
+
+bool git_interrupt__asks(void)
+{
+	return current != NULL;
+}
+
+int git_interrupt__check(size_t bytes)
+{
+	git_interrupt *now = current;
+
+	if (!now)
+		return 0;
+
+	/* (asked again when it has stopped, for the error text) */
+	if (!now->error && (now->done += bytes) < GIT_INTERRUPT_EVERY)
+		return 0;
+
+	now->done = 0;
+
+	if (now->ask(now->payload) < 0)
+		now->error = GIT_EUSER;
+
+	return now->error;
+}
--- a/libgit2/src/util/zstream.c
+++ b/libgit2/src/util/zstream.c
@@ -9,11 +9,16 @@
 
 #include <zlib.h>
 
+#include "interrupt.h"
 #include "str.h"
 
 #define ZSTREAM_BUFFER_SIZE (1024 * 1024)
 #define ZSTREAM_BUFFER_MIN_EXTRA 8
 
+/* Simple Git Desktop: the output between two looks at a cancel; what is compressed can be much more */
+#define INFLATE_AT_ONCE GIT_INTERRUPT_EVERY
+#define DEFLATE_AT_ONCE (16 * 1024)
+
 GIT_INLINE(int) zstream_seterr(git_zstream *zs)
 {
 	switch (zs->zerr) {
@@ -96,6 +101,13 @@
 	void *out, size_t *out_len, git_zstream *zstream)
 {
 	size_t in_queued, in_used, out_queued;
+	size_t room = *out_len;
+	int error;
+
+	/* Simple Git Desktop: in pieces when it can be stopped (README.md, patch 89) */
+	if (git_interrupt__asks())
+		room = min(room, zstream->type == GIT_ZSTREAM_INFLATE ?
+			(size_t)INFLATE_AT_ONCE : (size_t)DEFLATE_AT_ONCE);
 
 	/* set up input data */
 	zstream->z.next_in = (Bytef *)zstream->in;
@@ -112,9 +124,9 @@
 
 	/* set up output data */
 	zstream->z.next_out = out;
-	zstream->z.avail_out = (uInt)*out_len;
+	zstream->z.avail_out = (uInt)room;
 
-	if ((size_t)zstream->z.avail_out != *out_len)
+	if ((size_t)zstream->z.avail_out != room)
 		zstream->z.avail_out = UINT_MAX;
 	out_queued = (size_t)zstream->z.avail_out;
 
@@ -133,6 +145,9 @@
 
 	*out_len = (out_queued - zstream->z.avail_out);
 
+	if ((error = git_interrupt__check(max(in_used, *out_len))) < 0)
+		return error;
+
 	return 0;
 }
 
@@ -147,9 +162,10 @@
 
 	while (out_remain > 0 && zstream->zerr != Z_STREAM_END) {
 		size_t out_written = out_remain;
+		int error;
 
-		if (git_zstream_get_output_chunk(out, &out_written, zstream) < 0)
-			return -1;
+		if ((error = git_zstream_get_output_chunk(out, &out_written, zstream)) < 0)
+			return error;
 
 		/*
 		 * with output space still available, a Z_BUF_ERROR that wrote
--- a/libgit2/src/util/hash.c
+++ b/libgit2/src/util/hash.c
@@ -6,6 +6,7 @@
  */
 
 #include "hash.h"
+#include "interrupt.h"
 
 int git_hash_global_init(void)
 {
@@ -73,7 +74,7 @@
 	return -1;
 }
 
-int git_hash_update(git_hash_ctx *ctx, const void *data, size_t len)
+static int hash_update(git_hash_ctx *ctx, const void *data, size_t len)
 {
 	switch (ctx->algorithm) {
 	case GIT_HASH_ALGORITHM_SHA1:
@@ -90,6 +91,24 @@
 	return -1;
 }
 
+int git_hash_update(git_hash_ctx *ctx, const void *data, size_t len)
+{
+	const unsigned char *bytes = data;
+	int error;
+
+	/* Simple Git Desktop: in pieces when it can be stopped (README.md, patch 89) */
+	while (len > GIT_INTERRUPT_EVERY && git_interrupt__asks()) {
+		if ((error = hash_update(ctx, bytes, GIT_INTERRUPT_EVERY)) < 0 ||
+		    (error = git_interrupt__check(GIT_INTERRUPT_EVERY)) < 0)
+			return error;
+
+		bytes += GIT_INTERRUPT_EVERY;
+		len -= GIT_INTERRUPT_EVERY;
+	}
+
+	return hash_update(ctx, bytes, len);
+}
+
 int git_hash_final(unsigned char *out, git_hash_ctx *ctx)
 {
 	switch (ctx->algorithm) {
--- a/libgit2/src/libgit2/delta.c
+++ b/libgit2/src/libgit2/delta.c
@@ -6,6 +6,7 @@
  */
 
 #include "delta.h"
+#include "interrupt.h"
 
 /* maximum hash entry list for the same hash bucket */
 #define HASH_LIMIT 64
@@ -153,6 +154,8 @@
 	struct index_entry *entry, **hash;
 	void *mem;
 	unsigned long memsize;
+	const unsigned char *look_at;
+	int error;
 
 	*out = NULL;
 
@@ -199,9 +202,14 @@
 
 	/* then populate the index */
 	prev_val = ~0;
-	for (data = buffer + entries * RABIN_WINDOW - RABIN_WINDOW;
-	     data >= buffer;
-	     data -= RABIN_WINDOW) {
+	data = buffer + entries * RABIN_WINDOW - RABIN_WINDOW;
+
+	/* Simple Git Desktop: in parts, for it can be stopped (README.md, patch 89) */
+next_part:
+	look_at = (git_interrupt__asks() && data - buffer > GIT_INTERRUPT_EVERY) ?
+		data - GIT_INTERRUPT_EVERY : buffer;
+
+	for (; data >= look_at; data -= RABIN_WINDOW) {
 		unsigned int val = 0;
 		for (i = 1; i <= RABIN_WINDOW; i++)
 			val = ((val << 8) | data[i]) ^ T[val >> RABIN_SHIFT];
@@ -219,6 +227,16 @@
 		}
 	}
 
+	if (look_at > buffer) {
+		if ((error = git_interrupt__check(GIT_INTERRUPT_EVERY)) < 0) {
+			git__free(hash_count);
+			git__free(index);
+			return error;
+		}
+
+		goto next_part;
+	}
+
 	/*
 	 * Determine a limit on the number of entries in the same hash
 	 * bucket.  This guard us against patological data sets causing
@@ -269,6 +287,8 @@
  */
 #define MAX_OP_SIZE	(5 + 5 + 1 + RABIN_WINDOW + 7)
 
+#define LOOK_EVERY (64 * 1024)
+
 int git_delta_create_from_index(
 	void **out,
 	size_t *out_len,
@@ -279,8 +299,9 @@
 {
 	unsigned int i, bufpos, bufsize, moff, msize, val;
 	int inscnt;
-	const unsigned char *ref_data, *ref_top, *data, *top;
+	const unsigned char *ref_data, *ref_top, *data, *top, *look_at;
 	unsigned char *buf;
+	int error;
 
 	*out = NULL;
 	*out_len = 0;
@@ -322,6 +343,7 @@
 	ref_top = ref_data + index->src_size;
 	data = trg_buf;
 	top = (const unsigned char *) trg_buf + trg_size;
+	look_at = top;
 
 	bufpos++;
 	val = 0;
@@ -333,7 +355,13 @@
 
 	moff = 0;
 	msize = 0;
-	while (data < top) {
+
+	/* Simple Git Desktop: in parts, for it can be stopped (README.md, patch 89); a slow comparison takes 10 ms for one */
+next_part:
+	if (git_interrupt__asks())
+		look_at = (size_t)(top - data) > LOOK_EVERY ? data + LOOK_EVERY : top;
+
+	while (data < look_at) {
 		if (msize < 4096) {
 			struct index_entry *entry;
 			val ^= U[data[-RABIN_WINDOW]];
@@ -434,7 +462,7 @@
 			if (max_size && bufsize >= max_size)
 				bufsize = (unsigned int)(max_size + MAX_OP_SIZE + 1);
 			if (max_size && bufpos > max_size)
-				break;
+				goto done;
 			buf = git__realloc(buf, bufsize);
 			if (!buf) {
 				git__free(tmp);
@@ -443,6 +471,16 @@
 		}
 	}
 
+	if (data < top) {
+		if ((error = git_interrupt__check(GIT_INTERRUPT_EVERY)) < 0) {
+			git__free(buf);
+			return error;
+		}
+
+		goto next_part;
+	}
+
+done:
 	if (inscnt)
 		buf[bufpos - inscnt - 1] = inscnt;
 
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -6,6 +6,7 @@
  */
 
 #include "odb.h"
+#include "interrupt.h"
 
 #include <zlib.h>
 #include "git2/object.h"
@@ -1087,13 +1088,14 @@
 	git_odb_object *object;
 	bool found = false;
 	size_t i;
+	int stopped = 0;
 
 	if (git_mutex_lock(&db->lock) < 0) {
 		git_error_set(GIT_ERROR_ODB, "failed to acquire the odb lock");
 		return -1;
 	}
 
-	for (i = 0; i < db->backends.length && !found; ++i) {
+	for (i = 0; i < db->backends.length && !found && !stopped; ++i) {
 		backend_internal *internal = git_vector_get(&db->backends, i);
 		git_odb_backend *b = internal->backend;
 		size_t nth = 0;
@@ -1106,15 +1108,22 @@
 				break;
 
 			found = !error && is_the_object(db, &raw, id);
+
+			/* (stopped halfway is not damaged) */
+			if (!found && (stopped = git_interrupt__check(0)) < 0)
+				break;
 		}
 
-		if (!found && error == GIT_PASSTHROUGH && b->read &&
+		if (!found && !stopped && error == GIT_PASSTHROUGH && b->read &&
 		    b->read(&raw.data, &raw.len, &raw.type, b, id) == 0)
 			found = is_the_object(db, &raw, id);
 	}
 
 	git_mutex_unlock(&db->lock);
 
+	if (!found && (stopped || (stopped = git_interrupt__check(0)) < 0))
+		return stopped;
+
 	if (!found) {
 		git_error_set(GIT_ERROR_ODB, "object %s is damaged, and there is no good copy of it",
 			git_oid_tostr_s(id));
--- a/libgit2/src/libgit2/pack.c
+++ b/libgit2/src/libgit2/pack.c
@@ -858,7 +858,9 @@
 		git_mwindow_close(&w_curs);
 
 		if (error < 0) {
-			/* We have transferred ownership of the data to the cache. */
+			/* We have transferred ownership of the data to the cache, unless it had no room. */
+			if (free_base)
+				git__free(obj->data);
 			obj->data = NULL;
 			break;
 		}
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -6,6 +6,7 @@
  */
 
 #include "pack-objects.h"
+#include "interrupt.h"
 
 #include <zlib.h>
 
@@ -243,6 +244,23 @@
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: work on a large object stops halfway (README.md, patch
+ * 89). The thread that began asks for a cancel, the others look at `stopped`
+ * and wake it, for it may be waiting for them.
+ */
+static int ask_for_cancel(void *payload)
+{
+	GIT_UNUSED(payload);
+	return git_server_wait__check(0, 0);
+}
+
+#ifdef GIT_THREADS
+static int ask_the_one_who_began(void *payload);
+#else
+# define ask_the_one_who_began ask_for_cancel
+#endif
+
 /* Simple Git Desktop: all of `data` at once, in memory that is the caller's */
 static int deflate_all(unsigned char **out, size_t *out_len, git_zstream *zstream, const void *data, size_t size)
 {
@@ -492,8 +510,11 @@
 		git_odb_object_data(trg), git_odb_object_size(trg),
 		0);
 
-	if (error < 0 && error != GIT_EBUFS)
-		goto on_error;
+	if (error < 0 && error != GIT_EBUFS) {
+		git_odb_object_free(src);
+		git_odb_object_free(trg);
+		return error;
+	}
 
 	if (error == GIT_EBUFS || delta_size != po->delta_size) {
 		git_error_set(GIT_ERROR_INVALID, "delta size changed");
@@ -699,12 +720,24 @@
 	int (*write_cb)(void *buf, size_t size, void *cb_data),
 	void *cb_data)
 {
+	const unsigned char *bytes = data;
 	int error;
 
-	if ((error = write_cb((void *)data, len, cb_data)) < 0)
+	/* Simple Git Desktop: a large one in pieces, with a look for a cancel between them */
+	while (len > COMPRESS_BUFLEN) {
+		if ((error = write_cb((void *)bytes, COMPRESS_BUFLEN, cb_data)) < 0 ||
+		    (error = git_hash_update(&pb->ctx, bytes, COMPRESS_BUFLEN)) < 0 ||
+		    (error = git_server_wait__check(0, 0)) < 0)
+			return error;
+
+		bytes += COMPRESS_BUFLEN;
+		len -= COMPRESS_BUFLEN;
+	}
+
+	if ((error = write_cb((void *)bytes, len, cb_data)) < 0)
 		return error;
 
-	return git_hash_update(&pb->ctx, data, len);
+	return git_hash_update(&pb->ctx, bytes, len);
 }
 
 static int write_object(
@@ -720,6 +753,7 @@
 	void *data = NULL;
 	size_t hdr_len, zbuf_len = COMPRESS_BUFLEN, data_len;
 	bool copied, damaged = false;
+	git_interrupt interrupt;
 	int error;
 
 	/* Simple Git Desktop: a push or fetch that was cancelled doesn't go on with the next object */
@@ -744,8 +778,13 @@
 	if (made) {
 		data_len = made->size;
 		type = made->type;
-	} else if ((error = read_entry(&data, &data_len, &type, &obj, pb, po, damaged)) < 0) {
-		return error;
+	} else {
+		git_interrupt__begin(&interrupt, ask_for_cancel, NULL);
+		error = read_entry(&data, &data_len, &type, &obj, pb, po, damaged);
+		git_interrupt__end(&interrupt);
+
+		if (error < 0)
+			return error;
 	}
 
 	/* Write header */
@@ -774,7 +813,11 @@
 			goto done;
 
 		while (!git_zstream_done(&pb->zstream)) {
-			if ((error = git_zstream_get_output(zbuf, &zbuf_len, &pb->zstream)) < 0 ||
+			git_interrupt__begin(&interrupt, ask_for_cancel, NULL);
+			error = git_zstream_get_output(zbuf, &zbuf_len, &pb->zstream);
+			git_interrupt__end(&interrupt);
+
+			if (error < 0 ||
 			    (error = write_and_hash(pb, zbuf, zbuf_len, write_cb, cb_data)) < 0)
 				goto done;
 
@@ -1088,6 +1131,23 @@
 	}
 }
 
+static int ask_the_one_who_began(void *payload)
+{
+	git_packbuilder *pb = payload;
+
+	if (git_atomic32_get(&pb->stopped)) {
+		git_error_set(GIT_ERROR_NET, "the work on the pack was stopped");
+		return GIT_EUSER;
+	}
+
+	if (git_packbuilder__progress_lock(pb) == 0) {
+		wake_to_look(pb);
+		git_packbuilder__progress_unlock(pb);
+	}
+
+	return 0;
+}
+
 /* Entries that are made while others are written */
 #define MAKE_AT_ONCE (32 * 1024 * 1024) /* what they may have before it is compressed */
 #define MAKE_LARGEST MAKE_AT_ONCE /* a larger one is compressed in pieces by the one who writes */
@@ -1137,6 +1197,7 @@
 	struct makers *makers = arg;
 	git_packbuilder *pb = makers->pb;
 	git_zstream zstream = GIT_ZSTREAM_INIT;
+	git_interrupt interrupt;
 	int no_zstream = init_deflate(&zstream, pb);
 
 	if (git_packbuilder__progress_lock(pb) != 0)
@@ -1165,7 +1226,9 @@
 		git_cond_signal(&makers->room);
 		git_packbuilder__progress_unlock(pb);
 
+		git_interrupt__begin(&interrupt, ask_the_one_who_began, pb);
 		made.error = no_zstream ? -1 : make_entry(&made, pb, makers->order[i], &zstream);
+		git_interrupt__end(&interrupt);
 
 		if (made.error < 0)
 			git_error_save(&made.why);
@@ -1272,11 +1335,16 @@
 
 	*out = NULL;
 
-	if (!made || !made->wanted)
+	if (!made)
 		return 0;
 
 	GIT_ASSERT(git_packbuilder__progress_lock(pb) == 0);
 
+	if (!made->wanted) {
+		git_packbuilder__progress_unlock(pb);
+		return 0;
+	}
+
 	while (!made->done) {
 		git_cond_wait(&pb->progress_cond, &pb->progress_mutex);
 		git_packbuilder__progress_unlock(pb);
@@ -1488,6 +1556,7 @@
 	size_t trg_size, src_size, delta_size, sizediff, max_size, sz;
 	size_t ref_depth;
 	void *delta_buf;
+	int delta_error;
 
 	/* Don't bother doing diffs between different types */
 	if (trg_object->type != src_object->type) {
@@ -1580,15 +1649,21 @@
 		*mem_usage += sz;
 	}
 	if (!src->index) {
-		if (git_delta_index_init(&src->index, src->data, src_size) < 0)
+		int error = git_delta_index_init(&src->index, src->data, src_size);
+
+		/* Simple Git Desktop: stopped, which doesn't mean that there is no delta */
+		if (error == GIT_EUSER)
+			return error;
+		if (error < 0)
 			return 0; /* suboptimal pack - out of memory */
 
 		*mem_usage += git_delta_index_size(src->index);
 	}
 
-	if (git_delta_create_from_index(&delta_buf, &delta_size, src->index, trg->data, trg_size,
-		max_size) < 0)
-		return 0;
+	delta_error = git_delta_create_from_index(&delta_buf, &delta_size, src->index, trg->data, trg_size,
+		max_size);
+	if (delta_error < 0)
+		return delta_error == GIT_EUSER ? delta_error : 0;
 
 	if (trg_object->delta) {
 		/* Prefer only shallower same-sized deltas. */
@@ -1706,6 +1781,7 @@
 	struct unpacked *array;
 	size_t idx = 0, count = 0;
 	size_t mem_usage = 0;
+	git_interrupt interrupt;
 	size_t i;
 	int error = -1;
 
@@ -1786,7 +1862,11 @@
 					(git_atomic32_get(&pb->stopped) ? GIT_EUSER : 0)) < 0)
 				goto on_error;
 
-			if ((error = try_delta(pb, n, m, max_depth, &mem_usage, &ret)) < 0)
+			git_interrupt__begin(&interrupt, is_alone ? ask_for_cancel : ask_the_one_who_began, pb);
+			error = try_delta(pb, n, m, max_depth, &mem_usage, &ret);
+			git_interrupt__end(&interrupt);
+
+			if (error < 0)
 				goto on_error;
 			if (ret < 0)
 				break;
@@ -1811,7 +1891,11 @@
 		if (po->delta_data) {
 			unsigned char *z_delta = NULL;
 
-			if ((error = deflate_all(&z_delta, &po->z_delta_size, &zstream, po->delta_data, po->delta_size)) < 0)
+			git_interrupt__begin(&interrupt, is_alone ? ask_for_cancel : ask_the_one_who_began, pb);
+			error = deflate_all(&z_delta, &po->z_delta_size, &zstream, po->delta_data, po->delta_size);
+			git_interrupt__end(&interrupt);
+
+			if (error < 0)
 				goto on_error;
 
 			git__free(po->delta_data);
@@ -2935,6 +3019,8 @@
 
 void git_packbuilder_free(git_packbuilder *pb)
 {
+	size_t i;
+
 	if (pb == NULL)
 		return;
 
@@ -2951,6 +3037,10 @@
 
 	git_packbuilder_pobjectmap_dispose(&pb->object_ix);
 
+	/* Simple Git Desktop: deltas that nobody wrote, when the search for them was stopped */
+	for (i = 0; pb->object_list && i < pb->nr_objects; i++)
+		git__free(pb->object_list[i].delta_data);
+
 	if (pb->object_list)
 		git__free(pb->object_list);
 
```

### 92. pack-objects.c (a push reads the folders that it changes, not all that the other side has)

Before anything was listed, every folder of all commits that the other side has was read, to mark its files as known: the time grew
with the repository and not with the push. Now the pushed trees are walked beside the known trees at the same path. A folder that
is the same in one of them is skipped unread; where it differs, that folder is read on both sides.

A file that was moved or copied from another folder isn't found that way. It has a name that no known tree has at its path. For each
such name up to 16 more known folders are read, those near the root first. So small repositories, and pushes that move many files,
are still read to the bottom, and the work follows the push. There is no setting and no time in it: the same push sends the same.

What isn't found goes again. It can't be the other way round: only an entry of a tree that the other side has is ever marked, and
only what is marked is left out. A known tree that is missing here or can't be read means that more is sent, too; it stopped the push before.

A push to a folder. "Before" and "now" are this patch alone; "with the check" has the look at the receiver's objects too that patch 84
leaves to the engine and that Git makes as well (measured again, Git 2.56.1 beside it):

| | Git | before | now | Git | with the check |
|---|---|---|---|---|---|
| 100,000 files, a commit on the tip | 0.075 s | 0.093 s | 0.007 s | 0.072 s | 0.010 s |
| a commit on a branch from an older commit, all folders changed since | 0.075 s | 0.167 s | 0.009 s | 0.074 s | 0.011 s |
| 20 such branches merged | 0.181 s | 0.249 s | 0.125 s | 0.174 s | 0.158 s |
| 1,000,000 files, a commit on the tip | 0.71 s | 1.14 s | 0.032 s | 0.72 s | 0.052 s |
| a commit on a branch from an older commit | 0.72 s | 1.96 s | 0.040 s | 0.73 s | 0.052 s |
| 20 such branches merged | 1.61 s | 2.86 s | 0.84 s | 1.65 s | 1.14 s |

The 50 pushes of patch 85 send the same 9,704 objects, 8.46 MB.

Test: `cargo test -p sgd_core --test native_pack_reuse -- what_is_left_out_is_there` pushes generated histories with files and folders
that are moved and copied, commits that are undone, and merges; `git fsck` finds all of it on the other side after each push.

```diff
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -7,6 +7,7 @@
 
 #include "pack-objects.h"
 #include "interrupt.h"
+#include "hashmap_str.h"
 
 #include <zlib.h>
 
@@ -50,7 +51,8 @@
 	unsigned int uninteresting:1,
 		seen:1,
 		is_tree:1, /* it was read as one */
-		is_added:1; /* as a blob */
+		is_added:1, /* as a blob */
+		was_read:1; /* a tree of the other side whose entries are marked */
 };
 
 #ifdef GIT_THREADS
@@ -406,8 +408,7 @@
 	return 0;
 }
 
-int git_packbuilder_insert(git_packbuilder *pb, const git_oid *oid,
-			   const char *name)
+static int insert_with_hash(git_packbuilder *pb, const git_oid *oid, unsigned int hash)
 {
 	git_pobject *po;
 	size_t newsize;
@@ -448,7 +449,7 @@
 
 	pb->nr_objects++;
 	git_oid_cpy(&po->id, oid);
-	po->hash = name_hash(name);
+	po->hash = hash;
 
 	if (git_packbuilder_pobjectmap_put(&pb->object_ix, &po->id, po) < 0) {
 		git_error_set_oom();
@@ -2713,6 +2714,12 @@
 	return 0;
 }
 
+int git_packbuilder_insert(git_packbuilder *pb, const git_oid *oid,
+			   const char *name)
+{
+	return insert_with_hash(pb, oid, name_hash(name));
+}
+
 static int retrieve_object(struct walk_object **out, git_packbuilder *pb, const git_oid *id)
 {
 	struct walk_object *obj;
@@ -2738,19 +2745,6 @@
 	return 0;
 }
 
-static int mark_blob_uninteresting(git_packbuilder *pb, const git_oid *id)
-{
-	int error;
-	struct walk_object *obj;
-
-	if ((error = retrieve_object(&obj, pb, id)) < 0)
-		return error;
-
-	obj->uninteresting = 1;
-
-	return 0;
-}
-
 /*
  * Simple Git Desktop: each tree is read once and dropped after it, so nothing is
  * kept in the caches (README.md, patch 66). `tree` is for release_tree only.
@@ -2788,118 +2782,230 @@
 	git_odb_object_free(tree->odb_obj);
 }
 
-static int mark_tree_uninteresting(git_packbuilder *pb, const git_oid *id)
-{
+/*
+ * Simple Git Desktop: what a push sends, without reading every folder of what
+ * the other side has (README.md, patch 92).
+ *
+ * Only an entry of a tree that the other side has is ever marked, and only
+ * what is marked is left out. So a folder that was not read, or could not be,
+ * means that more is sent than needed, and never less.
+ */
+struct known_folder {
+	git_array_t(struct walk_object *) known; /* the trees that the other side has at this path */
+	git_array_t(git_tree) trees; /* the same, as they were read */
+	unsigned int is_read:1;
+};
+
+struct candidate {
 	struct walk_object *obj;
-	git_tree tree;
-	int error;
-	size_t i;
+	unsigned int hash; /* of its name */
+	size_t end; /* what is in a tree ends before this one */
+};
 
-	if ((error = retrieve_object(&obj, pb, id)) < 0)
-		return error;
+struct listing {
+	git_packbuilder *pb;
+	git_hashmap_str folders;
+	git_pool paths;
+	git_str path;
+	git_array_t(struct candidate) found;
+	git_array_t(struct walk_object *) known; /* all known trees that were met, read or not */
+	size_t new_names; /* candidates of a name that no known tree has at that path */
+};
+
+/* For each new name so many known folders more are read: it may have been moved from there. */
+#define FOLDERS_FOR_A_NEW_NAME 16
 
-	if (obj->uninteresting)
+static int add_known_tree(struct listing *all, struct walk_object *obj)
+{
+	struct walk_object **at;
+
+	if (obj->uninteresting && obj->is_tree)
 		return 0;
 
 	obj->uninteresting = 1;
 	obj->is_tree = 1;
 
-	if ((error = read_tree(&tree, pb, id)) < 0)
-		return error;
+	at = git_array_alloc(all->known);
+	GIT_ERROR_CHECK_ALLOC(at);
+	*at = obj;
+	return 0;
+}
 
-	for (i = 0; !error && i < tree.entries.size; i++) {
-		const git_tree_entry *entry = git_array_get(tree.entries, i);
+static int mark_entries(struct listing *all, const git_tree *tree)
+{
+	struct walk_object *obj;
+	size_t i;
+	int error;
 
-		switch (git_tree_entry_type(entry)) {
-		case GIT_OBJECT_TREE:
-			error = mark_tree_uninteresting(pb, &entry->oid);
-			break;
-		case GIT_OBJECT_BLOB:
-			error = mark_blob_uninteresting(pb, &entry->oid);
-			break;
-		default:
-			/* it's a submodule or something unknown, we don't want it */
-			;
+	for (i = 0; i < tree->entries.size; i++) {
+		const git_tree_entry *entry = git_array_get(tree->entries, i);
+		git_object_t type = git_tree_entry_type(entry);
+
+		/* (a submodule, or something unknown: it is never sent) */
+		if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
+			continue;
+
+		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
+			return error;
+
+		if (type == GIT_OBJECT_TREE) {
+			if ((error = add_known_tree(all, obj)) < 0)
+				return error;
+		} else {
+			obj->uninteresting = 1;
 		}
 	}
 
-	release_tree(&tree);
-	return error;
+	return 0;
 }
 
-/*
- * Mark the edges of the graph uninteresting. Since we start from a
- * git_revwalk, the commits are already uninteresting, but we need to
- * mark the trees and blobs.
- */
-static int mark_edges_uninteresting(git_packbuilder *pb, git_commit_list *commits)
+/* `is_there` says whether it could be read; when not, more is sent. */
+static int read_known_tree(git_tree *out, bool *is_there, struct listing *all, struct walk_object *obj)
+{
+	int error = read_tree(out, all->pb, &obj->id);
+
+	*is_there = !error;
+
+	if (error == GIT_EUSER)
+		return error;
+
+	if (error < 0)
+		git_error_clear();
+	else if (!obj->was_read && (error = mark_entries(all, out)) < 0)
+		release_tree(out);
+
+	obj->was_read = 1;
+	return error < 0 && *is_there ? error : 0;
+}
+
+static struct known_folder *new_folder(struct listing *all, const char *path)
+{
+	struct known_folder *folder = git__calloc(1, sizeof(*folder));
+	char *key = folder ? git_pool_strdup(&all->paths, path) : NULL;
+
+	if (!key || git_hashmap_str_put(&all->folders, key, folder) < 0) {
+		git__free(folder);
+		return NULL;
+	}
+
+	return folder;
+}
+
+static int add_to_folder(struct known_folder *folder, struct walk_object *obj)
+{
+	struct walk_object **at;
+	size_t i;
+
+	for (i = 0; i < folder->known.size; i++) {
+		if (folder->known.ptr[i] == obj)
+			return 0;
+	}
+
+	at = git_array_alloc(folder->known);
+	GIT_ERROR_CHECK_ALLOC(at);
+	*at = obj;
+	return 0;
+}
+
+static int read_folder(struct listing *all, struct known_folder *folder)
 {
+	size_t i;
 	int error;
-	git_commit_list *list;
-	git_commit *commit;
 
-	for (list = commits; list; list = list->next) {
-		if (!list->item->uninteresting)
-			continue;
+	if (folder->is_read)
+		return 0;
 
-		if ((error = git_commit_lookup(&commit, pb->repo, &list->item->oid)) < 0)
-			return error;
+	folder->is_read = 1;
 
-		error = mark_tree_uninteresting(pb, git_commit_tree_id(commit));
-		git_commit_free(commit);
+	for (i = 0; i < folder->known.size; i++) {
+		git_tree tree, *at;
+		bool is_there;
 
-		if (error < 0)
+		if ((error = read_known_tree(&tree, &is_there, all, folder->known.ptr[i])) < 0)
 			return error;
+
+		if (!is_there)
+			continue;
+
+		if ((at = git_array_alloc(folder->trees)) == NULL) {
+			release_tree(&tree);
+			return -1;
+		}
+		*at = tree;
 	}
 
 	return 0;
 }
 
-/*
- * Simple Git Desktop: the other side has the parents of the pushed commits that
- * are hidden, with all their files (README.md, patch 85). That one is missing on
- * this side, or can't be read, only means that more is sent.
- */
-static int mark_parents_uninteresting(git_packbuilder *pb, git_revwalk *walk, const git_oid *id)
+/* The folder `name` in `parent`, which was read; `path` is that of the new one. */
+static int folder_in(struct known_folder **out, struct listing *all, struct known_folder *parent, const char *name)
 {
-	git_commit_list_node *node = git_revwalk__commit_lookup(walk, id);
-	git_commit *parent;
-	uint16_t i;
+	void *folder;
+	struct walk_object *obj;
+	size_t i;
 	int error;
 
-	GIT_ERROR_CHECK_ALLOC(node);
+	if (git_hashmap_str_get(&folder, &all->folders, git_str_cstr(&all->path)) == 0) {
+		*out = folder;
+		return 0;
+	}
 
-	for (i = 0; i < node->out_degree; i++) {
-		if (!node->parents[i]->uninteresting)
+	if ((*out = new_folder(all, git_str_cstr(&all->path))) == NULL)
+		return -1;
+
+	for (i = 0; i < parent->trees.size; i++) {
+		const git_tree_entry *entry = git_tree_entry_byname(&parent->trees.ptr[i], name);
+
+		if (!entry || git_tree_entry_type(entry) != GIT_OBJECT_TREE)
 			continue;
 
-		if ((error = git_commit_lookup(&parent, pb->repo, &node->parents[i]->oid)) == 0) {
-			error = mark_tree_uninteresting(pb, git_commit_tree_id(parent));
-			git_commit_free(parent);
-		}
+		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0 ||
+		    (error = add_to_folder(*out, obj)) < 0)
+			return error;
+	}
 
-		if (error < 0)
-			git_error_clear();
+	return 0;
+}
+
+static bool is_new_name(const struct known_folder *folder, const char *name)
+{
+	size_t i;
+
+	for (i = 0; i < folder->trees.size; i++) {
+		if (git_tree_entry_byname(&folder->trees.ptr[i], name))
+			return false;
 	}
 
+	return true;
+}
+
+static int add_candidate(struct listing *all, struct walk_object *obj, const char *name)
+{
+	struct candidate *found = git_array_alloc(all->found);
+
+	GIT_ERROR_CHECK_ALLOC(found);
+	found->obj = obj;
+	found->hash = name_hash(name);
+	found->end = all->found.size;
 	return 0;
 }
 
-static int pack_objects_insert_tree(git_packbuilder *pb, const git_oid *id)
+static int list_tree(struct listing *all, const git_oid *id, struct known_folder *folder)
 {
 	struct walk_object *obj;
+	struct known_folder *child;
 	git_tree tree;
-	size_t i;
+	size_t i, first, length;
 	int error;
 
-	if ((error = retrieve_object(&obj, pb, id)) < 0)
+	if ((error = retrieve_object(&obj, all->pb, id)) < 0)
 		return error;
 
 	/* (most trees of a commit are those of its parent: that is known before one is read) */
 	if (obj->is_tree && (obj->seen || obj->uninteresting))
 		return 0;
 
-	if ((error = read_tree(&tree, pb, id)) < 0)
+	if ((error = read_tree(&tree, all->pb, id)) < 0)
 		return error;
 
 	/* (what was named as a blob that is there already) */
@@ -2910,65 +3016,177 @@
 
 	obj->seen = 1;
 	obj->is_tree = 1;
-	error = git_packbuilder_insert(pb, id, NULL);
+	first = all->found.size;
+
+	if ((error = add_candidate(all, obj, NULL)) == 0)
+		error = read_folder(all, folder);
 
 	for (i = 0; !error && i < tree.entries.size; i++) {
 		const git_tree_entry *entry = git_array_get(tree.entries, i);
+		git_object_t type = git_tree_entry_type(entry);
+
+		/* (a submodule or something unknown: we don't want it) */
+		if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
+			continue;
 
-		switch (git_tree_entry_type(entry)) {
-		case GIT_OBJECT_TREE:
-			error = pack_objects_insert_tree(pb, &entry->oid);
+		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
 			break;
-		case GIT_OBJECT_BLOB:
-			if ((error = retrieve_object(&obj, pb, &entry->oid)) < 0 || obj->is_added || obj->uninteresting)
-				break;
+
+		if (type == GIT_OBJECT_BLOB) {
+			if (obj->is_added || obj->uninteresting)
+				continue;
 
 			obj->is_added = 1;
-			error = git_packbuilder_insert(pb, &entry->oid, entry->filename);
-			break;
-		default:
-			/* it's a submodule or something unknown, we don't want it */
-			;
+			error = add_candidate(all, obj, entry->filename);
+		} else {
+			if (obj->is_tree && (obj->seen || obj->uninteresting))
+				continue;
+
+			length = git_str_len(&all->path);
+
+			if ((error = git_str_putc(&all->path, '/')) == 0 &&
+			    (error = git_str_puts(&all->path, entry->filename)) == 0 &&
+			    (error = folder_in(&child, all, folder, entry->filename)) == 0)
+				error = list_tree(all, &entry->oid, child);
+
+			git_str_truncate(&all->path, length);
 		}
+
+		if (is_new_name(folder, entry->filename))
+			all->new_names++;
 	}
 
 	release_tree(&tree);
+
+	if (!error)
+		all->found.ptr[first].end = all->found.size;
+
 	return error;
 }
 
-static int pack_objects_insert_commit(git_packbuilder *pb, struct walk_object *obj)
+static int add_known_commit(struct listing *all, struct known_folder *root, const git_oid *id)
 {
+	struct walk_object *obj;
+	git_commit *commit;
 	int error;
-	git_commit *commit = NULL;
-
-	obj->seen = 1;
 
-	if ((error = git_packbuilder_insert(pb, &obj->id, NULL)) < 0)
+	if ((error = git_commit_lookup(&commit, all->pb->repo, id)) < 0)
 		return error;
 
-	if ((error = git_commit_lookup(&commit, pb->repo, &obj->id)) < 0)
-		return error;
+	if ((error = retrieve_object(&obj, all->pb, git_commit_tree_id(commit))) == 0 &&
+	    (!obj->uninteresting || !obj->is_tree) &&
+	    (error = add_known_tree(all, obj)) == 0)
+		error = add_to_folder(root, obj);
 
-	error = pack_objects_insert_tree(pb, git_commit_tree_id(commit));
 	git_commit_free(commit);
 	return error;
 }
 
-int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
+static int add_known_parents(struct listing *all, struct known_folder *root, git_revwalk *walk, const git_oid *id)
 {
+	git_commit_list_node *node = git_revwalk__commit_lookup(walk, id);
+	uint16_t i;
 	int error;
-	git_oid id;
-	struct walk_object *obj;
+
+	GIT_ERROR_CHECK_ALLOC(node);
+
+	for (i = 0; i < node->out_degree; i++) {
+		if (!node->parents[i]->uninteresting)
+			continue;
+
+		if ((error = add_known_commit(all, root, &node->parents[i]->oid)) == GIT_EUSER)
+			return error;
+
+		if (error < 0)
+			git_error_clear();
+	}
+
+	return 0;
+}
+
+static int look_for_moved(struct listing *all)
+{
+	size_t i, left;
+
+	if (GIT_MULTIPLY_SIZET_OVERFLOW(&left, all->new_names, FOLDERS_FOR_A_NEW_NAME))
+		left = SIZE_MAX;
+
+	/* (the list grows while it is read) */
+	for (i = 0; left && i < all->known.size; i++) {
+		struct walk_object *obj = all->known.ptr[i];
+		git_tree tree;
+		bool is_there;
+		int error;
+
+		if (obj->was_read)
+			continue;
+
+		if ((error = read_known_tree(&tree, &is_there, all, obj)) < 0)
+			return error;
+
+		if (is_there)
+			release_tree(&tree);
+
+		left--;
+	}
+
+	return 0;
+}
+
+static void free_listing(struct listing *all)
+{
+	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
+	void *value;
+	size_t i;
+
+	while (git_hashmap_str_iterate(&iter, NULL, &value, &all->folders) == 0) {
+		struct known_folder *folder = value;
+
+		for (i = 0; i < folder->trees.size; i++)
+			release_tree(&folder->trees.ptr[i]);
+
+		git_array_clear(folder->trees);
+		git_array_clear(folder->known);
+		git__free(folder);
+	}
+
+	git_hashmap_str_dispose(&all->folders);
+	git_pool_clear(&all->paths);
+	git_str_dispose(&all->path);
+	git_array_clear(all->found);
+	git_array_clear(all->known);
+}
+
+int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
+{
+	struct listing all = { pb };
+	struct known_folder *root;
 	git_array_t(struct walk_object *) commits = GIT_ARRAY_INIT;
-	struct walk_object **commit;
+	struct walk_object *obj, **at;
+	git_commit_list *list;
+	git_commit *commit;
+	git_oid id;
 	size_t i;
+	int error;
 
 	GIT_ASSERT_ARG(pb);
 	GIT_ASSERT_ARG(walk);
 
-	if ((error = mark_edges_uninteresting(pb, walk->user_input)) < 0)
+	if ((error = git_pool_init(&all.paths, 1)) < 0)
 		return error;
 
+	if ((root = new_folder(&all, "")) == NULL) {
+		error = -1;
+		goto done;
+	}
+
+	/* what the walk was told to hide: the commits are marked in it, their trees are not */
+	for (list = walk->user_input; list; list = list->next) {
+		if (list->item->uninteresting &&
+		    (error = add_known_commit(&all, root, &list->item->oid)) < 0)
+			goto done;
+	}
+
 	/*
 	 * Simple Git Desktop: all commits first, for what the other side has must
 	 * be known before the first tree. (At its end the walk forgets what is hidden.)
@@ -2977,32 +3195,57 @@
 		if ((commits.size % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
 			goto done;
 
-		if ((error = mark_parents_uninteresting(pb, walk, &id)) < 0 ||
+		if ((error = add_known_parents(&all, root, walk, &id)) < 0 ||
 		    (error = retrieve_object(&obj, pb, &id)) < 0)
 			goto done;
 
-		if ((commit = git_array_alloc(commits)) == NULL) {
+		if ((at = git_array_alloc(commits)) == NULL) {
 			error = -1;
 			goto done;
 		}
-		*commit = obj;
+		*at = obj;
 	}
 
 	if (error != GIT_ITEROVER)
 		goto done;
 
-	error = 0;
-
-	/* walk down each tree up to the blobs and insert them, stopping when uninteresting */
-	for (i = 0; !error && i < commits.size; i++) {
+	for (i = 0; i < commits.size; i++) {
 		obj = commits.ptr[i];
 
-		if (!obj->seen && !obj->uninteresting)
-			error = pack_objects_insert_commit(pb, obj);
+		if (obj->seen || obj->uninteresting)
+			continue;
+
+		obj->seen = 1;
+
+		if ((error = add_candidate(&all, obj, NULL)) < 0 ||
+		    (error = git_commit_lookup(&commit, pb->repo, &obj->id)) < 0)
+			goto done;
+
+		error = list_tree(&all, git_commit_tree_id(commit), root);
+		git_commit_free(commit);
+
+		if (error < 0)
+			goto done;
+	}
+
+	if ((error = look_for_moved(&all)) < 0)
+		goto done;
+
+	/* (what is in a tree that the other side has is there, too) */
+	for (i = 0; !error && i < all.found.size; ) {
+		struct candidate *found = &all.found.ptr[i];
+
+		if (found->obj->uninteresting) {
+			i = found->end;
+		} else {
+			error = insert_with_hash(pb, &found->obj->id, found->hash);
+			i++;
+		}
 	}
 
 done:
 	git_array_clear(commits);
+	free_listing(&all);
 	return error;
 }
 
```

### 95. revwalk.c, pack-objects.c and push.c (a push beside many tags)

A push tells the walk to hide what the other side has. With 20,000 tags there, each on a commit of its own, a push of one commit into a
folder took 3.9 s (Git 2.56.1: 0.69 s). Four things were done for each tag:

- After every hidden commit the walk asks whether anything in its list can still be new, and went through the list until it found one.
  The pushed commit comes last there. Now it remembers the commit that kept it going: as long as that one is in the list and still
  counts, the answer is the same. The list, its order and when the walk ends are unchanged.
- A commit to hide was read and parsed as an object, and once more by the walk. Now only its type is looked up first.
- An annotated tag was followed to its commit, though the list of the other side names that commit next (`refs/tags/v1^{}`).
- The root folder of every hidden commit was read, to find what need not be sent. Now it is that of the 100 newest and, as before, of all
  parents of the new commits. A file that only an older tag has is sent again, as Git sends what only another tag or branch has.

| into a folder with 20,000 commits and tags | Git | before | now |
|---|---|---|---|
| one commit | 0.69 s | 3.94 s | 0.77 s |
| the merge of a branch that began 100 commits ago | 0.71 s | 3.68 s | 0.78 s |
| the merge of one that began 19,000 commits ago | 0.79 s | 3.88 s | 1.02 s |
| a new branch that began 19,000 commits ago | 0.70 s | 3.73 s | 0.86 s |

The rest is mostly the list of the references and the order in which tagged objects are written.

200,000 walks through 20,000 generated histories (merges, several beginnings, equal and wrong dates, many hidden commits, five orders)
give the same commits in the same order before and after. Test: `native_push_into_folder.rs`, `beside_many_tags`: 250 tags, files that only
the newest or the oldest one has, beside Git.

```diff
--- a/libgit2/src/libgit2/revwalk.c
+++ b/libgit2/src/libgit2/revwalk.c
@@ -49,6 +49,23 @@
 	git_object *obj, *oobj;
 	git_commit_list_node *commit;
 	git_commit_list *list;
+	git_object_t type;
+	size_t size;
+
+	/*
+	 * Simple Git Desktop: a commit that is hidden is not read here. The walk
+	 * reads it when it begins; with 20,000 of them each was read twice. See
+	 * third_party/libgit2-sys/README.md, patch 95.
+	 */
+	if (opts->uninteresting) {
+		if ((error = git_odb_read_header(&size, &type, walk->odb, oid)) < 0)
+			return error;
+
+		if (type == GIT_OBJECT_COMMIT) {
+			git_oid_cpy(&commit_id, oid);
+			goto found;
+		}
+	}
 
 	if ((error = git_object_lookup(&oobj, walk->repo, oid, GIT_OBJECT_ANY)) < 0)
 		return error;
@@ -70,6 +87,7 @@
 	git_oid_cpy(&commit_id, git_object_id(obj));
 	git_object_free(obj);
 
+found:
 	commit = git_revwalk__commit_lookup(walk, &commit_id);
 	if (commit == NULL)
 		return -1; /* error already reported by failed lookup */
@@ -495,7 +513,22 @@
 /* How many uninteresting commits we want to look at after we run out of interesting ones */
 #define SLOP 5
 
-static int still_interesting(git_commit_list *list, int64_t time, int slop)
+/*
+ * Simple Git Desktop: whether a commit in the list keeps the walk going.
+ */
+static bool keeps_going(const git_commit_list_node *commit, int64_t time)
+{
+	return !commit->uninteresting || commit->time > time;
+}
+
+/*
+ * Simple Git Desktop: `last` is the commit that kept the walk going when the
+ * list was last gone through, as long as it is in the list. While it still does,
+ * the answer is known. With 20,000 hidden commits in front of a new one the
+ * whole list was gone through for each of them. See
+ * third_party/libgit2-sys/README.md, patch 95.
+ */
+static int still_interesting(git_commit_list *list, int64_t time, int slop, git_commit_list_node **last)
 {
 	/* The empty list is pretty boring */
 	if (!list)
@@ -508,13 +541,20 @@
 	if (time <= list->item->time)
 		return SLOP;
 
+	if (*last && keeps_going(*last, time))
+		return SLOP;
+
+	*last = NULL;
+
 	for (; list; list = list->next) {
 		/*
 		 * If the destination list still contains interesting commits we
 		 * want to continue looking.
 		 */
-		if (!list->item->uninteresting || list->item->time > time)
+		if (keeps_going(list->item, time)) {
+			*last = list->item;
 			return SLOP;
+		}
 	}
 
 	/* Everything's uninteresting, reduce the count */
@@ -691,17 +731,21 @@
 	git_commit_list *list = commits;
 	git_commit_list *newlist = NULL;
 	git_commit_list **p = &newlist;
+	git_commit_list_node *last = NULL;
 
 	while (list) {
 		git_commit_list_node *commit = git_commit_list_pop(&list);
 
+		if (commit == last)
+			last = NULL;
+
 		if ((error = add_parents_to_list(walk, commit, &list)) < 0)
 			return error;
 
 		if (commit->uninteresting) {
 			mark_parents_uninteresting(commit);
 
-			slop = still_interesting(list, time, slop);
+			slop = still_interesting(list, time, slop, &last);
 			if (slop)
 				continue;
 
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -3158,13 +3158,54 @@
 	git_array_clear(all->known);
 }
 
+/*
+ * Simple Git Desktop: the trees of the newest commits that the walk was told to
+ * hide. The parents of the new commits are looked at in any case; these find
+ * what another branch of the other side has. With 20,000 tags there, all their
+ * trees took longer than the rest of a push. See
+ * third_party/libgit2-sys/README.md, patch 95.
+ */
+#define HIDDEN_COMMITS_TO_READ 100
+
+static int add_hidden_commits(struct listing *all, struct known_folder *root, git_revwalk *walk)
+{
+	git_vector hidden = GIT_VECTOR_INIT;
+	git_commit_list_node *node;
+	git_commit_list *list;
+	size_t i;
+	int error;
+
+	if ((error = git_vector_init(&hidden, 0, git_commit_list_time_cmp)) < 0)
+		return error;
+
+	for (list = walk->user_input; list; list = list->next) {
+		if (list->item->uninteresting &&
+		    (error = git_vector_insert(&hidden, list->item)) < 0)
+			goto done;
+	}
+
+	if (hidden.length > HIDDEN_COMMITS_TO_READ)
+		git_vector_sort(&hidden);
+
+	git_vector_foreach(&hidden, i, node) {
+		if (i == HIDDEN_COMMITS_TO_READ)
+			break;
+
+		if ((error = add_known_commit(all, root, &node->oid)) < 0)
+			goto done;
+	}
+
+done:
+	git_vector_dispose(&hidden);
+	return error;
+}
+
 int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
 {
 	struct listing all = { pb };
 	struct known_folder *root;
 	git_array_t(struct walk_object *) commits = GIT_ARRAY_INIT;
 	struct walk_object *obj, **at;
-	git_commit_list *list;
 	git_commit *commit;
 	git_oid id;
 	size_t i;
@@ -3181,13 +3222,6 @@
 		goto done;
 	}
 
-	/* what the walk was told to hide: the commits are marked in it, their trees are not */
-	for (list = walk->user_input; list; list = list->next) {
-		if (list->item->uninteresting &&
-		    (error = add_known_commit(&all, root, &list->item->oid)) < 0)
-			goto done;
-	}
-
 	/*
 	 * Simple Git Desktop: all commits first, for what the other side has must
 	 * be known before the first tree. (At its end the walk forgets what is hidden.)
@@ -3196,6 +3230,10 @@
 		if ((commits.size % 1024) == 0 && (error = git_server_wait__check(0, 0)) < 0)
 			goto done;
 
+		/* (the walk has read the dates now) */
+		if (commits.size == 0 && (error = add_hidden_commits(&all, root, walk)) < 0)
+			goto done;
+
 		if ((error = add_known_parents(&all, root, walk, &id)) < 0 ||
 		    (error = retrieve_object(&obj, pb, &id)) < 0)
 			goto done;
--- a/libgit2/src/libgit2/push.c
+++ b/libgit2/src/libgit2/push.c
@@ -281,6 +281,19 @@
 	return error;
 }
 
+/*
+ * Simple Git Desktop: whether the reference after this one is what this one, an
+ * annotated tag, leads to ("refs/tags/v1^{}" after "refs/tags/v1").
+ */
+static bool is_followed_by_its_target(const git_vector *refs, size_t i)
+{
+	const git_remote_head *tag = git_vector_get(refs, i);
+	const git_remote_head *next = i + 1 < refs->length ? git_vector_get(refs, i + 1) : NULL;
+	size_t len = strlen(tag->name);
+
+	return next && !strncmp(next->name, tag->name, len) && !strcmp(next->name + len, "^{}");
+}
+
 static int queue_objects(git_push *push)
 {
 	git_remote_head *head;
@@ -364,7 +377,8 @@
 	}
 
 	git_vector_foreach(&push->remote->refs, i, head) {
-		if (git_oid_is_zero(&head->oid))
+		if (git_oid_is_zero(&head->oid) ||
+		    is_followed_by_its_target(&push->remote->refs, i))
 			continue;
 
 		if ((error = git_revwalk_hide(rw, &head->oid)) < 0 &&
```

## Licence

libgit2 is GPL-2.0 with a linking exception (`libgit2/COPYING`); its reftable library (`libgit2/deps/reftable`, taken from
Git) is BSD-3-Clause, "Copyright (c) 2020, Google LLC" (`libgit2/deps/reftable/LICENSE`), changed here in four files (patches 9, 11, 13, 18, 20 and 27); the crate's own files are MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE`). A modified libgit2 stays under its licence, and this folder is its source. The licence
files are unchanged. `tools/gpui/licences.py` (`REVIEWED`) records the decision, and the generated
`licenses/THIRD-PARTY-LICENSES.txt` lists the crate as coming from this folder.

### 62. wildmatch and its callers (every pattern match is bounded, as for includeIf)

Every pattern match is bounded, as for `includeIf`. `wildmatch_pooled` lets each match take an allowance of its own that
grows with the length of pattern and text; what a match takes beyond it comes out of a pool shared by one walk through the
working folder, one file of rules, one question about one path, or one attribute session (a tighter pool for an
attribute asked for on its own). A match given up is `GIT_EMATCHLIMIT` with `GIT_ERROR_MATCHLIMIT`, never "no match".

Bounded: the ignore and attribute rules (`attr_file.c`, `ignore.c`, `attr.c`) and `git_status_file` (`status.c`). The
walk of the working folder (`iterator.c`) no longer turns an error of the rules into "not ignored": it ends, and
`diff_generate.c`, `checkout.c` and `pathspec.c` pass the error on. A submodule whose state is not decided is listed as
modified in a diff, and asking for its state returns the error (`submodule.c`, `diff_generate.c`). `index.c` passes it on too.

Not bounded: `pathspec.c`'s own patterns (the application turns pattern matching off), `refspec.c` (one `*` only), and
`describe.c`, `tag.c`, `refdb_fs.c`, `refdb_reftable.c`, whose patterns are the application's own and not the
repository's.

```diff
diff --git a/libgit2/include/git2/errors.h b/libgit2/include/git2/errors.h
index 11413907..e306edc0 100644
--- a/libgit2/include/git2/errors.h
+++ b/libgit2/include/git2/errors.h
@@ -69,7 +69,8 @@ typedef enum {
 	GIT_TIMEOUT         = -37,	/**< The operation timed out */
 	GIT_EUNCHANGED      = -38,	/**< There were no changes */
 	GIT_ENOTSUPPORTED   = -39,	/**< An option is not supported */
-	GIT_EREADONLY       = -40	/**< The subject is read-only */
+	GIT_EREADONLY       = -40,	/**< The subject is read-only */
+	GIT_EMATCHLIMIT     = -1001	/**< A pattern match was not decided within its bound */
 } git_error_code;
 
 /**
@@ -113,7 +114,8 @@ typedef enum {
 	GIT_ERROR_SHA,
 	GIT_ERROR_HTTP,
 	GIT_ERROR_INTERNAL,
-	GIT_ERROR_GRAFTS
+	GIT_ERROR_GRAFTS,
+	GIT_ERROR_MATCHLIMIT = 1001
 } git_error_t;
 
 /**
diff --git a/libgit2/src/libgit2/attr.c b/libgit2/src/libgit2/attr.c
index 8c364c56..e9d22faf 100644
--- a/libgit2/src/libgit2/attr.c
+++ b/libgit2/src/libgit2/attr.c
@@ -67,6 +67,8 @@ int git_attr_get_ext(
 	git_attr_name attr;
 	git_attr_rule *rule;
 	git_dir_flag dir_flag = GIT_DIR_FLAG_UNKNOWN;
+	git_match_budget budget = { 0, WM_POOL_SINGLE };
+	int matched;
 
 	GIT_ASSERT_ARG(value);
 	GIT_ASSERT_ARG(repo);
@@ -90,9 +92,14 @@ int git_attr_get_ext(
 
 	git_vector_foreach(&files, i, file) {
 
-		git_attr_file__foreach_matching_rule(file, &path, j, rule) {
+		git_attr_file__foreach_matching_rule(file, &path, j, rule, &budget, matched) {
 			size_t pos;
 
+			if (matched < 0) {
+				error = matched;
+				goto cleanup;
+			}
+
 			if (!git_vector_bsearch(&pos, &rule->assigns, &attr)) {
 				*value = ((git_attr_assignment *)git_vector_get(
 							  &rule->assigns, pos))->value;
@@ -146,6 +153,9 @@ int git_attr_get_many_with_session(
 	attr_get_many_info *info = NULL;
 	size_t num_found = 0;
 	git_dir_flag dir_flag = GIT_DIR_FLAG_UNKNOWN;
+	git_match_budget single = { 0, WM_POOL_SINGLE };
+	git_match_budget *budget = attr_session ? &attr_session->budget : &single;
+	int matched;
 
 	if (!num_attr)
 		return 0;
@@ -170,7 +180,12 @@ int git_attr_get_many_with_session(
 
 	git_vector_foreach(&files, i, file) {
 
-		git_attr_file__foreach_matching_rule(file, &path, j, rule) {
+		git_attr_file__foreach_matching_rule(file, &path, j, rule, budget, matched) {
+
+			if (matched < 0) {
+				error = matched;
+				goto cleanup;
+			}
 
 			for (k = 0; k < num_attr; k++) {
 				size_t pos;
@@ -266,6 +281,8 @@ int git_attr_foreach_ext(
 	git_attr_assignment *assign;
 	git_hashset_str seen = GIT_HASHSET_INIT;
 	git_dir_flag dir_flag = GIT_DIR_FLAG_UNKNOWN;
+	git_match_budget budget = { 0, WM_POOL_SINGLE };
+	int matched;
 
 	GIT_ASSERT_ARG(repo);
 	GIT_ASSERT_ARG(callback);
@@ -282,7 +299,12 @@ int git_attr_foreach_ext(
 
 	git_vector_foreach(&files, i, file) {
 
-		git_attr_file__foreach_matching_rule(file, &path, j, rule) {
+		git_attr_file__foreach_matching_rule(file, &path, j, rule, &budget, matched) {
+
+			if (matched < 0) {
+				error = matched;
+				goto cleanup;
+			}
 
 			git_vector_foreach(&rule->assigns, k, assign) {
 				/* skip if higher priority assignment was already seen */
diff --git a/libgit2/src/libgit2/attr_file.c b/libgit2/src/libgit2/attr_file.c
index d52a1159..4078956a 100644
--- a/libgit2/src/libgit2/attr_file.c
+++ b/libgit2/src/libgit2/attr_file.c
@@ -426,15 +426,20 @@ int git_attr_file__lookup_one(
 	size_t i;
 	git_attr_name name;
 	git_attr_rule *rule;
+	git_match_budget budget = { 0, WM_POOL_SINGLE };
+	int matched;
 
 	*value = NULL;
 
 	name.name = attr;
 	name.name_hash = git_attr_file__name_hash(attr);
 
-	git_attr_file__foreach_matching_rule(file, path, i, rule) {
+	git_attr_file__foreach_matching_rule(file, path, i, rule, &budget, matched) {
 		size_t pos;
 
+		if (matched < 0)
+			return matched;
+
 		if (!git_vector_bsearch(&pos, &rule->assigns, &name)) {
 			*value = ((git_attr_assignment *)
 					  git_vector_get(&rule->assigns, pos))->value;
@@ -474,10 +479,12 @@ out:
 	return error;
 }
 
-bool git_attr_fnmatch__match(
+int git_attr_fnmatch__match(
 	git_attr_fnmatch *match,
-	git_attr_path *path)
+	git_attr_path *path,
+	git_match_budget *budget)
 {
+	int result;
 	const char *relpath = path->path;
 	const char *filename;
 	int flags = 0;
@@ -529,19 +536,22 @@ bool git_attr_fnmatch__match(
 		if (samename)
 			return false;
 
-		return (wildmatch(match->pattern, relpath, flags) == WM_MATCH);
+		result = wildmatch_pooled(match->pattern, relpath, flags, budget);
+		return result < 0 ? result : result == WM_MATCH;
 	}
 
-	return (wildmatch(match->pattern, filename, flags) == WM_MATCH);
+	result = wildmatch_pooled(match->pattern, filename, flags, budget);
+	return result < 0 ? result : result == WM_MATCH;
 }
 
-bool git_attr_rule__match(
+int git_attr_rule__match(
 	git_attr_rule *rule,
-	git_attr_path *path)
+	git_attr_path *path,
+	git_match_budget *budget)
 {
-	bool matched = git_attr_fnmatch__match(&rule->match, path);
+	int matched = git_attr_fnmatch__match(&rule->match, path, budget);
 
-	if (rule->match.flags & GIT_ATTR_FNMATCH_NEGATIVE)
+	if (matched >= 0 && (rule->match.flags & GIT_ATTR_FNMATCH_NEGATIVE))
 		matched = !matched;
 
 	return matched;
diff --git a/libgit2/src/libgit2/attr_file.h b/libgit2/src/libgit2/attr_file.h
index 8025359b..2772a203 100644
--- a/libgit2/src/libgit2/attr_file.h
+++ b/libgit2/src/libgit2/attr_file.h
@@ -15,6 +15,7 @@
 #include "pool.h"
 #include "str.h"
 #include "futils.h"
+#include "wildmatch.h"
 
 #define GIT_ATTR_FILE			".gitattributes"
 #define GIT_ATTR_FILE_INREPO	"attributes"
@@ -136,6 +137,7 @@ typedef struct {
 		init_sysdir:1;
 	git_str sysdir;
 	git_str tmp;
+	git_match_budget budget; /* of the attribute matches of the session */
 } git_attr_session;
 
 extern int git_attr_session__init(git_attr_session *attr_session, git_repository *repo);
@@ -195,9 +197,10 @@ int git_attr_file__lookup_one(
 	const char **value);
 
 /* loop over rules in file from bottom to top */
-#define git_attr_file__foreach_matching_rule(file, path, iter, rule)	\
+/* `matched` is negative when a match was given up: the body returns it */
+#define git_attr_file__foreach_matching_rule(file, path, iter, rule, budget, matched)	\
 	git_vector_rforeach(&(file)->rules, (iter), (rule)) \
-		if (git_attr_rule__match((rule), (path)))
+		if (((matched) = git_attr_rule__match((rule), (path), (budget))) != 0)
 
 uint32_t git_attr_file__name_hash(const char *name);
 
@@ -212,15 +215,18 @@ extern int git_attr_fnmatch__parse(
 	const char *source,
 	const char **base);
 
-extern bool git_attr_fnmatch__match(
+/* 1, 0, or an error when the match is given up */
+extern int git_attr_fnmatch__match(
 	git_attr_fnmatch *rule,
-	git_attr_path *path);
+	git_attr_path *path,
+	git_match_budget *budget);
 
 extern void git_attr_rule__free(git_attr_rule *rule);
 
-extern bool git_attr_rule__match(
+extern int git_attr_rule__match(
 	git_attr_rule *rule,
-	git_attr_path *path);
+	git_attr_path *path,
+	git_match_budget *budget);
 
 extern git_attr_assignment *git_attr_rule__lookup_assignment(
 	git_attr_rule *rule, const char *name);
diff --git a/libgit2/src/libgit2/checkout.c b/libgit2/src/libgit2/checkout.c
index 5fbd843b..b11f675e 100644
--- a/libgit2/src/libgit2/checkout.c
+++ b/libgit2/src/libgit2/checkout.c
@@ -547,6 +547,8 @@ static int checkout_action_with_wd(
 	git_iterator *workdir,
 	const git_index_entry *wd)
 {
+	int ignored;
+
 	*action = CHECKOUT_ACTION__NONE;
 
 	if ((data->strategy & GIT_CHECKOUT_NONE))
@@ -561,7 +563,9 @@ static int checkout_action_with_wd(
 		}
 		break;
 	case GIT_DELTA_ADDED: /* case 3, 4 or 6 */
-		if (git_iterator_current_is_ignored(workdir))
+		if ((ignored = git_iterator_current_is_ignored(workdir)) < 0)
+			return ignored;
+		if (ignored)
 			*action = CHECKOUT_ACTION_IF(DONT_OVERWRITE_IGNORED, CONFLICT, UPDATE_BLOB);
 		else
 			*action = CHECKOUT_ACTION_IF(FORCE, UPDATE_BLOB, CONFLICT);
@@ -656,6 +660,8 @@ static int checkout_action_with_wd_dir(
 	git_iterator *workdir,
 	const git_index_entry *wd)
 {
+	int ignored;
+
 	*action = CHECKOUT_ACTION__NONE;
 
 	if ((data->strategy & GIT_CHECKOUT_NONE))
@@ -673,10 +679,13 @@ static int checkout_action_with_wd_dir(
 	case GIT_DELTA_MODIFIED: /* case 20 (or 37 but not really) */
 		if (delta->old_file.mode == GIT_FILEMODE_COMMIT)
 			/* expected submodule (and maybe found one) */;
-		else if (delta->new_file.mode != GIT_FILEMODE_TREE)
-			*action = git_iterator_current_is_ignored(workdir) ?
+		else if (delta->new_file.mode != GIT_FILEMODE_TREE) {
+			if ((ignored = git_iterator_current_is_ignored(workdir)) < 0)
+				return ignored;
+			*action = ignored ?
 				CHECKOUT_ACTION_IF(DONT_OVERWRITE_IGNORED, CONFLICT, REMOVE_AND_UPDATE) :
 				CHECKOUT_ACTION_IF(FORCE, REMOVE_AND_UPDATE, CONFLICT);
+		}
 		break;
 	case GIT_DELTA_DELETED: /* case 11 (and 27 for dir) */
 		if (delta->old_file.mode != GIT_FILEMODE_TREE)
diff --git a/libgit2/src/libgit2/diff_generate.c b/libgit2/src/libgit2/diff_generate.c
index f4a5524d..6f1cd380 100644
--- a/libgit2/src/libgit2/diff_generate.c
+++ b/libgit2/src/libgit2/diff_generate.c
@@ -783,8 +783,18 @@ static int maybe_modified_submodule(
 	if (ign <= 0 && git_submodule_ignore(sub) == GIT_SUBMODULE_IGNORE_ALL)
 		/* ignore it */;
 	else if ((error = git_submodule__status(
-			&sm_status, NULL, NULL, found_oid, sub, ign)) < 0)
-		/* return error below */;
+			&sm_status, NULL, NULL, found_oid, sub, ign)) < 0) {
+		/*
+		 * A submodule whose state is not decided is listed as modified, and
+		 * the rest of the diff stands; who asks about it gets the error.
+		 */
+		if (error == GIT_EMATCHLIMIT) {
+			git_error_clear();
+			error = 0;
+			*status = GIT_DELTA_MODIFIED;
+		}
+		/* any other error is returned below */
+	}
 
 	/* check IS_WD_UNMODIFIED because this case is only used
 	 * when the new side of the diff is the working directory
@@ -1049,6 +1059,7 @@ static int handle_unmatched_new_item(
 	const git_index_entry *nitem = info->nitem;
 	git_delta_t delta_type = GIT_DELTA_UNTRACKED;
 	bool contains_oitem;
+	int ignored;
 
 	/* check if this is a prefix of the other side */
 	contains_oitem = entry_is_prefixed(diff, info->oitem, nitem);
@@ -1058,8 +1069,11 @@ static int handle_unmatched_new_item(
 		delta_type = GIT_DELTA_CONFLICTED;
 
 	/* update delta_type if this item is ignored */
-	else if (git_iterator_current_is_ignored(info->new_iter))
+	else if ((ignored = git_iterator_current_is_ignored(info->new_iter)) != 0) {
+		if (ignored < 0)
+			return ignored;
 		delta_type = GIT_DELTA_IGNORED;
+	}
 
 	if (nitem->mode == GIT_FILEMODE_TREE) {
 		bool recurse_into_dir = contains_oitem;
diff --git a/libgit2/src/libgit2/ignore.c b/libgit2/src/libgit2/ignore.c
index 13a67343..01eaa418 100644
--- a/libgit2/src/libgit2/ignore.c
+++ b/libgit2/src/libgit2/ignore.c
@@ -100,7 +100,8 @@ static int does_negate_pattern(git_attr_fnmatch *rule, git_attr_fnmatch *neg)
  *
  * does unignore 'foo/bar', as it is contained within the 'foo/<star>' rule.
  */
-static int does_negate_rule(int *out, git_vector *rules, git_attr_fnmatch *match)
+static int does_negate_rule(
+	int *out, git_vector *rules, git_attr_fnmatch *match, git_match_budget *budget)
 {
 	int error = 0, wildmatch_flags, effective_flags;
 	size_t i;
@@ -152,7 +153,11 @@ static int does_negate_rule(int *out, git_vector *rules, git_attr_fnmatch *match
 			effective_flags &= ~WM_PATHNAME;
 
 		/* if we found a match, we want to keep this rule */
-		if ((wildmatch(git_str_cstr(&buf), path, effective_flags)) == WM_MATCH) {
+		error = wildmatch_pooled(git_str_cstr(&buf), path, effective_flags, budget);
+		if (error < 0)
+			goto out;
+
+		if (error == WM_MATCH) {
 			*out = 1;
 			error = 0;
 			goto out;
@@ -174,6 +179,7 @@ static int parse_ignore_file(
 	int ignore_case = false;
 	const char *scan = data, *context = NULL;
 	git_attr_fnmatch *match = NULL;
+	git_match_budget budget = { 0 }; /* of one file */
 
 	GIT_UNUSED(allow_macros);
 
@@ -220,7 +226,7 @@ static int parse_ignore_file(
 			 * */
 			if (match->flags & GIT_ATTR_FNMATCH_NEGATIVE
 			    && !(match->flags & GIT_ATTR_FNMATCH_HASWILD))
-				error = does_negate_rule(&valid_rule, &attrs->rules, match);
+				error = does_negate_rule(&valid_rule, &attrs->rules, match, &budget);
 
 			if (!error && valid_rule)
 				error = git_vector_insert(&attrs->rules, match);
@@ -443,8 +449,9 @@ void git_ignore__free(git_ignores *ignores)
 	git_str_dispose(&ignores->dir);
 }
 
-static bool ignore_lookup_in_rules(
-	int *ignored, git_attr_file *file, git_attr_path *path)
+/* 1 when a rule of `file` decides, 0 when none does, an error when a match is given up */
+static int ignore_lookup_in_rules(
+	int *ignored, git_attr_file *file, git_attr_path *path, git_match_budget *budget)
 {
 	size_t j;
 	git_attr_fnmatch *match;
@@ -453,14 +460,19 @@ static bool ignore_lookup_in_rules(
 		if (match->flags & GIT_ATTR_FNMATCH_DIRECTORY &&
 		    path->is_dir == GIT_DIR_FLAG_FALSE)
 			continue;
-		if (git_attr_fnmatch__match(match, path)) {
+		int matched = git_attr_fnmatch__match(match, path, budget);
+
+		if (matched < 0)
+			return matched;
+
+		if (matched) {
 			*ignored = ((match->flags & GIT_ATTR_FNMATCH_NEGATIVE) == 0) ?
 				GIT_IGNORE_TRUE : GIT_IGNORE_FALSE;
-			return true;
+			return 1;
 		}
 	}
 
-	return false;
+	return 0;
 }
 
 int git_ignore__lookup(
@@ -469,6 +481,7 @@ int git_ignore__lookup(
 	size_t i;
 	git_attr_file *file;
 	git_attr_path path;
+	int error;
 
 	*out = GIT_IGNORE_NOTFOUND;
 
@@ -477,7 +490,7 @@ int git_ignore__lookup(
 		return -1;
 
 	/* first process builtins - success means path was found */
-	if (ignore_lookup_in_rules(out, ignores->ign_internal, &path))
+	if ((error = ignore_lookup_in_rules(out, ignores->ign_internal, &path, &ignores->budget)) != 0)
 		goto cleanup;
 
 	/* next process files in the path.
@@ -485,19 +498,19 @@ int git_ignore__lookup(
 	 * to ensure correct prioritization of rules
 	 */
 	git_vector_rforeach(&ignores->ign_path, i, file) {
-		if (ignore_lookup_in_rules(out, file, &path))
+		if ((error = ignore_lookup_in_rules(out, file, &path, &ignores->budget)) != 0)
 			goto cleanup;
 	}
 
 	/* last process global ignores */
 	git_vector_foreach(&ignores->ign_global, i, file) {
-		if (ignore_lookup_in_rules(out, file, &path))
+		if ((error = ignore_lookup_in_rules(out, file, &path, &ignores->budget)) != 0)
 			goto cleanup;
 	}
 
 cleanup:
 	git_attr_path__free(&path);
-	return 0;
+	return error < 0 ? error : 0;
 }
 
 int git_ignore_add_rule(git_repository *repo, const char *rules)
@@ -563,18 +576,18 @@ int git_ignore_path_is_ignored(
 
 	while (1) {
 		/* first process builtins - success means path was found */
-		if (ignore_lookup_in_rules(ignored, ignores.ign_internal, &path))
+		if ((error = ignore_lookup_in_rules(ignored, ignores.ign_internal, &path, &ignores.budget)) != 0)
 			goto cleanup;
 
 		/* next process files in the path */
 		git_vector_foreach(&ignores.ign_path, i, file) {
-			if (ignore_lookup_in_rules(ignored, file, &path))
+			if ((error = ignore_lookup_in_rules(ignored, file, &path, &ignores.budget)) != 0)
 				goto cleanup;
 		}
 
 		/* last process global ignores */
 		git_vector_foreach(&ignores.ign_global, i, file) {
-			if (ignore_lookup_in_rules(ignored, file, &path))
+			if ((error = ignore_lookup_in_rules(ignored, file, &path, &ignores.budget)) != 0)
 				goto cleanup;
 		}
 
@@ -597,7 +610,7 @@ int git_ignore_path_is_ignored(
 cleanup:
 	git_attr_path__free(&path);
 	git_ignore__free(&ignores);
-	return error;
+	return error < 0 ? error : 0;
 }
 
 int git_ignore__check_pathspec_for_exact_ignores(
diff --git a/libgit2/src/libgit2/ignore.h b/libgit2/src/libgit2/ignore.h
index aa5ca62b..7a57e49b 100644
--- a/libgit2/src/libgit2/ignore.h
+++ b/libgit2/src/libgit2/ignore.h
@@ -33,6 +33,7 @@ typedef struct {
 	size_t dir_root; /* offset in dir to repo root */
 	int ignore_case;
 	int depth;
+	git_match_budget budget; /* of the matches of one walk, or one question */
 } git_ignores;
 
 extern int git_ignore__for_path(
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 8cd80bc1..b3f508ea 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -839,7 +839,9 @@ int git_index_write(git_index *index)
 	git_indexwriter writer = GIT_INDEXWRITER_INIT;
 	int error;
 
-	truncate_racily_clean(index);
+	/* racy entries that could not be looked at must not be written as clean */
+	if ((error = truncate_racily_clean(index)) == GIT_EMATCHLIMIT)
+		return error;
 
 	if ((error = git_indexwriter_init(&writer, index)) == 0 &&
 		(error = git_indexwriter_commit(&writer)) == 0)
@@ -874,7 +876,8 @@ int git_index__write_if_unmodified(git_index *index)
 	bool exists;
 	int error;
 
-	truncate_racily_clean(index);
+	if ((error = truncate_racily_clean(index)) == GIT_EMATCHLIMIT)
+		return error;
 
 	if ((error = git_indexwriter_init(&writer, index)) < 0)
 		goto done;
diff --git a/libgit2/src/libgit2/iterator.c b/libgit2/src/libgit2/iterator.c
index 9fd211f2..120164fd 100644
--- a/libgit2/src/libgit2/iterator.c
+++ b/libgit2/src/libgit2/iterator.c
@@ -1143,22 +1143,22 @@ static int filesystem_iterator_is_submodule(
 	return 0;
 }
 
-static void filesystem_iterator_frame_push_ignores(
+static int filesystem_iterator_frame_push_ignores(
 	filesystem_iterator *iter,
 	filesystem_iterator_entry *frame_entry,
 	filesystem_iterator_frame *new_frame)
 {
 	filesystem_iterator_frame *previous_frame;
 	const char *path = frame_entry ? frame_entry->path : "";
+	int error;
 
 	if (!iterator__honor_ignores(&iter->base))
-		return;
+		return 0;
 
-	if (git_ignore__lookup(&new_frame->is_ignored,
-			&iter->ignores, path, GIT_DIR_FLAG_TRUE) < 0) {
-		git_error_clear();
-		new_frame->is_ignored = GIT_IGNORE_NOTFOUND;
-	}
+	/* a rule that cannot be asked is never "not ignored": the walk ends */
+	if ((error = git_ignore__lookup(&new_frame->is_ignored,
+			&iter->ignores, path, GIT_DIR_FLAG_TRUE)) < 0)
+		return error;
 
 	/* if this is not the top level directory... */
 	if (frame_entry) {
@@ -1173,8 +1173,15 @@ static void filesystem_iterator_frame_push_ignores(
 		if (new_frame->is_ignored <= GIT_IGNORE_NOTFOUND)
 			new_frame->is_ignored = previous_frame->is_ignored;
 
-		git_ignore__push_dir(&iter->ignores, relative_path);
+		/* (a folder without a file of rules is no error) */
+		if ((error = git_ignore__push_dir(&iter->ignores, relative_path)) < 0) {
+			if (error != GIT_ENOTFOUND)
+				return error;
+			git_error_clear();
+		}
 	}
+
+	return 0;
 }
 
 static void filesystem_iterator_frame_pop_ignores(
@@ -1399,7 +1406,11 @@ static int filesystem_iterator_frame_push(
 		goto done;
 
 	/* check if this directory is ignored */
-	filesystem_iterator_frame_push_ignores(iter, frame_entry, new_frame);
+	if ((error = filesystem_iterator_frame_push_ignores(iter, frame_entry, new_frame)) < 0) {
+		git_pool_clear(&new_frame->entry_pool);
+		git_vector_dispose(&new_frame->entries);
+		goto done;
+	}
 
 	while ((error = git_fs_path_diriter_next(&diriter)) == 0) {
 		iterator_pathlist_search_t pathlist_match = ITERATOR_PATHLIST_FULL;
@@ -1728,15 +1739,16 @@ GIT_INLINE(git_dir_flag) entry_dir_flag(git_index_entry *entry)
 #endif
 }
 
-static void filesystem_iterator_update_ignored(filesystem_iterator *iter)
+static int filesystem_iterator_update_ignored(filesystem_iterator *iter)
 {
 	filesystem_iterator_frame *frame;
 	git_dir_flag dir_flag = entry_dir_flag(&iter->entry);
+	int error;
 
-	if (git_ignore__lookup(&iter->current_is_ignored,
-			&iter->ignores, iter->entry.path, dir_flag) < 0) {
-		git_error_clear();
-		iter->current_is_ignored = GIT_IGNORE_NOTFOUND;
+	if ((error = git_ignore__lookup(&iter->current_is_ignored,
+			&iter->ignores, iter->entry.path, dir_flag)) < 0) {
+		iter->current_is_ignored = GIT_IGNORE_UNCHECKED;
+		return error;
 	}
 
 	/* use ignore from containing frame stack */
@@ -1744,18 +1756,23 @@ static void filesystem_iterator_update_ignored(filesystem_iterator *iter)
 		frame = filesystem_iterator_current_frame(iter);
 		iter->current_is_ignored = frame->is_ignored;
 	}
+
+	return 0;
 }
 
-GIT_INLINE(bool) filesystem_iterator_current_is_ignored(
+GIT_INLINE(int) filesystem_iterator_current_is_ignored(
 	filesystem_iterator *iter)
 {
-	if (iter->current_is_ignored == GIT_IGNORE_UNCHECKED)
-		filesystem_iterator_update_ignored(iter);
+	int error;
+
+	if (iter->current_is_ignored == GIT_IGNORE_UNCHECKED &&
+	    (error = filesystem_iterator_update_ignored(iter)) < 0)
+		return error;
 
 	return (iter->current_is_ignored == GIT_IGNORE_TRUE);
 }
 
-bool git_iterator_current_is_ignored(git_iterator *i)
+int git_iterator_current_is_ignored(git_iterator *i)
 {
 	filesystem_iterator *iter = NULL;
 
@@ -1806,7 +1823,9 @@ static int filesystem_iterator_advance_over(
 		return error;
 
 	if (!S_ISDIR(entry->mode)) {
-		if (filesystem_iterator_current_is_ignored(iter))
+		if ((error = filesystem_iterator_current_is_ignored(iter)) < 0)
+			return error;
+		if (error)
 			*status = GIT_ITERATOR_STATUS_IGNORED;
 
 		return filesystem_iterator_advance(out, i);
@@ -1832,7 +1851,14 @@ static int filesystem_iterator_advance_over(
 		GIT_ITERATOR_STATUS_FILTERED : GIT_ITERATOR_STATUS_EMPTY;
 
 	while (entry && !iter->base.prefixcomp(entry->path, base)) {
-		if (filesystem_iterator_current_is_ignored(iter)) {
+		int ignored = filesystem_iterator_current_is_ignored(iter);
+
+		if (ignored < 0) {
+			error = ignored;
+			break;
+		}
+
+		if (ignored) {
 			/* if we found an explicitly ignored item, then update from
 			 * EMPTY to IGNORED
 			 */
diff --git a/libgit2/src/libgit2/iterator.h b/libgit2/src/libgit2/iterator.h
index 7963ce7e..1e067f5e 100644
--- a/libgit2/src/libgit2/iterator.h
+++ b/libgit2/src/libgit2/iterator.h
@@ -275,7 +275,8 @@ extern int git_iterator_current_tree_entry(
 extern int git_iterator_current_parent_tree(
 	const git_tree **tree_out, git_iterator *iter, size_t depth);
 
-extern bool git_iterator_current_is_ignored(git_iterator *iter);
+/* 1, 0, or an error when the rules cannot be asked */
+extern int git_iterator_current_is_ignored(git_iterator *iter);
 
 extern bool git_iterator_current_tree_is_ignored(git_iterator *iter);
 
diff --git a/libgit2/src/libgit2/pathspec.c b/libgit2/src/libgit2/pathspec.c
index 26684c08..8e9329e1 100644
--- a/libgit2/src/libgit2/pathspec.c
+++ b/libgit2/src/libgit2/pathspec.c
@@ -448,10 +448,18 @@ static int pathspec_match_from_iterator(
 		}
 
 		/* check if path is ignored and untracked */
-		if (index != NULL &&
-			git_iterator_current_is_ignored(iter) &&
-			git_index__find_pos(NULL, index, entry->path, 0, GIT_INDEX_STAGE_ANY) < 0)
-			continue;
+		if (index != NULL) {
+			int ignored = git_iterator_current_is_ignored(iter);
+
+			if (ignored < 0) {
+				error = ignored;
+				goto done;
+			}
+
+			if (ignored &&
+			    git_index__find_pos(NULL, index, entry->path, 0, GIT_INDEX_STAGE_ANY) < 0)
+				continue;
+		}
 
 		/* mark the matched pattern as used */
 		used_ct += pathspec_mark_pattern(&used_patterns, pos);
diff --git a/libgit2/src/libgit2/status.c b/libgit2/src/libgit2/status.c
index edf2c6d9..a2945f1d 100644
--- a/libgit2/src/libgit2/status.c
+++ b/libgit2/src/libgit2/status.c
@@ -487,6 +487,7 @@ struct status_file_info {
 	unsigned int status;
 	int wildmatch_flags;
 	int ambiguous;
+	git_match_budget budget;
 };
 
 static int get_one_status(const char *path, unsigned int status, void *data)
@@ -499,9 +500,16 @@ static int get_one_status(const char *path, unsigned int status, void *data)
 
 	strcomp = (sfi->wildmatch_flags & WM_CASEFOLD) ? git__strcasecmp : git__strcmp;
 
-	if (sfi->count > 1 ||
-		(strcomp(sfi->expected, path) != 0 &&
-		 wildmatch(sfi->expected, path, sfi->wildmatch_flags) != 0))
+	if (sfi->count == 1 && strcomp(sfi->expected, path) != 0) {
+		int matched = wildmatch_pooled(sfi->expected, path, sfi->wildmatch_flags, &sfi->budget);
+
+		if (matched < 0)
+			return matched;
+		if (matched != WM_MATCH)
+			sfi->ambiguous = true;
+	}
+
+	if (sfi->count > 1 || sfi->ambiguous)
 	{
 		sfi->ambiguous = true;
 		return GIT_EAMBIGUOUS; /* git_error_set will be done by caller */
diff --git a/libgit2/src/libgit2/submodule.c b/libgit2/src/libgit2/submodule.c
index 11751a9c..8400d09f 100644
--- a/libgit2/src/libgit2/submodule.c
+++ b/libgit2/src/libgit2/submodule.c
@@ -74,7 +74,7 @@ static int submodule_load_each(const git_config_entry *entry, void *payload);
 static int submodule_read_config(git_submodule *sm, git_config *cfg);
 static int submodule_load_from_wd_lite(git_submodule *);
 static void submodule_get_index_status(unsigned int *, git_submodule *);
-static void submodule_get_wd_status(unsigned int *, git_submodule *, git_repository *, git_submodule_ignore_t);
+static int submodule_get_wd_status(unsigned int *, git_submodule *, git_repository *, git_submodule_ignore_t);
 static void submodule_update_from_index_entry(git_submodule *sm, const git_index_entry *ie);
 static void submodule_update_from_head_data(git_submodule *sm, mode_t mode, const git_oid *id);
 static int path_is_valid(git_repository *repo, const char *path);
@@ -1850,6 +1850,7 @@ int git_submodule__status(
 	git_submodule_ignore_t ign)
 {
 	unsigned int status;
+	int error;
 	git_repository *smrepo = NULL;
 
 	if (ign == GIT_SUBMODULE_IGNORE_UNSPECIFIED)
@@ -1894,10 +1895,13 @@ int git_submodule__status(
 	status = GIT_SUBMODULE_STATUS__CLEAR_INTERNAL(sm->flags);
 
 	submodule_get_index_status(&status, sm);
-	submodule_get_wd_status(&status, sm, smrepo, ign);
+	error = submodule_get_wd_status(&status, sm, smrepo, ign);
 
 	git_repository_free(smrepo);
 
+	if (error < 0)
+		return error;
+
 	*out_status = status;
 
 	submodule_copy_oid_maybe(out_head_id, &sm->head_oid,
@@ -2424,12 +2428,13 @@ static void submodule_get_index_status(unsigned int *status, git_submodule *sm)
 }
 
 
-static void submodule_get_wd_status(
+static int submodule_get_wd_status(
 	unsigned int *status,
 	git_submodule *sm,
 	git_repository *sm_repo,
 	git_submodule_ignore_t ign)
 {
+	int error;
 	const git_oid *index_oid = git_submodule_index_id(sm);
 	const git_oid *wd_oid =
 		(sm->flags & GIT_SUBMODULE_STATUS__WD_OID_VALID) ? &sm->wd_oid : NULL;
@@ -2456,7 +2461,7 @@ static void submodule_get_wd_status(
 
 	/* if we have no repo, then we're done */
 	if (!sm_repo)
-		return;
+		return 0;
 
 	/* the diffs below could be optimized with an early termination
 	 * option to the git_diff functions, but for now this is sufficient
@@ -2476,9 +2481,13 @@ static void submodule_get_wd_status(
 		git_error_clear();
 	else {
 		/* perform head to index diff on submodule */
-		if (git_diff_tree_to_index(&diff, sm_repo, sm_head, index, &opt) < 0)
+		if ((error = git_diff_tree_to_index(&diff, sm_repo, sm_head, index, &opt)) < 0) {
+			if (error == GIT_EMATCHLIMIT) {
+				git_tree_free(sm_head);
+				return error;
+			}
 			git_error_clear();
-		else {
+		} else {
 			if (git_diff_num_deltas(diff) > 0)
 				*status |= GIT_SUBMODULE_STATUS_WD_INDEX_MODIFIED;
 			git_diff_free(diff);
@@ -2489,9 +2498,12 @@ static void submodule_get_wd_status(
 	}
 
 	/* perform index-to-workdir diff on submodule */
-	if (git_diff_index_to_workdir(&diff, sm_repo, index, &opt) < 0)
+	if ((error = git_diff_index_to_workdir(&diff, sm_repo, index, &opt)) < 0) {
+		/* a state that was not decided is never "unchanged" */
+		if (error == GIT_EMATCHLIMIT)
+			return error;
 		git_error_clear();
-	else {
+	} else {
 		size_t untracked =
 			git_diff_num_deltas_of_type(diff, GIT_DELTA_UNTRACKED);
 
@@ -2504,4 +2516,6 @@ static void submodule_get_wd_status(
 		git_diff_free(diff);
 		diff = NULL;
 	}
+
+	return 0;
 }
diff --git a/libgit2/src/util/wildmatch.c b/libgit2/src/util/wildmatch.c
index e34aa07f..8fc8734e 100644
--- a/libgit2/src/util/wildmatch.c
+++ b/libgit2/src/util/wildmatch.c
@@ -333,3 +333,24 @@ int wildmatch_within(const char *pattern, const char *text, unsigned int flags,
 
 	return (result != WM_MATCH && !*steps) ? WM_GIVEN_UP : result;
 }
+
+int wildmatch_pooled(const char *pattern, const char *text, unsigned int flags, git_match_budget *budget)
+{
+	size_t pool = budget->pool ? budget->pool : WM_POOL;
+	size_t left = budget->taken < pool ? pool - budget->taken : 0;
+	/* free: far more than a pattern without many stars needs */
+	size_t own = 1000 + 16 * (strlen(pattern) + strlen(text));
+	size_t steps = own + left;
+	int result = wildmatch_within(pattern, text, flags, &steps);
+
+	if (own + left - steps > own)
+		budget->taken += own + left - steps - own;
+
+	if (result == WM_GIVEN_UP) {
+		budget->taken = pool;
+		git_error_set(GIT_ERROR_MATCHLIMIT, "a pattern match is not decided within its bound");
+		return GIT_EMATCHLIMIT;
+	}
+
+	return result == WM_MATCH ? WM_MATCH : WM_NOMATCH;
+}
diff --git a/libgit2/src/util/wildmatch.h b/libgit2/src/util/wildmatch.h
index 703c1304..64f4d5ce 100644
--- a/libgit2/src/util/wildmatch.h
+++ b/libgit2/src/util/wildmatch.h
@@ -27,4 +27,24 @@ int wildmatch(const char *pattern, const char *text, unsigned int flags);
  */
 int wildmatch_within(const char *pattern, const char *text, unsigned int flags, size_t *steps);
 
+/*
+ * What the matches of one walk, one file or one question may take together
+ * beyond what each takes for free (ignore rules, attributes, a status of one
+ * path). Zeroed: nothing taken yet, and the usual pool.
+ */
+typedef struct {
+	size_t taken;
+	size_t pool;
+} git_match_budget;
+
+#define WM_POOL 20000000
+#define WM_POOL_SINGLE 2000000
+
+/*
+ * WM_MATCH or WM_NOMATCH; GIT_EMATCHLIMIT with the error set when the match
+ * takes more than its own allowance and what is left in the pool. An answer
+ * that is given up is never "no match".
+ */
+int wildmatch_pooled(const char *pattern, const char *text, unsigned int flags, git_match_budget *budget);
+
 #endif
```

### 48. deps/reftable/writer.c and reftable-system.h, util/posix.h (a table is flushed with its end)

A table was flushed before its footer, its last 68 bytes (72 with SHA-256), was written. After a power cut a new table could lack
its end, and then no reference of the store can be read. Git 2.56.1 does the same; Git 2.98.0 writes the footer first. Now the
footer is written and then the table is flushed, also for the table that takes the place of several.

How a table and `tables.list` are flushed is asked of the application, as for the other files (patch 34), with a kind of their
own, `P_FSYNC_TABLE`. Without an application's answer they are always flushed, as before. The app's answer is: always, in the
way `core.fsyncMethod` says (the engine writes no reftable yet, so no user meets this today); Git does so only when `core.fsync` names references. The order after it was right already: the
table gets its name, the list is written beside the old one and flushed, and is renamed last. The folder is not flushed, as with
the other references, and as in Git.

Tests: `cargo test -p sgd_core --test native_flush_rules a_reftable_is_flushed_with_its_end`.

```diff
diff --git a/libgit2/deps/reftable/reftable-system.h b/libgit2/deps/reftable/reftable-system.h
index fd96ac91..96f77a32 100644
--- a/libgit2/deps/reftable/reftable-system.h
+++ b/libgit2/deps/reftable/reftable-system.h
@@ -34,7 +34,16 @@
 #  define chmod(path, mode) p_chmod(path, mode)
 #endif
 
-#define fsync(fd) p_fsync(fd)
+/*
+ * Simple Git Desktop: the application says how a table and the list of tables
+ * are flushed. See third_party/libgit2-sys/README.md, patches 34 and 48.
+ */
+GIT_INLINE(int) reftable_flush(int fd)
+{
+	int how = p_fsync_wanted(P_FSYNC_TABLE, P_FSYNC_HOW_FILE);
+	return (how & P_FSYNC_HOW_FILE) ? p_fsync_how(fd, how) : 0;
+}
+#define fsync(fd) reftable_flush(fd)
 
 #define poll(fds, fds_len, timeout) p_poll(fds, fds_len, timeout)
 
diff --git a/libgit2/deps/reftable/writer.c b/libgit2/deps/reftable/writer.c
index 073b9bbd..dc0c30cf 100644
--- a/libgit2/deps/reftable/writer.c
+++ b/libgit2/deps/reftable/writer.c
@@ -775,16 +775,22 @@ int reftable_writer_close(struct reftable_writer *w)
 	reftable_put_be32(p, crc32(0, footer, p - footer));
 	p += 4;
 
+	/*
+	 * Simple Git Desktop: the footer is written before the table is flushed.
+	 * It came after, so a power cut could leave a table without its end, and
+	 * such a store cannot be read.
+	 * See third_party/libgit2-sys/README.md, patch 48.
+	 */
+	err = padded_write(w, footer, footer_size(writer_version(w)), 0);
+	if (err < 0)
+		goto done;
+
 	err = w->flush(w->write_arg);
 	if (err < 0) {
 		err = REFTABLE_IO_ERROR;
 		goto done;
 	}
 
-	err = padded_write(w, footer, footer_size(writer_version(w)), 0);
-	if (err < 0)
-		goto done;
-
 	if (empty_table) {
 		err = REFTABLE_EMPTY_TABLE_ERROR;
 		goto done;
diff --git a/libgit2/src/util/posix.h b/libgit2/src/util/posix.h
index b81053f8..b0c76566 100644
--- a/libgit2/src/util/posix.h
+++ b/libgit2/src/util/posix.h
@@ -160,6 +160,7 @@ extern size_t p_fsync__cnt;
 #define P_FSYNC_REFERENCE 3 /* a loose reference, packed-refs */
 #define P_FSYNC_REFLOG    4
 #define P_FSYNC_INDEX     5
+#define P_FSYNC_TABLE     6 /* a reftable, tables.list (patch 48) */
 
 #define P_FSYNC_HOW_FILE     (1 << 0) /* the file */
 #define P_FSYNC_HOW_FOLDER   (1 << 1) /* the folder it is renamed into */
```

### 52. transports/http.c, httpclient.c, httpclient.h and winhttp.c (when a server that limits requests may be asked again)

libgit2 reports a 429 (Too Many Requests) as any other status it does not expect, without the server's `Retry-After`, and without
saying which request it was the answer to. Git asks again after such an answer (`http.maxRetries`). The engine does that
(`crates/sgd_core/src/network_retry.rs`), and has to know both.

For a 429 to the first question of a connection (the GET for the references, which changes nothing on the server) the message
of the error ends in ` [first question; Retry-After: ...]`. `Retry-After` is at most 64 printable ASCII characters; a longer
one, or one with anything else in it, counts as none. The engine cuts that part off in every case, so nobody sees it. A 429 to a
POST has no such ending, and is never repeated.

WinHTTP does not say whether an answer to CONNECT came from a proxy: with a proxy for https the ending is left out there, and
nothing is repeated.

Test: `cargo test -p sgd_core --test native_http_retries` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`).

```diff
--- a/libgit2/src/libgit2/transports/http.c
+++ b/libgit2/src/libgit2/transports/http.c
@@ -312,6 +312,16 @@ static int handle_response(
 		return GIT_EAUTH;
 	}
 
+	/*
+	 * Simple Git Desktop: a server that limits requests says when it takes the first question, which changes nothing there,
+	 * again. The caller reads the part in brackets and cuts it off. No other request gets it.
+	 */
+	if (response->status == GIT_HTTP_STATUS_TOO_MANY_REQUESTS && stream->service->initial) {
+		git_error_set(GIT_ERROR_HTTP, "unexpected http status code: %d [first question; Retry-After: %s]",
+			response->status, response->retry_after);
+		return -1;
+	}
+
 	if (response->status != GIT_HTTP_STATUS_OK) {
 		git_error_set(GIT_ERROR_HTTP, "unexpected http status code: %d", response->status);
 		return -1;
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -170,6 +170,28 @@ void git_http_response_dispose(git_http_response *response)
 	memset(response, 0, sizeof(git_http_response));
 }
 
+/*
+ * Simple Git Desktop: a server's Retry-After becomes part of an error message (see handle_response in http.c), so only a
+ * short text of printable characters is kept. Anything else counts as no header. The last one counts.
+ */
+static void keep_retry_after(git_http_response *response, git_str *value)
+{
+	size_t i;
+
+	response->retry_after[0] = '\0';
+
+	if (value->size > GIT_HTTP_RETRY_AFTER_MAX)
+		return;
+
+	for (i = 0; i < value->size; i++) {
+		if (value->ptr[i] < 0x20 || value->ptr[i] > 0x7e)
+			return;
+	}
+
+	memcpy(response->retry_after, value->ptr, value->size);
+	response->retry_after[value->size] = '\0';
+}
+
 static int on_header_complete(git_http_parser *parser)
 {
 	http_parser_context *ctx = (http_parser_context *) parser->data;
@@ -230,6 +252,8 @@ static int on_header_complete(git_http_parser *parser)
 
 		response->location = git__strndup(value->ptr, value->size);
 		GIT_ERROR_CHECK_ALLOC(response->location);
+	} else if (!strcasecmp("Retry-After", name->ptr)) {
+		keep_retry_after(response, value);
 	}
 
 	return 0;
--- a/libgit2/src/libgit2/transports/httpclient.h
+++ b/libgit2/src/libgit2/transports/httpclient.h
@@ -20,6 +20,10 @@
 #define GIT_HTTP_PERMANENT_REDIRECT                   308
 #define GIT_HTTP_STATUS_UNAUTHORIZED                  401
 #define GIT_HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED 407
+#define GIT_HTTP_STATUS_TOO_MANY_REQUESTS             429
+
+/* Simple Git Desktop: the longest text of a Retry-After header that is kept */
+#define GIT_HTTP_RETRY_AFTER_MAX 64
 
 typedef struct git_http_client git_http_client;
 
@@ -58,6 +62,7 @@ typedef struct {
 	char *content_type;
 	size_t content_length;
 	char *location;
+	char retry_after[GIT_HTTP_RETRY_AFTER_MAX + 1]; /**< Simple Git Desktop: printable, or empty */
 
 	/* Authentication headers */
 	unsigned server_auth_schemetypes; /**< Schemes requested by remote */
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -1613,6 +1613,42 @@ replay:
 			}
 		}
 
+		/*
+		 * Simple Git Desktop: as in http.c, a server that limits requests says when it takes the first question again (the
+		 * only GET). A proxy's answer to CONNECT can't be told apart from the server's here, so with a proxy for https
+		 * nothing is said.
+		 */
+		if (status_code == 429 && s->verb == get_verb &&
+		    !(t->proxy.url.host && !git__strcmp(t->server.url.scheme, "https"))) {
+			wchar_t header[65];
+			char retry_after[65];
+			DWORD header_length = sizeof(header), index = 0, i;
+
+			retry_after[0] = '\0';
+
+			/* the last one counts; one that is long or not printable counts as none */
+			for (;;) {
+				BOOL fits = WinHttpQueryHeaders(s->request, WINHTTP_QUERY_RETRY_AFTER,
+					WINHTTP_HEADER_NAME_BY_INDEX, header, &header_length, &index);
+
+				if (!fits) {
+					if (GetLastError() == ERROR_INSUFFICIENT_BUFFER)
+						retry_after[0] = '\0';
+					break;
+				}
+
+				for (i = 0; i < header_length / sizeof(wchar_t) && header[i] >= 0x20 && header[i] <= 0x7e; i++)
+					retry_after[i] = (char)header[i];
+
+				retry_after[i == header_length / sizeof(wchar_t) ? i : 0] = '\0';
+				header_length = sizeof(header);
+			}
+
+			git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu [first question; Retry-After: %s]",
+				status_code, retry_after);
+			return -1;
+		}
+
 		if (HTTP_STATUS_OK != status_code) {
 			git_error_set(GIT_ERROR_HTTP, "request failed with status code: %lu", status_code);
 			return -1;
```

### 56. grafts.c (the lines of `info/grafts` and `shallow` mean what they mean to Git)

libgit2 reads both files when it opens a repository, and stopped at lines that Git accepts: in `info/grafts` a comment, an empty
line, a tab, a line end of Windows or a bad line, in `shallow` a line end of Windows or text behind the id. Such a repository could not be opened.
Of two lines for one commit in `info/grafts` the last one counted; with Git it is the first. An empty line in `shallow`, or one that does not
begin with an id, is an error with Git too; the message now names the line and the file, and the file is read again the next time.

Tests: `cargo test -p sgd_core --lib odd_lines_of_grafts_and_shallow_mean_what_they_mean_to_git`.

```diff
diff --git a/libgit2/src/libgit2/grafts.c b/libgit2/src/libgit2/grafts.c
index d31b4efd..261cbe46 100644
--- a/libgit2/src/libgit2/grafts.c
+++ b/libgit2/src/libgit2/grafts.c
@@ -25,6 +25,9 @@ struct git_grafts {
 	/* File backing the graft. NULL if it's an in-memory graft */
 	char *path;
 	unsigned char path_checksum[GIT_HASH_SHA256_SIZE];
+
+	/* The file is `shallow`, which has rules of its own */
+	bool shallow;
 };
 
 int git_grafts_new(git_grafts **out, git_oid_t oid_type)
@@ -57,6 +60,7 @@ int git_grafts_open(
 
 	grafts->path = git__strdup(path);
 	GIT_ERROR_CHECK_ALLOC(grafts->path);
+	grafts->shallow = !git__suffixcmp(path, "/shallow");
 
 	if ((error = git_grafts_refresh(grafts)) < 0)
 		goto error;
@@ -139,43 +143,68 @@ cleanup:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: the lines mean what they mean to Git. In `shallow` a line
+ * begins with an id, and what follows it does not matter. In `info/grafts` one
+ * space or tab stands between the ids, the first line for a commit counts, and
+ * comments, empty lines and bad ones do not.
+ * See README.md, patch 56.
+ */
 int git_grafts_parse(git_grafts *grafts, const char *buf, size_t len)
 {
 	git_array_oid_t parents = GIT_ARRAY_INIT;
-	git_parse_ctx parser;
-	int error;
+	size_t hexsize = git_oid_hexsize(grafts->oid_type), number = 0;
+	const char *line, *eol, *next, *at, *end = buf + len;
+	int error = 0;
 
 	git_grafts_clear(grafts);
 
-	if ((error = git_parse_ctx_init(&parser, buf, len)) < 0)
-		goto error;
-
-	for (; parser.remain_len; git_parse_advance_line(&parser)) {
-		git_oid graft_oid;
-
-		if ((error = git_parse_advance_oid(&graft_oid, &parser, grafts->oid_type)) < 0) {
-			git_error_set(GIT_ERROR_GRAFTS, "invalid graft OID at line %" PRIuZ, parser.line_num);
-			goto error;
+	for (line = buf; !error && line < end; line = next) {
+		git_oid oid, *parent;
+		bool good;
+
+		number++;
+		eol = memchr(line, '\n', end - line);
+		next = eol ? eol + 1 : end;
+		eol = eol ? eol : end;
+		at = line + hexsize;
+
+		if (!grafts->shallow) {
+			while (eol > line && git__isspace(eol[-1]))
+				eol--;
+			if (eol == line || *line == '#')
+				continue;
 		}
 
-		while (parser.line_len && git_parse_advance_expected(&parser, "\n", 1) != 0) {
-			git_oid *id = git_array_alloc(parents);
-			GIT_ERROR_CHECK_ALLOC(id);
+		good = (size_t)(eol - line) >= hexsize &&
+			!git_oid_from_prefix(&oid, line, hexsize, grafts->oid_type);
 
-			if ((error = git_parse_advance_expected(&parser, " ", 1)) < 0 ||
-			    (error = git_parse_advance_oid(id, &parser, grafts->oid_type)) < 0) {
-				git_error_set(GIT_ERROR_GRAFTS, "invalid parent OID at line %" PRIuZ, parser.line_num);
-				goto error;
-			}
+		if (grafts->shallow && !good) {
+			git_error_set(GIT_ERROR_GRAFTS, "line %" PRIuZ
+				" of %s does not begin with the id of a commit",
+				number, grafts->path);
+			error = -1;
+			break;
 		}
 
-		if ((error = git_grafts_add(grafts, &graft_oid, parents)) < 0)
-			goto error;
-
 		git_array_clear(parents);
+		while (!grafts->shallow && good && at < eol) {
+			good = git__isspace(*at) && (size_t)(eol - at) > hexsize;
+			if (good && (parent = git_array_alloc(parents)) == NULL)
+				error = -1;
+			good = good && !error && !git_oid_from_prefix(
+				parent, at + 1, hexsize, grafts->oid_type);
+			at += hexsize + 1;
+		}
+
+		if (good && !git_grafts_oidmap_contains(&grafts->commits, &oid))
+			error = git_grafts_add(grafts, &oid, parents);
 	}
 
-error:
+	/* (a file that was not taken is read again) */
+	if (error)
+		memset(grafts->path_checksum, 0, sizeof(grafts->path_checksum));
+
 	git_array_clear(parents);
 	return error;
 }
```

### 57. indexer.c, odb.c and odb_pack.c (the pack of a promisor remote gets its `.promisor` file)

A partial clone lacks objects that its remote has. Git puts a file `pack-<id>.promisor` beside each pack from
that remote, and takes what such a pack needs and lacks as promised, not as missing. libgit2 wrote no such file: `git fsck` then
reported missing files. New: `git_odb_set_promisor`, declared in `lib.rs`. While it is set, each pack written with
`git_odb_write_pack`, as a fetch does, gets the file, empty.

It is written before the index gets its name, so whoever sees the pack sees the file too. When the pack then cannot be stored,
the file is removed, unless it was there before. After a crash between the two it may stay alone; `git fsck`, `git fetch` and `git gc` go on
as before then, and `git count-objects -v` names it.

Tests: `cargo test -p sgd_core --test native_built_on`.

```diff
diff --git a/libgit2/include/git2/odb.h b/libgit2/include/git2/odb.h
index 8a655a71..bc4c2fbc 100644
--- a/libgit2/include/git2/odb.h
+++ b/libgit2/include/git2/odb.h
@@ -501,6 +501,16 @@ GIT_EXTERN(int) git_odb_write_pack(
 	git_indexer_progress_cb progress_cb,
 	void *payload);
 
+/**
+ * Say whether the packs that are written from now on (`git_odb_write_pack`)
+ * come from a remote that has the objects that are missing here, as in a
+ * partial clone. Each gets the empty file `pack-<id>.promisor` beside it.
+ *
+ * @param odb object database that the packs are written to
+ * @param promisor non-zero when they do
+ */
+GIT_EXTERN(void) git_odb_set_promisor(git_odb *odb, int promisor);
+
 /**
  * Write a `multi-pack-index` file from all the `.pack` files in the ODB.
  *
diff --git a/libgit2/src/libgit2/indexer.c b/libgit2/src/libgit2/indexer.c
index 81aba404..4880148d 100644
--- a/libgit2/src/libgit2/indexer.c
+++ b/libgit2/src/libgit2/indexer.c
@@ -43,7 +43,9 @@ struct git_indexer {
 		pack_committed :1,
 		have_stream :1,
 		have_delta :1,
-		do_verify :1;
+		do_verify :1,
+		promisor :1; /* Simple Git Desktop: README.md, patch 57 */
+	char *promisor_made; /* the file, until the pack is in its place */
 	int fsync_how; /* Simple Git Desktop: README.md, patch 34 */
 	git_oid_t oid_type;
 	struct git_pack_header hdr;
@@ -978,6 +980,41 @@ static int index_path(git_str *path, git_indexer *idx, const char *suffix)
 	return git_str_oom(path) ? -1 : 0;
 }
 
+void git_indexer__set_promisor(git_indexer *idx, int promisor)
+{
+	idx->promisor = !!promisor;
+}
+
+/*
+ * The empty file that says that the pack is from a promisor remote. One that
+ * is there already belongs to the same pack, and stays whatever happens.
+ */
+static int write_promisor(git_indexer *idx)
+{
+	git_str path = GIT_STR_INIT;
+	int fd, error = -1;
+
+	if (git_str_sets(&path, idx->pack->pack_name) < 0 ||
+	    index_path(&path, idx, ".promisor") < 0)
+		goto done;
+
+	fd = p_open(path.ptr, O_WRONLY | O_CREAT | O_EXCL, idx->mode);
+
+	if (fd >= 0) {
+		idx->promisor_made = git_str_detach(&path);
+		error = p_close(fd);
+	} else if (errno == EEXIST) {
+		error = 0;
+	}
+
+	if (error < 0)
+		git_error_set(GIT_ERROR_OS, "failed to write the promisor file of the pack");
+
+done:
+	git_str_dispose(&path);
+	return error;
+}
+
 /**
  * Rewind the packfile by the trailer, as we might need to fix the
  * packfile by injecting objects at the tail and must overwrite it.
@@ -1388,6 +1425,10 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 	if (index_path(&filename, idx, ".idx") < 0)
 		goto on_error;
 
+	/* Before the index: with it, others see the pack */
+	if (idx->promisor && write_promisor(idx) < 0)
+		goto on_error;
+
 	/* Commit file */
 	if (git_filebuf_commit_at(&index_file, filename.ptr) < 0)
 		goto on_error;
@@ -1468,6 +1509,10 @@ void git_indexer_free(git_indexer *idx)
 
 	git_vector_dispose_deep(&idx->deltas);
 
+	if (idx->promisor_made && !idx->pack_committed)
+		p_unlink(idx->promisor_made);
+	git__free(idx->promisor_made);
+
 	git_packfile_free(idx->pack, !idx->pack_committed);
 
 	iter = GIT_HASHMAP_ITER_INIT;
diff --git a/libgit2/src/libgit2/indexer.h b/libgit2/src/libgit2/indexer.h
index 8ee6115a..a83220bf 100644
--- a/libgit2/src/libgit2/indexer.h
+++ b/libgit2/src/libgit2/indexer.h
@@ -12,5 +12,6 @@
 #include "git2/indexer.h"
 
 extern void git_indexer__set_fsync(git_indexer *idx, int do_fsync);
+extern void git_indexer__set_promisor(git_indexer *idx, int promisor);
 
 #endif
diff --git a/libgit2/src/libgit2/odb.c b/libgit2/src/libgit2/odb.c
index b30431bb..29d4dc8f 100644
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1660,6 +1660,11 @@ int git_odb_write_pack(struct git_odb_writepack **out, git_odb *db, git_indexer_
 	return error;
 }
 
+void git_odb_set_promisor(git_odb *odb, int promisor)
+{
+	odb->promisor = !!promisor;
+}
+
 int git_odb_write_multi_pack_index(git_odb *db)
 {
 	size_t i, writes = 0;
diff --git a/libgit2/src/libgit2/odb.h b/libgit2/src/libgit2/odb.h
index a7e95188..8e64b078 100644
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -52,6 +52,7 @@ struct git_odb {
 	git_cache own_cache;
 	git_commit_graph *cgraph;
 	unsigned int do_fsync :1;
+	unsigned int promisor :1; /* Simple Git Desktop: README.md, patch 57 */
 };
 
 typedef enum {
diff --git a/libgit2/src/libgit2/odb_pack.c b/libgit2/src/libgit2/odb_pack.c
index de8a560f..983afe2b 100644
--- a/libgit2/src/libgit2/odb_pack.c
+++ b/libgit2/src/libgit2/odb_pack.c
@@ -10,6 +10,7 @@
 #include <zlib.h>
 #include "git2/repository.h"
 #include "git2/indexer.h"
+#include "indexer.h"
 #include "git2/sys/odb_backend.h"
 #include "delta.h"
 #include "futils.h"
@@ -755,6 +756,8 @@ static int pack_backend__writepack(struct git_odb_writepack **out,
 	if (error < 0)
 		return -1;
 
+	git_indexer__set_promisor(writepack->indexer, odb->promisor);
+
 	writepack->parent.backend = _backend;
 	writepack->parent.append = pack_backend__writepack_append;
 	writepack->parent.commit = pack_backend__writepack_commit;
```

### 60. fetch.c, remote.c, indexer.c, odb.c, odb_pack.c and pack_outside.c (what a fetch brings has to be whole)

`git_remote_download` never asks for a wanted object that is in the object store. What it leads to can be missing all the same,
and the fetch then wrote a reference to a broken history. New: `git_remote_set_ask_for_all`, declared in `lib.rs`. While it is
set, every wanted object is asked for. What the references reach is still offered to the server, so it is not sent again.

Whether something is missing is found by `sgd_core/src/connectivity.rs`; the fetch sets this for one second request.

The indexer unpacks every object once, to name it. New: `git_pack_outside_new` and `git_odb_set_pack_outside`, declared in
`lib.rs`. While it is set, the indexer also notes what each commit, folder and tag names, and strikes out what the pack turns
out to have. What is left is outside of the pack. When all of that is complete, the pack is, and nothing in it has to be
unpacked again to find that out. An object of another kind than it is named for stays noted. How often a
commit is named as a parent is counted: the parents of a commit in `shallow` do not come. `git_pack_outside_known` says no when
a pack did not come to its end or when an object could not be read; the caller looks at everything then.

Nothing changes while it is not set, and the pack and its index are the same with it.

Tests: `cargo test -p sgd_core --lib connectivity::` and `cargo test -p sgd_core --test native_whole_history`.

```diff
diff --git a/libgit2/include/git2/remote.h b/libgit2/include/git2/remote.h
index 908ae8e8..3b98ec7c 100644
--- a/libgit2/include/git2/remote.h
+++ b/libgit2/include/git2/remote.h
@@ -1045,6 +1045,15 @@ GIT_EXTERN(int) git_remote_connect_ext(
 	git_direction direction,
 	const git_remote_connect_options *opts);
 
+/**
+ * Ask for every wanted object at the next downloads, also for those that are
+ * here: what they lead to may be missing.
+ *
+ * @param remote the remote
+ * @param ask_for_all non-zero to ask for all
+ */
+GIT_EXTERN(void) git_remote_set_ask_for_all(git_remote *remote, int ask_for_all);
+
 /**
  * Download and index the packfile.
  *
diff --git a/libgit2/src/libgit2/fetch.c b/libgit2/src/libgit2/fetch.c
index 17e869e4..9558473c 100644
--- a/libgit2/src/libgit2/fetch.c
+++ b/libgit2/src/libgit2/fetch.c
@@ -103,7 +103,8 @@ static int mark_local(git_remote *remote)
 		/* If we have the object, mark it so we don't ask for it.
 		   However if we are unshallowing or changing history
 		   depth, we need to ask for it even though the head
-		   exists locally. */
+		   exists locally. The caller says so, too, when an object
+		   is here and something that it needs is not. */
 		/*
 		 * Simple Git Desktop: the first object that is missing makes
 		 * the object store look for new packs, as before. The others
@@ -111,6 +112,7 @@ static int mark_local(git_remote *remote)
 		 * once for every reference a clone or a fetch is new to.
 		 */
 		if (remote->nego.depth == GIT_FETCH_DEPTH_FULL && !cut &&
+		    !remote->ask_for_all &&
 		    git_odb_exists_ext(odb, &head->oid,
 			refreshed ? GIT_ODB_LOOKUP_NO_REFRESH : 0)) {
 			head->local = 1;
diff --git a/libgit2/src/libgit2/remote.c b/libgit2/src/libgit2/remote.c
index 9ef5ca1e..42223dc6 100644
--- a/libgit2/src/libgit2/remote.c
+++ b/libgit2/src/libgit2/remote.c
@@ -2189,6 +2189,11 @@ out:
 	return error;
 }
 
+void git_remote_set_ask_for_all(git_remote *remote, int ask_for_all)
+{
+	remote->ask_for_all = ask_for_all;
+}
+
 int git_remote_connected(const git_remote *remote)
 {
 	GIT_ASSERT_ARG(remote);
diff --git a/libgit2/src/libgit2/remote.h b/libgit2/src/libgit2/remote.h
index ddd369e1..4bb0a260 100644
--- a/libgit2/src/libgit2/remote.h
+++ b/libgit2/src/libgit2/remote.h
@@ -38,6 +38,7 @@ struct git_remote {
 	git_remote_autotag_option_t download_tags;
 	int prune_refs;
 	int passed_refspecs;
+	int ask_for_all; /* Simple Git Desktop: README.md, patch 60 */
 	git_fetch_negotiation nego;
 };
 
diff --git a/libgit2/include/git2/odb.h b/libgit2/include/git2/odb.h
index bc4c2fbc..4880f03d 100644
--- a/libgit2/include/git2/odb.h
+++ b/libgit2/include/git2/odb.h
@@ -511,6 +511,54 @@ GIT_EXTERN(int) git_odb_write_pack(
  */
 GIT_EXTERN(void) git_odb_set_promisor(git_odb *odb, int promisor);
 
+/**
+ * What the objects of new packs name that is not in their pack: when all of
+ * it is complete, so are the packs.
+ */
+typedef struct git_pack_outside git_pack_outside;
+
+/** It is named as the folder of a commit, or as a folder in a folder. */
+#define GIT_PACK_OUTSIDE_TREE 1
+/** It is named as the parent of a commit. */
+#define GIT_PACK_OUTSIDE_COMMIT 2
+/** It is named as a file, or by a tag. */
+#define GIT_PACK_OUTSIDE_ANY 4
+
+typedef int GIT_CALLBACK(git_pack_outside_cb)(
+	const git_oid *id,
+	unsigned int kinds,
+	size_t parents,
+	void *payload);
+
+/**
+ * @param out where to put it; free it with `git_pack_outside_free`
+ * @param odb the object database that will get the packs
+ * @return 0 or an error code
+ */
+GIT_EXTERN(int) git_pack_outside_new(git_pack_outside **out, git_odb *odb);
+GIT_EXTERN(void) git_pack_outside_free(git_pack_outside *outside);
+
+/**
+ * Note it for the packs that are written from now on (`git_odb_write_pack`).
+ *
+ * @param odb object database that the packs are written to
+ * @param outside where to note it, NULL for no longer. It has to live as long
+ * as it is set
+ */
+GIT_EXTERN(void) git_odb_set_pack_outside(git_odb *odb, git_pack_outside *outside);
+
+/** Whether every pack came to its end and every object could be read. */
+GIT_EXTERN(int) git_pack_outside_known(const git_pack_outside *outside);
+/** The name of the n-th pack (`pack-<name>.idx`), or NULL. */
+GIT_EXTERN(const char *) git_pack_outside_pack(const git_pack_outside *outside, size_t n);
+/** How many ids there are. */
+GIT_EXTERN(size_t) git_pack_outside_count(git_pack_outside *outside);
+/**
+ * Each id, with all that it is named as, and how often as a parent. Another
+ * pack can have it.
+ */
+GIT_EXTERN(int) git_pack_outside_foreach(git_pack_outside *outside, git_pack_outside_cb callback, void *payload);
+
 /**
  * Write a `multi-pack-index` file from all the `.pack` files in the ODB.
  *
diff --git a/libgit2/src/libgit2/indexer.c b/libgit2/src/libgit2/indexer.c
index 4880148d..27830c5a 100644
--- a/libgit2/src/libgit2/indexer.c
+++ b/libgit2/src/libgit2/indexer.c
@@ -23,6 +23,7 @@
 #include "zstream.h"
 #include "object.h"
 #include "hashmap_oid.h"
+#include "pack_outside.h"
 
 #define UINT31_MAX (0x7FFFFFFF)
 
@@ -46,6 +47,7 @@ struct git_indexer {
 		do_verify :1,
 		promisor :1; /* Simple Git Desktop: README.md, patch 57 */
 	char *promisor_made; /* the file, until the pack is in its place */
+	git_pack_outside *outside; /* Simple Git Desktop: README.md, patch 60 */
 	int fsync_how; /* Simple Git Desktop: README.md, patch 34 */
 	git_oid_t oid_type;
 	struct git_pack_header hdr;
@@ -297,8 +299,9 @@ static int hash_object_stream(git_indexer*idx, git_packfile_stream *stream)
 		if ((read = git_packfile_stream_read(stream, idx->objbuf, sizeof(idx->objbuf))) < 0)
 			break;
 
-		if (idx->do_verify)
-			git_str_put(&idx->entry_data, idx->objbuf, read);
+		if ((idx->do_verify || (idx->outside && idx->entry_type != GIT_OBJECT_BLOB)) &&
+		    git_str_put(&idx->entry_data, idx->objbuf, read) < 0)
+			return -1;
 
 		git_hash_update(&idx->hash_ctx, idx->objbuf, read);
 	} while (read > 0);
@@ -470,6 +473,31 @@ out:
 	return error;
 }
 
+void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside)
+{
+	idx->outside = outside;
+
+	if (outside)
+		git_pack_outside__begin(outside);
+}
+
+/* An object that the pack has now; `pentry` is in the list of what it has. */
+static int note_object(
+	git_indexer *idx,
+	struct git_pack_entry *pentry,
+	git_object_t type,
+	const char *data,
+	size_t len)
+{
+	pentry->type = (unsigned char)type;
+
+	if (!idx->outside)
+		return 0;
+
+	return git_pack_outside__object(idx->outside,
+		&idx->pack->idx_cache, &pentry->id, type, data, len);
+}
+
 static int store_object(git_indexer *idx)
 {
 	int i, error;
@@ -534,6 +562,10 @@ static int store_object(git_indexer *idx)
 		goto on_error;
 	}
 
+	if (note_object(idx, pentry, idx->entry_type,
+			idx->entry_data.ptr, idx->entry_data.size) < 0)
+		goto on_error;
+
 	git_oid_cpy(&entry->oid, &oid);
 
 	if (crc_object(&entry->crc, &idx->pack->mwf, entry_start, entry_size) < 0)
@@ -620,7 +652,10 @@ static int hash_and_save(git_indexer *idx, git_rawobj *obj, off64_t entry_start)
 	if (crc_object(&entry->crc, &idx->pack->mwf, entry_start, entry_size) < 0)
 		goto on_error;
 
-	return save_entry(idx, entry, pentry, entry_start);
+	if (save_entry(idx, entry, pentry, entry_start) < 0)
+		return -1;
+
+	return note_object(idx, pentry, obj->type, obj->data, obj->len);
 
 on_error:
 	git__free(pentry);
@@ -1092,7 +1127,12 @@ static int inject_object(git_indexer *idx, git_oid *id)
 	git_oid_cpy(&entry->oid, id);
 	idx->off = entry_start + hdr_len + len;
 
-	error = save_entry(idx, entry, pentry, entry_start);
+	if ((error = save_entry(idx, entry, pentry, entry_start)) == 0) {
+		error = note_object(idx, pentry, git_odb_object_type(obj), data, len);
+		/* (they are in the lists now) */
+		if (error < 0)
+			entry = NULL, pentry = NULL;
+	}
 
 cleanup:
 	if (error) {
@@ -1479,6 +1519,9 @@ int git_indexer_commit(git_indexer *idx, git_indexer_progress *stats)
 	idx->pack_committed = 1;
 
 	git_str_dispose(&filename);
+
+	if (idx->outside)
+		return git_pack_outside__end(idx->outside, idx->name);
 	return 0;
 
 on_error:
diff --git a/libgit2/src/libgit2/indexer.h b/libgit2/src/libgit2/indexer.h
index a83220bf..b67e3fb7 100644
--- a/libgit2/src/libgit2/indexer.h
+++ b/libgit2/src/libgit2/indexer.h
@@ -13,5 +13,6 @@
 
 extern void git_indexer__set_fsync(git_indexer *idx, int do_fsync);
 extern void git_indexer__set_promisor(git_indexer *idx, int promisor);
+extern void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside);
 
 #endif
diff --git a/libgit2/src/libgit2/odb.c b/libgit2/src/libgit2/odb.c
index 29d4dc8f..550ad1d1 100644
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1665,6 +1665,11 @@ void git_odb_set_promisor(git_odb *odb, int promisor)
 	odb->promisor = !!promisor;
 }
 
+void git_odb_set_pack_outside(git_odb *odb, git_pack_outside *outside)
+{
+	odb->outside = outside;
+}
+
 int git_odb_write_multi_pack_index(git_odb *db)
 {
 	size_t i, writes = 0;
diff --git a/libgit2/src/libgit2/odb.h b/libgit2/src/libgit2/odb.h
index 8e64b078..a00fb472 100644
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -53,6 +53,7 @@ struct git_odb {
 	git_commit_graph *cgraph;
 	unsigned int do_fsync :1;
 	unsigned int promisor :1; /* Simple Git Desktop: README.md, patch 57 */
+	git_pack_outside *outside; /* Simple Git Desktop: README.md, patch 60 */
 };
 
 typedef enum {
diff --git a/libgit2/src/libgit2/odb_pack.c b/libgit2/src/libgit2/odb_pack.c
index 983afe2b..044e8682 100644
--- a/libgit2/src/libgit2/odb_pack.c
+++ b/libgit2/src/libgit2/odb_pack.c
@@ -757,6 +757,7 @@ static int pack_backend__writepack(struct git_odb_writepack **out,
 		return -1;
 
 	git_indexer__set_promisor(writepack->indexer, odb->promisor);
+	git_indexer__set_outside(writepack->indexer, odb->outside);
 
 	writepack->parent.backend = _backend;
 	writepack->parent.append = pack_backend__writepack_append;
diff --git a/libgit2/src/libgit2/pack.h b/libgit2/src/libgit2/pack.h
index e802d607..fa24ab10 100644
--- a/libgit2/src/libgit2/pack.h
+++ b/libgit2/src/libgit2/pack.h
@@ -89,6 +89,7 @@ typedef git_array_t(struct pack_chain_elem) git_dependency_chain;
 struct git_pack_entry {
 	off64_t offset;
 	git_oid id;
+	unsigned char type; /* only in the indexer (README.md, patch 60) */
 	struct git_pack_file *p;
 };
 
diff --git a/libgit2/src/libgit2/pack_outside.c b/libgit2/src/libgit2/pack_outside.c
new file mode 100644
index 00000000..68c3f0c5
--- /dev/null
+++ b/libgit2/src/libgit2/pack_outside.c
@@ -0,0 +1,277 @@
+/*
+ * Simple Git Desktop: README.md, patch 60.
+ *
+ * The indexer has each object unpacked once, to name it. What a commit, a
+ * folder or a tag names is noted here, and struck out when the pack turns out
+ * to have it. What is left at the end is outside of the pack: when that is
+ * complete, so is all that the pack brought, and nobody has to unpack it again.
+ */
+
+#include "pack_outside.h"
+
+#include "hashmap_oid.h"
+#include "odb.h"
+#include "oid.h"
+#include "vector.h"
+
+struct noted {
+	git_oid id;
+	unsigned char kinds; /* GIT_PACK_OUTSIDE_... */
+	uint32_t parents; /* how often it is named as one */
+	struct noted *next_free;
+};
+
+GIT_HASHMAP_OID_SETUP(outside_map, struct noted *);
+
+#define BLOCK 1024
+
+struct git_pack_outside {
+	git_oid_t oid_type;
+	outside_map noted;
+	git_vector blocks;
+	size_t used; /* in the last block */
+	struct noted *free;
+	git_vector packs; /* their names */
+	unsigned int open :1, /* a pack that did not come to its end */
+		unsure :1; /* an object that could not be read here */
+};
+
+int git_pack_outside_new(git_pack_outside **out, git_odb *odb)
+{
+	git_pack_outside *outside;
+
+	GIT_ASSERT_ARG(out);
+	GIT_ASSERT_ARG(odb);
+
+	outside = git__calloc(1, sizeof(*outside));
+	GIT_ERROR_CHECK_ALLOC(outside);
+
+	outside->oid_type = odb->options.oid_type;
+	*out = outside;
+	return 0;
+}
+
+void git_pack_outside_free(git_pack_outside *outside)
+{
+	if (!outside)
+		return;
+
+	outside_map_dispose(&outside->noted);
+	git_vector_dispose_deep(&outside->blocks);
+	git_vector_dispose_deep(&outside->packs);
+	git__free(outside);
+}
+
+static int note(git_pack_outside *outside, const git_oid *id, unsigned char kind)
+{
+	struct noted *entry, *block;
+
+	if (outside_map_get(&entry, &outside->noted, id) == 0) {
+		entry->kinds |= kind;
+		entry->parents += kind == GIT_PACK_OUTSIDE_COMMIT;
+		return 0;
+	}
+
+	if (outside->free) {
+		entry = outside->free;
+		outside->free = entry->next_free;
+	} else {
+		if (!outside->blocks.length || outside->used == BLOCK) {
+			block = git__calloc(BLOCK, sizeof(*block));
+			GIT_ERROR_CHECK_ALLOC(block);
+
+			if (git_vector_insert(&outside->blocks, block) < 0) {
+				git__free(block);
+				return -1;
+			}
+			outside->used = 0;
+		}
+
+		block = git_vector_last(&outside->blocks);
+		entry = &block[outside->used++];
+	}
+
+	git_oid_cpy(&entry->id, id);
+	entry->kinds = kind;
+	entry->parents = kind == GIT_PACK_OUTSIDE_COMMIT;
+	return outside_map_put(&outside->noted, &entry->id, entry);
+}
+
+static bool fits(unsigned char kinds, git_object_t type)
+{
+	return (!(kinds & GIT_PACK_OUTSIDE_COMMIT) || type == GIT_OBJECT_COMMIT) &&
+		(!(kinds & GIT_PACK_OUTSIDE_TREE) || type == GIT_OBJECT_TREE);
+}
+
+static int named(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	unsigned char kind)
+{
+	struct git_pack_entry *entry;
+
+	/* (one of another kind than it is named for stays noted) */
+	if (git_pack_oidmap_get(&entry, here, id) == 0 && fits(kind, entry->type))
+		return 0;
+
+	return note(outside, id, kind);
+}
+
+/* `<word><hex id>\n` at the start of the text; the text goes on behind it */
+static bool line(git_oid *id, const char **data, size_t *len, const char *word, git_oid_t oid_type)
+{
+	size_t start = strlen(word), hex = git_oid_hexsize(oid_type);
+
+	if (*len <= start + hex || memcmp(*data, word, start) != 0 ||
+	    (*data)[start + hex] != '\n' ||
+	    git_oid_from_prefix(id, *data + start, hex, oid_type) < 0)
+		return false;
+
+	*data += start + hex + 1;
+	*len -= start + hex + 1;
+	return true;
+}
+
+static int names_of_tree(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const char *data,
+	size_t len)
+{
+	size_t raw = git_oid_size(outside->oid_type);
+	const char *zero;
+	git_oid id;
+	unsigned char kind;
+	bool folder, submodule;
+
+	while (len) {
+		folder = (len > 6 && !memcmp(data, "40000 ", 6)) ||
+			(len > 7 && !memcmp(data, "040000 ", 7));
+		submodule = len > 7 && !memcmp(data, "160000 ", 7);
+
+		if ((zero = memchr(data, '\0', len)) == NULL ||
+		    len - (size_t)(zero + 1 - data) < raw) {
+			outside->unsure = 1;
+			return 0;
+		}
+
+		len -= (size_t)(zero + 1 - data) + raw;
+		data = zero + 1 + raw;
+
+		if (submodule)
+			continue;
+
+		if (git_oid_from_raw(&id, (const unsigned char *)zero + 1, outside->oid_type) < 0)
+			return -1;
+
+		kind = folder ? GIT_PACK_OUTSIDE_TREE : GIT_PACK_OUTSIDE_ANY;
+		if (named(outside, here, &id, kind) < 0)
+			return -1;
+	}
+
+	return 0;
+}
+
+int git_pack_outside__object(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	git_object_t type,
+	const char *data,
+	size_t len)
+{
+	struct noted *entry;
+	git_oid name;
+
+	if (outside_map_get(&entry, &outside->noted, id) == 0 &&
+	    fits(entry->kinds, type)) {
+		outside_map_remove(&outside->noted, id);
+		entry->next_free = outside->free;
+		outside->free = entry;
+	}
+
+	switch (type) {
+	case GIT_OBJECT_COMMIT:
+		if (!line(&name, &data, &len, "tree ", outside->oid_type)) {
+			outside->unsure = 1;
+			return 0;
+		}
+
+		if (named(outside, here, &name, GIT_PACK_OUTSIDE_TREE) < 0)
+			return -1;
+
+		while (line(&name, &data, &len, "parent ", outside->oid_type)) {
+			if (named(outside, here, &name, GIT_PACK_OUTSIDE_COMMIT) < 0)
+				return -1;
+		}
+		return 0;
+
+	case GIT_OBJECT_TREE:
+		return names_of_tree(outside, here, data, len);
+
+	case GIT_OBJECT_TAG:
+		if (!line(&name, &data, &len, "object ", outside->oid_type)) {
+			outside->unsure = 1;
+			return 0;
+		}
+		return named(outside, here, &name, GIT_PACK_OUTSIDE_ANY);
+
+	default:
+		return 0;
+	}
+}
+
+void git_pack_outside__begin(git_pack_outside *outside)
+{
+	/* (one that is open already never came to its end) */
+	if (outside->open)
+		outside->unsure = 1;
+	outside->open = 1;
+}
+
+int git_pack_outside__end(git_pack_outside *outside, const char *name)
+{
+	char *copy = git__strdup(name);
+	GIT_ERROR_CHECK_ALLOC(copy);
+
+	if (git_vector_insert(&outside->packs, copy) < 0) {
+		git__free(copy);
+		return -1;
+	}
+
+	outside->open = 0;
+	return 0;
+}
+
+int git_pack_outside_known(const git_pack_outside *outside)
+{
+	return !outside->open && !outside->unsure;
+}
+
+const char *git_pack_outside_pack(const git_pack_outside *outside, size_t n)
+{
+	return git_vector_get(&outside->packs, n);
+}
+
+size_t git_pack_outside_count(git_pack_outside *outside)
+{
+	return outside_map_size(&outside->noted);
+}
+
+int git_pack_outside_foreach(
+	git_pack_outside *outside,
+	git_pack_outside_cb callback,
+	void *payload)
+{
+	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
+	struct noted *entry;
+	int error;
+
+	while (outside_map_iterate(&iter, NULL, &entry, &outside->noted) == 0) {
+		if ((error = callback(&entry->id, entry->kinds, entry->parents, payload)) != 0)
+			return error;
+	}
+
+	return 0;
+}
diff --git a/libgit2/src/libgit2/pack_outside.h b/libgit2/src/libgit2/pack_outside.h
new file mode 100644
index 00000000..ff985e79
--- /dev/null
+++ b/libgit2/src/libgit2/pack_outside.h
@@ -0,0 +1,34 @@
+/*
+ * Simple Git Desktop: README.md, patch 60.
+ *
+ * What the objects of a new pack name and the pack does not hold.
+ */
+#ifndef INCLUDE_pack_outside_h__
+#define INCLUDE_pack_outside_h__
+
+#include "common.h"
+
+#include "git2/odb.h"
+#include "git2/oid.h"
+#include "pack.h"
+
+/* A pack begins. Until `end` nothing is known of it. */
+void git_pack_outside__begin(git_pack_outside *outside);
+
+/* The pack is in its place, under this name. */
+int git_pack_outside__end(git_pack_outside *outside, const char *name);
+
+/*
+ * An object of the pack: first that it is there, then what it names. `here`
+ * has the objects of this pack that were met so far, this one included. The
+ * content of a blob is not needed (NULL).
+ */
+int git_pack_outside__object(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	git_object_t type,
+	const char *data,
+	size_t len);
+
+#endif
```

### 59. index.c, tree.c and lib.rs (what an index remembers of its trees is read, replaced and dropped)

An index keeps the ids of its folders' trees in its `TREE` extension, and `git_index_write_tree` believes them. Nothing in the
file proves them: with ids of an older state a commit records old content without a word. The app computes every id from the
entries (`crates/sgd_core/src/native_write/index_tree.rs`), compares, and puts right or drops what does not fit. For that
`git_index__tree_cache` gives the content of the extension as it is in memory, and `git_index__set_tree_cache` puts other content
in its place, or none. `git_tree__is_entry_name` gives libgit2's own answer to whether a tree may have an entry of a name, for
the trees that the app makes itself. libgit2's own functions are not changed. `Index::tree_cache`, `Index::set_tree_cache` and
`Repository::is_tree_entry_name` in `third_party/git2/src` are the only callers.

Tests: `cargo test -p sgd_core --test native_wrong_tree_cache`.

```diff
diff --git a/lib.rs b/lib.rs
index 29a0d1d5..1e0e4dee 100644
--- a/lib.rs
+++ b/lib.rs
@@ -3746,6 +3746,14 @@ extern "C" {
     ) -> c_int;
     pub fn git_index_write(index: *mut git_index) -> c_int;
     pub fn git_index_write_tree(out: *mut git_oid, index: *mut git_index) -> c_int;
+    // Simple Git Desktop: defined in tree.c and index.c; see README.md, section 59.
+    pub fn git_tree__is_entry_name(repo: *mut git_repository, filename: *const c_char) -> c_int;
+    pub fn git_index__tree_cache(out: *mut git_buf, index: *mut git_index) -> c_int;
+    pub fn git_index__set_tree_cache(
+        index: *mut git_index,
+        buffer: *const c_char,
+        len: size_t,
+    ) -> c_int;
     pub fn git_index_write_tree_to(
         out: *mut git_oid,
         index: *mut git_index,
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 8cd80bc1..ba125886 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -13,6 +13,7 @@
 #include "str.h"
 #include "tree.h"
 #include "tree-cache.h"
+#include "buf.h"
 #include "hash.h"
 #include "iterator.h"
 #include "pathspec.h"
@@ -936,6 +937,41 @@ int git_index_write_tree_to(
 	return git_tree__write_index(oid, index, repo);
 }
 
+/*
+ * Simple Git Desktop: the content of the TREE extension as it is in memory
+ * (empty when there is none), and other content in its place (none when `len`
+ * is 0). Nothing checks what is put in against the entries: that is the
+ * caller's work. See third_party/libgit2-sys/README.md, patch 59.
+ */
+int git_index__tree_cache(git_buf *out, git_index *index)
+{
+	GIT_ASSERT_ARG(out);
+	GIT_ASSERT_ARG(index);
+
+	if (index->tree == NULL)
+		return 0;
+
+	GIT_BUF_WRAP_PRIVATE(out, git_tree_cache_write, index->tree);
+}
+
+int git_index__set_tree_cache(git_index *index, const char *buffer, size_t len)
+{
+	int error = 0;
+
+	GIT_ASSERT_ARG(index);
+
+	index->tree = NULL;
+	git_pool_clear(&index->tree_pool);
+
+	if (len > 0 && (error = git_tree_cache_read(&index->tree, buffer, len,
+			index->oid_type, &index->tree_pool)) < 0) {
+		index->tree = NULL;
+		git_pool_clear(&index->tree_pool);
+	}
+
+	return error;
+}
+
 size_t git_index_entrycount(const git_index *index)
 {
 	GIT_ASSERT_ARG(index);
diff --git a/libgit2/src/libgit2/tree.c b/libgit2/src/libgit2/tree.c
index 2b3b37ec..cf96ad7b 100644
--- a/libgit2/src/libgit2/tree.c
+++ b/libgit2/src/libgit2/tree.c
@@ -63,6 +63,15 @@ static int valid_entry_name(git_repository *repo, const char *filename)
 		GIT_FS_PATH_REJECT_TRAVERSAL | GIT_PATH_REJECT_DOT_GIT | GIT_FS_PATH_REJECT_SLASH);
 }
 
+/*
+ * Simple Git Desktop: whether a tree that is made here may have an entry of
+ * this name. See third_party/libgit2-sys/README.md, patch 59.
+ */
+int git_tree__is_entry_name(git_repository *repo, const char *filename)
+{
+	return valid_entry_name(repo, filename);
+}
+
 static int entry_sort_cmp(const void *a, const void *b)
 {
 	const git_tree_entry *e1 = (const git_tree_entry *)a;
```

### 61. transports/local.c (a fetch from a folder sends what is wanted)

libgit2's transport for a folder did not look at what the fetch asked for: it packed everything that any branch or tag of the
other repository led to. A fetch of one branch copied all of them, and a branch that a negative rule leaves out arrived all the
same. Now it packs what the fetch wants, as a server does: the history of the wanted commits as far as the receiver's
references don't have it, and the wanted tags with the history of the commit they lead to. A wanted commit whose object is
here already is walked from, too, because what it leads to can be missing. The way for shallow repositories (patch 38) is as it was.

It also looked up every name of the other repository in the receiving one before each fetch, to fill in `loid` of the list's
entries. Nothing reads that after a fetch, and the smart transports leave it empty; the look-up is gone.

**What relies on this, and what this relies on.** Before, everything the other repository has always came, asked for or not. Now
the caller has to ask: the app's fetch looks after the download which annotated tags lead to a commit that is here, and asks for
those that are missing with a second request (`network_native.rs`, `fetch_named`), and its clone asks for `HEAD`. Any other
caller of libgit2's fetch from a folder with automatic tags would miss annotated tags on older commits.

Tests: `cargo test -p sgd_core --test native_tracking_behaviour from_a_folder`, `a_shallow_receiver_beside_a_negative_rule`
there, and `a_clone_of_a_detached_head_brings_its_commit` in `native_transport`.

```diff
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 1b8cd957..381e21a6 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -310,31 +310,20 @@ static int local_negotiate_fetch(
 	git_repository *repo,
 	const git_fetch_negotiation *wants)
 {
-	transport_local *t = (transport_local*)transport;
-	git_remote_head *rhead;
-	unsigned int i;
-
-	GIT_UNUSED(wants);
+	GIT_UNUSED(transport);
+	GIT_UNUSED(repo);
 
 	if (wants->depth) {
 		git_error_set(GIT_ERROR_NET, "shallow fetch is not supported by the local transport");
 		return GIT_ENOTSUPPORTED;
 	}
 
-	/* Fill in the loids */
-	git_vector_foreach(&t->refs, i, rhead) {
-		git_object *obj;
-
-		int error = git_revparse_single(&obj, repo, rhead->name);
-		if (!error)
-			git_oid_cpy(&rhead->loid, git_object_id(obj));
-		else if (error != GIT_ENOTFOUND)
-			return error;
-		else
-			git_error_clear();
-		git_object_free(obj);
-	}
-
+	/*
+	 * Simple Git Desktop: README.md, patch 61. Upstream looked up every
+	 * name the remote has in the receiving repository here, for `loid`,
+	 * which nothing reads after a fetch (the smart transports leave it
+	 * empty).
+	 */
 	return 0;
 }
 
@@ -843,15 +832,54 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 61. The fetch sends what is wanted, not
+ * all the remote has: the tags on the way, and the history of the commit they
+ * lead to. A commit that is here already is walked from, too: what it leads to
+ * may be missing here, and where it is not, the receiver's references end the
+ * walk.
+ */
+static int insert_wanted(
+		git_packbuilder *pack,
+		git_revwalk *walk,
+		git_repository *repo,
+		const git_remote_head *head)
+{
+	git_object *object = NULL, *target;
+	int error;
+
+	if ((error = git_object_lookup(&object, repo, &head->oid, GIT_OBJECT_ANY)) < 0)
+		return error;
+
+	while (git_object_type(object) == GIT_OBJECT_TAG) {
+		if ((!head->local &&
+		     (error = git_packbuilder_insert(pack, git_object_id(object), head->name)) < 0) ||
+		    (error = git_tag_target(&target, (git_tag *)object)) < 0)
+			goto done;
+
+		git_object_free(object);
+		object = target;
+	}
+
+	if (git_object_type(object) == GIT_OBJECT_COMMIT)
+		error = git_revwalk_push(walk, git_object_id(object));
+	else if (!head->local)
+		error = git_packbuilder_insert_recur(pack, git_object_id(object), head->name);
+
+done:
+	git_object_free(object);
+	return error;
+}
+
 static int local_download_pack(
 		git_transport *transport,
 		git_repository *repo,
 		git_indexer_progress *stats)
 {
 	transport_local *t = (transport_local*)transport;
+	const git_fetch_negotiation *wants = &t->owner->nego;
 	git_revwalk *walk = NULL;
-	git_remote_head *rhead;
-	unsigned int i;
+	size_t i;
 	int error = -1;
 	git_packbuilder *pack = NULL;
 	git_odb_writepack *writepack = NULL;
@@ -892,20 +920,8 @@ static int local_download_pack(
 		goto counted;
 	}
 
-	git_vector_foreach(&t->refs, i, rhead) {
-		git_object *obj;
-		if ((error = git_object_lookup(&obj, t->repo, &rhead->oid, GIT_OBJECT_ANY)) < 0)
-			goto cleanup;
-
-		if (git_object_type(obj) == GIT_OBJECT_COMMIT) {
-			/* Revwalker includes only wanted commits */
-			error = git_revwalk_push(walk, &rhead->oid);
-		} else {
-			/* Tag or some other wanted object. Add it on its own */
-			error = git_packbuilder_insert_recur(pack, &rhead->oid, rhead->name);
-		}
-		git_object_free(obj);
-		if (error < 0)
+	for (i = 0; i < wants->refs_len; i++) {
+		if ((error = insert_wanted(pack, walk, t->repo, wants->refs[i])) < 0)
 			goto cleanup;
 	}
 
```

### 26. pack_resolve.c, indexer.c and odb_pack.c (the deltas of a new pack are unpacked once, on several threads)

The indexer went over the list of deltas and had each unpacked from the start of its chain, on one thread. Now
`pack_resolve.c` follows the chains from their roots: an object is unpacked once, and each delta on it is applied to it. A
thread takes a whole object with all that hangs on it, and gives a part of that away when another thread has nothing to do.

- **Threads:** `pack.threads`, and never more than the machine has processors. With few deltas, and for the bases that are added
  to a thin pack, the caller's thread does it.
- **Memory:** each thread keeps at most `core.deltaBaseCacheLimit` bytes of the objects above the one at hand, 96 MiB when it is
  not set, as git-config(1) has it, and those nearest to it. What does not fit is unpacked again. A setting below 16 MiB counts as
  16 MiB: without any memory a long line of deltas would be unpacked from its start for every one of them. Objects from 16 MiB
  on are for one thread at a time.
- **The files are the same** to the byte as before, whatever the number of threads. Every object is hashed as before, and an
  object that is there twice is refused as before.
- **Progress** is told, and a cancel is asked for, on the caller's thread. A cancel ends all threads.
- **Everything else goes the old way**, which also has the words for an error: an indexer that checks the links between objects
  (`verify`), and whatever could not be unpacked here.

The entries are read with `p_pread`, beside the maps through which the pack was written. Should the two differ for a while, as
they may on a network drive under Windows, zlib's check of the content fails and the entry goes the old way; the base that is named
in front of the content is compared with the one that was read from the map.

What a folder names is noted (section 60) only where it differs from the folder it was sent as a delta to.

Tests: `cargo test -p sgd_core --test native_pack_threads`.

```diff
diff --git a/libgit2/src/libgit2/indexer.c b/libgit2/src/libgit2/indexer.c
index 27830c5a..12a5136b 100644
--- a/libgit2/src/libgit2/indexer.c
+++ b/libgit2/src/libgit2/indexer.c
@@ -24,6 +24,7 @@
 #include "object.h"
 #include "hashmap_oid.h"
 #include "pack_outside.h"
+#include "pack_resolve.h"
 
 #define UINT31_MAX (0x7FFFFFFF)
 
@@ -48,6 +49,8 @@ struct git_indexer {
 		promisor :1; /* Simple Git Desktop: README.md, patch 57 */
 	char *promisor_made; /* the file, until the pack is in its place */
 	git_pack_outside *outside; /* Simple Git Desktop: README.md, patch 60 */
+	unsigned int threads; /* Simple Git Desktop: README.md, patch 26 */
+	size_t keep_most; /* the same */
 	int fsync_how; /* Simple Git Desktop: README.md, patch 34 */
 	git_oid_t oid_type;
 	struct git_pack_header hdr;
@@ -1206,7 +1209,261 @@ static int fix_thin_pack(git_indexer *idx, git_indexer_progress *stats)
 	return 0;
 }
 
+/* Simple Git Desktop: README.md, patch 26, from here to resolve_deltas */
+
+void git_indexer__set_threads(git_indexer *idx, unsigned int threads, size_t keep_most)
+{
+	idx->threads = threads;
+	idx->keep_most = keep_most;
+}
+
+struct resolving {
+	git_indexer *idx;
+	git_indexer_progress *stats;
+	git_indexer_progress shown;
+	git_pack_resolve *resolve;
+	off64_t *starts, *deltas;
+	git_pack_resolve_root *roots;
+	size_t roots_size, objects; /* those that were roots */
+	bool declined;
+};
+
+static off64_t entry_offset(const struct entry *entry)
+{
+	return entry->offset == UINT32_MAX ? (off64_t)entry->offset_long : (off64_t)entry->offset;
+}
+
+static int see_resolved(git_pack_resolved *object, void *payload)
+{
+	struct resolving *resolving = payload;
+	git_pack_outside_names *names = object->seen;
+
+	if (!resolving->idx->outside)
+		return 0;
+
+	if (!names) {
+		names = object->seen = git__calloc(1, sizeof(*names));
+		GIT_ERROR_CHECK_ALLOC(names);
+	}
+
+	return git_pack_outside__read(names, resolving->idx->oid_type,
+		object->type, object->data, object->len, object->base, object->base_len);
+}
+
+static void forget_seen(void *seen)
+{
+	git_pack_outside_names *names = seen;
+
+	git_array_dispose(names->names);
+	git__free(names);
+}
+
+static int save_resolved(const git_pack_resolved *object, void *payload)
+{
+	struct resolving *resolving = payload;
+	git_indexer *idx = resolving->idx;
+	struct entry *entry;
+	struct git_pack_entry *pentry;
+	struct delta_info *delta;
+
+	if (git_pack_oidmap_contains(&idx->pack->idx_cache, &object->id))
+		return 1;
+
+	entry = git__calloc(1, sizeof(*entry));
+	pentry = git__calloc(1, sizeof(*pentry));
+	if (!entry || !pentry) {
+		git__free(entry);
+		git__free(pentry);
+		return -1;
+	}
+
+	git_oid_cpy(&pentry->id, &object->id);
+	git_oid_cpy(&entry->oid, &object->id);
+	pentry->type = (unsigned char)object->type;
+	entry->crc = object->crc;
+
+	if (save_entry(idx, entry, pentry, object->at) < 0)
+		return -1;
+
+	if (idx->outside && git_pack_outside__note(idx->outside, &idx->pack->idx_cache,
+			&pentry->id, object->type, object->seen) < 0)
+		return -1;
+
+	resolving->stats->indexed_objects++;
+	resolving->stats->indexed_deltas++;
+
+	delta = git_vector_get(&idx->deltas, object->delta);
+	git_vector_set(NULL, &idx->deltas, object->delta, NULL);
+	git__free(delta);
+	return 0;
+}
+
+static void copy_progress(void *payload)
+{
+	struct resolving *resolving = payload;
+	memcpy(&resolving->shown, resolving->stats, sizeof(resolving->shown));
+}
+
+static int show_progress(void *payload)
+{
+	struct resolving *resolving = payload;
+	return do_progress_callback(resolving->idx, &resolving->shown);
+}
+
+static off64_t end_of_objects(git_indexer *idx)
+{
+	return idx->pack->mwf.size - (off64_t)git_oid_size(idx->oid_type);
+}
+
+/* 1: the other way has to do it */
+static int start_resolving(struct resolving *resolving)
+{
+	git_indexer *idx = resolving->idx;
+	git_pack_resolve_options options = { 0 };
+	size_t objects = idx->objects.length, deltas = idx->deltas.length;
+	size_t i = 0, j = 0, n = 0;
+	struct delta_info *delta;
+	off64_t object_at = 0, delta_at = 0;
+
+	if (idx->do_verify || idx->pack->mwf.fd < 0)
+		return 1;
+
+	resolving->starts = git__calloc(objects + deltas, sizeof(off64_t));
+	resolving->deltas = git__calloc(deltas, sizeof(off64_t));
+	if (!resolving->starts || !resolving->deltas)
+		return -1;
+
+	/* Both lists are in the order of the pack. */
+	while (i < objects || j < deltas) {
+		if (i < objects)
+			object_at = entry_offset(git_vector_get(&idx->objects, i));
+		if (j < deltas) {
+			if ((delta = git_vector_get(&idx->deltas, j)) == NULL)
+				return 1;
+			delta_at = delta->delta_off;
+		}
+
+		if (j == deltas || (i < objects && object_at < delta_at)) {
+			resolving->starts[n] = object_at;
+			i++;
+		} else {
+			resolving->starts[n] = resolving->deltas[j++] = delta_at;
+		}
+
+		if (n && resolving->starts[n] <= resolving->starts[n - 1])
+			return 1;
+		n++;
+	}
+
+	options.pack = idx->pack;
+	options.oid_type = idx->oid_type;
+	options.threads = idx->threads;
+	options.keep_most = idx->keep_most;
+	options.see = see_resolved;
+	options.save = save_resolved;
+	options.forget = forget_seen;
+	options.shown = copy_progress;
+	options.progress = show_progress;
+	options.payload = resolving;
+
+	return git_pack_resolve_new(&resolving->resolve, &options,
+		resolving->starts, n, resolving->deltas, deltas, end_of_objects(idx));
+}
+
+static void stop_resolving(struct resolving *resolving)
+{
+	git_pack_resolve_free(resolving->resolve);
+	git__free(resolving->starts);
+	git__free(resolving->deltas);
+	git__free(resolving->roots);
+	resolving->resolve = NULL;
+	resolving->starts = resolving->deltas = NULL;
+	resolving->roots = NULL;
+}
+
+/*
+ * Resolves what hangs on the objects that came since the last time. 0: the
+ * deltas that are left need a base that the pack does not have. 1: the other
+ * way has to look at them.
+ */
+static int resolve_once(struct resolving *resolving)
+{
+	git_indexer *idx = resolving->idx;
+	size_t first = resolving->objects, count = idx->objects.length - first, i;
+	struct entry *entry;
+	int error;
+
+	if (resolving->declined)
+		return 1;
+
+	if (!resolving->resolve) {
+		error = start_resolving(resolving);
+		if (error < 0)
+			return error;
+		if (error)
+			goto decline;
+	}
+
+	if (!count)
+		goto decline;
+
+	if (count > resolving->roots_size) {
+		git__free(resolving->roots);
+		resolving->roots = git__calloc(count, sizeof(*resolving->roots));
+		GIT_ERROR_CHECK_ALLOC(resolving->roots);
+		resolving->roots_size = count;
+	}
+
+	for (i = 0; i < count; i++) {
+		entry = git_vector_get(&idx->objects, first + i);
+		resolving->roots[i].at = entry_offset(entry);
+		resolving->roots[i].id = &entry->oid;
+	}
+
+	error = git_pack_resolve_run(resolving->resolve, resolving->roots, count, end_of_objects(idx));
+	resolving->objects = idx->objects.length;
+	if (error <= 0)
+		return error;
+
+decline:
+	resolving->declined = true;
+	stop_resolving(resolving);
+	return 1;
+}
+
+static int resolve_deltas_one_by_one(
+	git_indexer *idx,
+	git_indexer_progress *stats,
+	struct resolving *resolving);
+
 static int resolve_deltas(git_indexer *idx, git_indexer_progress *stats)
+{
+	struct resolving resolving = { 0 };
+	int error;
+
+	resolving.idx = idx;
+	resolving.stats = stats;
+	error = resolve_deltas_one_by_one(idx, stats, &resolving);
+	stop_resolving(&resolving);
+	return error;
+}
+
+static bool deltas_left(git_indexer *idx)
+{
+	struct delta_info *delta;
+	unsigned int i;
+
+	git_vector_foreach(&idx->deltas, i, delta) {
+		if (delta)
+			return true;
+	}
+	return false;
+}
+
+static int resolve_deltas_one_by_one(
+	git_indexer *idx,
+	git_indexer_progress *stats,
+	struct resolving *resolving)
 {
 	unsigned int i;
 	int error;
@@ -1214,6 +1471,17 @@ static int resolve_deltas(git_indexer *idx, git_indexer_progress *stats)
 	int progressed = 0, non_null = 0, progress_cb_result;
 
 	while (idx->deltas.length > 0) {
+		/* Simple Git Desktop: README.md, patch 26 */
+		if ((error = resolve_once(resolving)) < 0)
+			return error;
+		if (!deltas_left(idx))
+			break;
+		if (!error) {
+			if (fix_thin_pack(idx, stats) < 0)
+				return -1;
+			continue;
+		}
+
 		progressed = 0;
 		non_null = 0;
 		git_vector_foreach(&idx->deltas, i, delta) {
diff --git a/libgit2/src/libgit2/indexer.h b/libgit2/src/libgit2/indexer.h
index b67e3fb7..eeb6b032 100644
--- a/libgit2/src/libgit2/indexer.h
+++ b/libgit2/src/libgit2/indexer.h
@@ -14,5 +14,6 @@
 extern void git_indexer__set_fsync(git_indexer *idx, int do_fsync);
 extern void git_indexer__set_promisor(git_indexer *idx, int promisor);
 extern void git_indexer__set_outside(git_indexer *idx, git_pack_outside *outside);
+extern void git_indexer__set_threads(git_indexer *idx, unsigned int threads, size_t keep_most);
 
 #endif
diff --git a/libgit2/src/libgit2/odb_pack.c b/libgit2/src/libgit2/odb_pack.c
index 044e8682..e9c457cf 100644
--- a/libgit2/src/libgit2/odb_pack.c
+++ b/libgit2/src/libgit2/odb_pack.c
@@ -19,6 +19,7 @@
 #include "mwindow.h"
 #include "odb.h"
 #include "pack.h"
+#include "repository.h"
 
 #include "git2/odb_backend.h"
 
@@ -722,6 +723,40 @@ static void pack_backend__writepack_free(struct git_odb_writepack *_writepack)
 	git__free(writepack);
 }
 
+/* Simple Git Desktop: README.md, patch 26 */
+static int64_t pack_setting(git_odb *odb, const char *name, int64_t otherwise)
+{
+	git_repository *repo = GIT_REFCOUNT_OWNER(odb);
+	git_config *config;
+	int64_t value;
+
+	if (!repo || git_repository_config__weakptr(&config, repo) < 0 ||
+	    git_config_get_int64(&value, config, name) < 0) {
+		git_error_clear();
+		return otherwise;
+	}
+
+	return value;
+}
+
+static unsigned int resolve_threads(git_odb *odb)
+{
+	int64_t threads = pack_setting(odb, "pack.threads", 0);
+	int cpus = git__online_cpus();
+
+	if (cpus < 1)
+		cpus = 1;
+	return (unsigned int)(threads < 1 || threads > cpus ? cpus : threads);
+}
+
+/* For each thread, as git-config(1) says it */
+static size_t resolve_keep_most(git_odb *odb)
+{
+	int64_t bytes = pack_setting(odb, "core.deltaBaseCacheLimit", 96 * 1024 * 1024);
+
+	return bytes < 0 ? 0 : (size_t)min((uint64_t)bytes, (uint64_t)SIZE_MAX);
+}
+
 static int pack_backend__writepack(struct git_odb_writepack **out,
 	git_odb_backend *_backend,
         git_odb *odb,
@@ -758,6 +793,7 @@ static int pack_backend__writepack(struct git_odb_writepack **out,
 
 	git_indexer__set_promisor(writepack->indexer, odb->promisor);
 	git_indexer__set_outside(writepack->indexer, odb->outside);
+	git_indexer__set_threads(writepack->indexer, resolve_threads(odb), resolve_keep_most(odb));
 
 	writepack->parent.backend = _backend;
 	writepack->parent.append = pack_backend__writepack_append;
diff --git a/libgit2/src/libgit2/pack_outside.c b/libgit2/src/libgit2/pack_outside.c
index 68c3f0c5..a95f8fd4 100644
--- a/libgit2/src/libgit2/pack_outside.c
+++ b/libgit2/src/libgit2/pack_outside.c
@@ -32,6 +32,7 @@ struct git_pack_outside {
 	size_t used; /* in the last block */
 	struct noted *free;
 	git_vector packs; /* their names */
+	git_pack_outside_names names; /* of the object at hand */
 	unsigned int open :1, /* a pack that did not come to its end */
 		unsure :1; /* an object that could not be read here */
 };
@@ -59,6 +60,7 @@ void git_pack_outside_free(git_pack_outside *outside)
 	outside_map_dispose(&outside->noted);
 	git_vector_dispose_deep(&outside->blocks);
 	git_vector_dispose_deep(&outside->packs);
+	git_array_dispose(outside->names.names);
 	git__free(outside);
 }
 
@@ -103,19 +105,14 @@ static bool fits(unsigned char kinds, git_object_t type)
 		(!(kinds & GIT_PACK_OUTSIDE_TREE) || type == GIT_OBJECT_TREE);
 }
 
-static int named(
-	git_pack_outside *outside,
-	git_pack_oidmap *here,
-	const git_oid *id,
-	unsigned char kind)
+static int add_name(git_pack_outside_names *names, const git_oid *id, unsigned char kind)
 {
-	struct git_pack_entry *entry;
-
-	/* (one of another kind than it is named for stays noted) */
-	if (git_pack_oidmap_get(&entry, here, id) == 0 && fits(kind, entry->type))
-		return 0;
+	struct git_pack_outside_name *name = git_array_alloc(names->names);
+	GIT_ERROR_CHECK_ALLOC(name);
 
-	return note(outside, id, kind);
+	git_oid_cpy(&name->id, id);
+	name->kind = kind;
+	return 0;
 }
 
 /* `<word><hex id>\n` at the start of the text; the text goes on behind it */
@@ -133,95 +130,179 @@ static bool line(git_oid *id, const char **data, size_t *len, const char *word,
 	return true;
 }
 
+struct tree_entry {
+	const char *start; /* the mode */
+	const char *name;
+	const char *id;
+	size_t len; /* of all of it */
+};
+
+/* The next entry. False: there is none, or `data` is NULL and it is none. */
+static bool next_entry(struct tree_entry *entry, const char **data, size_t *len, size_t raw)
+{
+	const char *space, *zero;
+
+	if (!*data || !*len)
+		return false;
+
+	entry->start = *data;
+	if ((space = memchr(*data, ' ', *len)) == NULL ||
+	    (zero = memchr(space, '\0', *len - (size_t)(space - *data))) == NULL ||
+	    *len - (size_t)(zero + 1 - *data) < raw) {
+		*data = NULL;
+		return false;
+	}
+
+	entry->name = space + 1;
+	entry->id = zero + 1;
+	entry->len = (size_t)(entry->id - entry->start) + raw;
+	*data += entry->len;
+	*len -= entry->len;
+	return true;
+}
+
+static bool is_mode(const struct tree_entry *entry, const char *mode)
+{
+	size_t len = strlen(mode);
+
+	return (size_t)(entry->name - entry->start) == len + 1 &&
+		!memcmp(entry->start, mode, len);
+}
+
 static int names_of_tree(
-	git_pack_outside *outside,
-	git_pack_oidmap *here,
+	git_pack_outside_names *names,
+	git_oid_t oid_type,
 	const char *data,
-	size_t len)
+	size_t len,
+	const char *base,
+	size_t base_len)
 {
-	size_t raw = git_oid_size(outside->oid_type);
-	const char *zero;
+	size_t raw = git_oid_size(oid_type);
+	struct tree_entry entry, old;
+	bool has_old = next_entry(&old, &base, &base_len, raw);
 	git_oid id;
-	unsigned char kind;
-	bool folder, submodule;
 
-	while (len) {
-		folder = (len > 6 && !memcmp(data, "40000 ", 6)) ||
-			(len > 7 && !memcmp(data, "040000 ", 7));
-		submodule = len > 7 && !memcmp(data, "160000 ", 7);
+	while (next_entry(&entry, &data, &len, raw)) {
+		/*
+		 * Both are in order. Should they not be, or where a folder
+		 * and a file sort apart, an entry is noted once more.
+		 */
+		while (has_old && strcmp(old.name, entry.name) < 0)
+			has_old = next_entry(&old, &base, &base_len, raw);
 
-		if ((zero = memchr(data, '\0', len)) == NULL ||
-		    len - (size_t)(zero + 1 - data) < raw) {
-			outside->unsure = 1;
-			return 0;
-		}
-
-		len -= (size_t)(zero + 1 - data) + raw;
-		data = zero + 1 + raw;
-
-		if (submodule)
+		if (has_old && old.len == entry.len && !memcmp(old.start, entry.start, entry.len))
 			continue;
 
-		if (git_oid_from_raw(&id, (const unsigned char *)zero + 1, outside->oid_type) < 0)
-			return -1;
+		if (is_mode(&entry, "160000"))
+			continue;
 
-		kind = folder ? GIT_PACK_OUTSIDE_TREE : GIT_PACK_OUTSIDE_ANY;
-		if (named(outside, here, &id, kind) < 0)
+		if (git_oid_from_raw(&id, (const unsigned char *)entry.id, oid_type) < 0 ||
+		    add_name(names, &id, is_mode(&entry, "40000") || is_mode(&entry, "040000") ?
+				GIT_PACK_OUTSIDE_TREE : GIT_PACK_OUTSIDE_ANY) < 0)
 			return -1;
 	}
 
+	if (!data)
+		names->unsure = 1;
 	return 0;
 }
 
-int git_pack_outside__object(
-	git_pack_outside *outside,
-	git_pack_oidmap *here,
-	const git_oid *id,
+int git_pack_outside__read(
+	git_pack_outside_names *names,
+	git_oid_t oid_type,
 	git_object_t type,
 	const char *data,
-	size_t len)
+	size_t len,
+	const char *base,
+	size_t base_len)
 {
-	struct noted *entry;
 	git_oid name;
 
-	if (outside_map_get(&entry, &outside->noted, id) == 0 &&
-	    fits(entry->kinds, type)) {
-		outside_map_remove(&outside->noted, id);
-		entry->next_free = outside->free;
-		outside->free = entry;
-	}
+	names->names.size = 0;
+	names->unsure = 0;
 
 	switch (type) {
 	case GIT_OBJECT_COMMIT:
-		if (!line(&name, &data, &len, "tree ", outside->oid_type)) {
-			outside->unsure = 1;
+		if (!line(&name, &data, &len, "tree ", oid_type)) {
+			names->unsure = 1;
 			return 0;
 		}
 
-		if (named(outside, here, &name, GIT_PACK_OUTSIDE_TREE) < 0)
+		if (add_name(names, &name, GIT_PACK_OUTSIDE_TREE) < 0)
 			return -1;
 
-		while (line(&name, &data, &len, "parent ", outside->oid_type)) {
-			if (named(outside, here, &name, GIT_PACK_OUTSIDE_COMMIT) < 0)
+		while (line(&name, &data, &len, "parent ", oid_type)) {
+			if (add_name(names, &name, GIT_PACK_OUTSIDE_COMMIT) < 0)
 				return -1;
 		}
 		return 0;
 
 	case GIT_OBJECT_TREE:
-		return names_of_tree(outside, here, data, len);
+		return len ? names_of_tree(names, oid_type, data, len, base, base_len) : 0;
 
 	case GIT_OBJECT_TAG:
-		if (!line(&name, &data, &len, "object ", outside->oid_type)) {
-			outside->unsure = 1;
+		if (!line(&name, &data, &len, "object ", oid_type)) {
+			names->unsure = 1;
 			return 0;
 		}
-		return named(outside, here, &name, GIT_PACK_OUTSIDE_ANY);
+		return add_name(names, &name, GIT_PACK_OUTSIDE_ANY);
 
 	default:
 		return 0;
 	}
 }
 
+int git_pack_outside__note(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	git_object_t type,
+	const git_pack_outside_names *names)
+{
+	const struct git_pack_outside_name *name;
+	struct git_pack_entry *known;
+	struct noted *entry;
+	size_t i;
+
+	if (outside_map_get(&entry, &outside->noted, id) == 0 &&
+	    fits(entry->kinds, type)) {
+		outside_map_remove(&outside->noted, id);
+		entry->next_free = outside->free;
+		outside->free = entry;
+	}
+
+	if (names->unsure)
+		outside->unsure = 1;
+
+	for (i = 0; i < names->names.size; i++) {
+		name = &names->names.ptr[i];
+
+		/* (one of another kind than it is named for stays noted) */
+		if (git_pack_oidmap_get(&known, here, &name->id) == 0 &&
+		    fits(name->kind, known->type))
+			continue;
+
+		if (note(outside, &name->id, name->kind) < 0)
+			return -1;
+	}
+
+	return 0;
+}
+
+int git_pack_outside__object(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	git_object_t type,
+	const char *data,
+	size_t len)
+{
+	if (git_pack_outside__read(&outside->names, outside->oid_type, type, data, len, NULL, 0) < 0)
+		return -1;
+
+	return git_pack_outside__note(outside, here, id, type, &outside->names);
+}
+
 void git_pack_outside__begin(git_pack_outside *outside)
 {
 	/* (one that is open already never came to its end) */
diff --git a/libgit2/src/libgit2/pack_outside.h b/libgit2/src/libgit2/pack_outside.h
index ff985e79..281a3a6a 100644
--- a/libgit2/src/libgit2/pack_outside.h
+++ b/libgit2/src/libgit2/pack_outside.h
@@ -8,6 +8,8 @@
 
 #include "common.h"
 
+#include "array.h"
+
 #include "git2/odb.h"
 #include "git2/oid.h"
 #include "pack.h"
@@ -18,6 +20,37 @@ void git_pack_outside__begin(git_pack_outside *outside);
 /* The pack is in its place, under this name. */
 int git_pack_outside__end(git_pack_outside *outside, const char *name);
 
+struct git_pack_outside_name {
+	git_oid id;
+	unsigned char kind; /* GIT_PACK_OUTSIDE_... */
+};
+
+/* What an object names; it can be read while other threads read others. */
+typedef struct {
+	git_array_t(struct git_pack_outside_name) names;
+	unsigned int unsure :1;
+} git_pack_outside_names;
+
+/*
+ * `base`: another object of the same type that was noted already, or NULL.
+ * What it names as well is left out.
+ */
+int git_pack_outside__read(
+	git_pack_outside_names *names,
+	git_oid_t oid_type,
+	git_object_t type,
+	const char *data,
+	size_t len,
+	const char *base,
+	size_t base_len);
+
+int git_pack_outside__note(
+	git_pack_outside *outside,
+	git_pack_oidmap *here,
+	const git_oid *id,
+	git_object_t type,
+	const git_pack_outside_names *names);
+
 /*
  * An object of the pack: first that it is there, then what it names. `here`
  * has the objects of this pack that were met so far, this one included. The
diff --git a/libgit2/src/libgit2/pack_resolve.c b/libgit2/src/libgit2/pack_resolve.c
new file mode 100644
index 00000000..4b72ae94
--- /dev/null
+++ b/libgit2/src/libgit2/pack_resolve.c
@@ -0,0 +1,1007 @@
+/*
+ * Simple Git Desktop: README.md, patch 26.
+ *
+ * The deltas of a pack hang on each other like the branches of a tree. An
+ * object is unpacked, then each delta on it is applied to it, and so on
+ * downwards: every delta once. A thread takes a whole tree; when another one
+ * has nothing to do, it is given a part of the branches that are left.
+ *
+ * Of the objects above the one at hand a thread keeps `keep_most` bytes, the
+ * nearest ones. What does not fit is unpacked again when the next branch of it
+ * is due. Objects from LARGE on are for one thread at a time, so the memory for
+ * them does not grow with the threads.
+ *
+ * What cannot be unpacked here is left out and said so. The caller has another
+ * way for it, which also finds the words for an error.
+ */
+
+#include "pack_resolve.h"
+
+#include "delta.h"
+#include "object.h"
+#include "oid.h"
+#include "posix.h"
+#include "thread.h"
+
+#include "git2/object.h"
+#include "zstream.h"
+
+/* From this size on (of the unpacked object) one thread works at a time. */
+#define LARGE ((size_t)16 * 1024 * 1024)
+/*
+ * So much is kept whatever the setting says: a long line of deltas, unpacked
+ * again from its start for each of them, would take for ever.
+ */
+#define KEEP_LEAST ((size_t)16 * 1024 * 1024)
+/* Larger ones are left to the caller; zlib counts in 32 bits. */
+#define LARGEST ((uint64_t)1024 * 1024 * 1024)
+/* With fewer deltas than this, threads cost more than they save. */
+#define FEW 256
+/* The header of an object: its size, and the base of a delta */
+#define HEADER_MAX (10 + 10 + GIT_OID_MAX_SIZE)
+
+/* Deltas that were unpacked here (for tests, like p_fsync__cnt) */
+size_t git_pack_resolve__count;
+
+struct on_offset {
+	off64_t base;
+	size_t delta;
+};
+
+struct on_id {
+	git_oid base;
+	size_t delta;
+};
+
+/* An unpacked object */
+struct content {
+	git_atomic32 users;
+	git_object_t type;
+	size_t len;
+	void *data;
+};
+
+/* An object with deltas on it that are left: parts of the two lists */
+struct branch {
+	struct content *content; /* NULL: unpack it again */
+	off64_t at;
+	git_oid oid;
+	size_t offset, offset_end;
+	size_t id, id_end;
+};
+
+struct gift {
+	struct gift *next;
+	struct branch branch;
+};
+
+struct git_pack_resolve {
+	git_pack_resolve_options options;
+	const off64_t *starts, *deltas;
+	size_t starts_len, deltas_len;
+	off64_t list_end; /* where the last object of the list ends */
+	off64_t end; /* the same with the bases that were added since */
+	struct on_offset *on_offset;
+	size_t on_offset_len;
+	struct on_id *on_id;
+	size_t on_id_len;
+
+	/* one run */
+	const git_pack_resolve_root *roots;
+	size_t roots_len;
+	bool alone;
+	git_mutex lock; /* for all that follows, and for `save` */
+	git_mutex large;
+	git_cond work; /* there is a gift, or the end */
+	git_cond news; /* for the caller's thread */
+	size_t root;
+	struct gift *gifts;
+	unsigned int workers, waiting;
+	unsigned int asleep, given; /* gifts that nobody has taken yet */
+	bool changed;
+	int failed; /* `save` or `progress` */
+	git_atomic32 hungry; /* more are asleep than there are gifts */
+	git_atomic32 stop, left_out;
+};
+
+struct worker {
+	git_pack_resolve *resolve;
+	z_stream zlib;
+	bool has_zlib, has_large;
+	unsigned char *raw;
+	size_t raw_size;
+	git_array_t(struct branch) line; /* from the root to the object at hand */
+	size_t kept, first_kept;
+	void *seen;
+};
+
+static void content_free(struct content *content)
+{
+	if (content && git_atomic32_dec(&content->users) == 0) {
+		git__free(content->data);
+		git__free(content);
+	}
+}
+
+static struct content *content_new(git_object_t type, void *data, size_t len)
+{
+	struct content *content = git__calloc(1, sizeof(*content));
+
+	if (!content) {
+		git__free(data);
+		return NULL;
+	}
+
+	git_atomic32_set(&content->users, 1);
+	content->type = type;
+	content->data = data;
+	content->len = len;
+	return content;
+}
+
+/* The place of the first that is not below `at` */
+static size_t place_of(const off64_t *list, size_t len, off64_t at)
+{
+	size_t low = 0, high = len, middle;
+
+	while (low < high) {
+		middle = low + (high - low) / 2;
+		if (list[middle] < at)
+			low = middle + 1;
+		else
+			high = middle;
+	}
+	return low;
+}
+
+static int compare_offsets(const void *a, const void *b)
+{
+	const struct on_offset *one = a, *other = b;
+
+	if (one->base != other->base)
+		return one->base < other->base ? -1 : 1;
+	return one->delta < other->delta ? -1 : one->delta > other->delta;
+}
+
+static int compare_ids(const void *a, const void *b)
+{
+	const struct on_id *one = a, *other = b;
+	int order = git_oid_cmp(&one->base, &other->base);
+
+	return order ? order : one->delta < other->delta ? -1 : one->delta > other->delta;
+}
+
+/* The deltas on the object at `at` with the name `id` */
+static void find_deltas(git_pack_resolve *resolve, struct branch *branch, const git_oid *id)
+{
+	size_t low = 0, high = resolve->on_offset_len, middle;
+
+	git_oid_cpy(&branch->oid, id);
+
+	while (low < high) {
+		middle = low + (high - low) / 2;
+		if (resolve->on_offset[middle].base < branch->at)
+			low = middle + 1;
+		else
+			high = middle;
+	}
+	branch->offset = low;
+	while (low < resolve->on_offset_len && resolve->on_offset[low].base == branch->at)
+		low++;
+	branch->offset_end = low;
+
+	low = 0;
+	high = resolve->on_id_len;
+	while (low < high) {
+		middle = low + (high - low) / 2;
+		if (git_oid_cmp(&resolve->on_id[middle].base, id) < 0)
+			low = middle + 1;
+		else
+			high = middle;
+	}
+	branch->id = low;
+	while (low < resolve->on_id_len && git_oid_equal(&resolve->on_id[low].base, id))
+		low++;
+	branch->id_end = low;
+}
+
+static size_t branches(const struct branch *branch)
+{
+	return (branch->offset_end - branch->offset) + (branch->id_end - branch->id);
+}
+
+struct header {
+	unsigned int type;
+	uint64_t size;
+	off64_t base; /* of an offset delta */
+	unsigned char base_id[GIT_OID_MAX_SIZE]; /* of a delta by name */
+	size_t len;
+};
+
+/* As in gitformat-pack(5) */
+static bool read_header(
+	struct header *header,
+	const unsigned char *data,
+	size_t len,
+	off64_t at,
+	git_oid_t oid_type)
+{
+	size_t used = 0;
+	unsigned int shift = 4;
+	unsigned char byte;
+	uint64_t back;
+
+	if (!len)
+		return false;
+
+	byte = data[used++];
+	header->type = (byte >> 4) & 7;
+	header->size = byte & 15;
+	while (byte & 0x80) {
+		if (used == len || shift > 56)
+			return false;
+		byte = data[used++];
+		header->size |= (uint64_t)(byte & 0x7f) << shift;
+		shift += 7;
+	}
+
+	header->base = 0;
+
+	if (header->type == GIT_PACKFILE_OFS_DELTA) {
+		if (used == len)
+			return false;
+		byte = data[used++];
+		back = byte & 0x7f;
+		while (byte & 0x80) {
+			if (used == len || back >= ((uint64_t)1 << 55))
+				return false;
+			byte = data[used++];
+			back = ((back + 1) << 7) | (byte & 0x7f);
+		}
+		if (!back || back >= (uint64_t)at)
+			return false;
+		header->base = at - (off64_t)back;
+	} else if (header->type == GIT_PACKFILE_REF_DELTA) {
+		if (len - used < git_oid_size(oid_type))
+			return false;
+		memcpy(header->base_id, data + used, git_oid_size(oid_type));
+		used += git_oid_size(oid_type);
+	}
+
+	header->len = used;
+	return true;
+}
+
+int git_pack_resolve_new(
+	git_pack_resolve **out,
+	const git_pack_resolve_options *options,
+	const off64_t *starts, size_t starts_len,
+	const off64_t *deltas, size_t deltas_len,
+	off64_t end)
+{
+	git_pack_resolve *resolve;
+	git_mwindow *window = NULL;
+	struct header header;
+	unsigned char *data;
+	unsigned int left;
+	size_t i, known, want;
+	int error = -1;
+
+	*out = NULL;
+
+	resolve = git__calloc(1, sizeof(*resolve));
+	GIT_ERROR_CHECK_ALLOC(resolve);
+
+	resolve->options = *options;
+	resolve->starts = starts;
+	resolve->starts_len = starts_len;
+	resolve->deltas = deltas;
+	resolve->deltas_len = deltas_len;
+	resolve->list_end = end;
+
+	resolve->on_offset = git__calloc(deltas_len, sizeof(*resolve->on_offset));
+	if (!resolve->on_offset)
+		goto done;
+
+	error = 1;
+	for (i = 0; i < deltas_len; i++) {
+		if (deltas[i] >= end)
+			goto done;
+
+		want = (size_t)min(end - deltas[i], (off64_t)HEADER_MAX);
+		data = git_mwindow_open(&options->pack->mwf, &window, deltas[i], want, &left);
+		if (!data) {
+			error = -1;
+			goto done;
+		}
+
+		if (!read_header(&header, data, min((size_t)left, want), deltas[i], options->oid_type))
+			goto done;
+
+		if (header.type == GIT_PACKFILE_OFS_DELTA) {
+			known = place_of(starts, starts_len, header.base);
+			if (known == starts_len || starts[known] != header.base)
+				goto done;
+			resolve->on_offset[resolve->on_offset_len].base = header.base;
+			resolve->on_offset[resolve->on_offset_len++].delta = i;
+		} else if (header.type == GIT_PACKFILE_REF_DELTA) {
+			if (!resolve->on_id &&
+			    (resolve->on_id = git__calloc(deltas_len - i, sizeof(*resolve->on_id))) == NULL) {
+				error = -1;
+				goto done;
+			}
+			git_oid_from_raw(&resolve->on_id[resolve->on_id_len].base, header.base_id, options->oid_type);
+			resolve->on_id[resolve->on_id_len++].delta = i;
+		} else {
+			goto done;
+		}
+	}
+
+	if (resolve->on_offset_len)
+		qsort(resolve->on_offset, resolve->on_offset_len, sizeof(*resolve->on_offset), compare_offsets);
+	if (resolve->on_id_len)
+		qsort(resolve->on_id, resolve->on_id_len, sizeof(*resolve->on_id), compare_ids);
+	error = 0;
+
+done:
+	git_mwindow_close(&window);
+	if (error)
+		git_pack_resolve_free(resolve);
+	else
+		*out = resolve;
+	return error;
+}
+
+void git_pack_resolve_free(git_pack_resolve *resolve)
+{
+	if (!resolve)
+		return;
+
+	git__free(resolve->on_offset);
+	git__free(resolve->on_id);
+	git__free(resolve);
+}
+
+static bool read_at(int fd, unsigned char *into, size_t len, off64_t at)
+{
+	ssize_t got;
+
+	while (len) {
+		got = p_pread(fd, into, min(len, (size_t)INT_MAX), at);
+		if (got < 0 && errno == EINTR)
+			continue;
+		if (got <= 0)
+			return false;
+		into += got;
+		at += got;
+		len -= (size_t)got;
+	}
+	return true;
+}
+
+/* Other threads wait here while one has large objects. */
+static void take_large(struct worker *worker)
+{
+	if (!worker->has_large && !worker->resolve->alone) {
+		git_mutex_lock(&worker->resolve->large);
+		worker->has_large = true;
+	}
+}
+
+/* What is stored at `at`: an object, or the text of a delta */
+static bool inflate_at(
+	void **out,
+	struct header *header,
+	uint32_t *crc,
+	struct worker *worker,
+	off64_t at)
+{
+	git_pack_resolve *resolve = worker->resolve;
+	size_t next = place_of(resolve->starts, resolve->starts_len, at + 1);
+	off64_t end = resolve->end;
+	size_t len;
+	unsigned char *data;
+	int done;
+
+	if (next < resolve->starts_len)
+		end = resolve->starts[next];
+	else if (at <= resolve->starts[resolve->starts_len - 1])
+		end = resolve->list_end;
+
+	if (end <= at || (uint64_t)(end - at) > LARGEST)
+		return false;
+	len = (size_t)(end - at);
+
+	if (len > worker->raw_size) {
+		git__free(worker->raw);
+		worker->raw_size = len < 65536 ? 65536 : len;
+		if ((worker->raw = git__malloc(worker->raw_size)) == NULL) {
+			worker->raw_size = 0;
+			return false;
+		}
+	}
+
+	if (!read_at(resolve->options.pack->mwf.fd, worker->raw, len, at) ||
+	    !read_header(header, worker->raw, len, at, resolve->options.oid_type) ||
+	    header->size > LARGEST)
+		return false;
+
+	if (header->size >= LARGE)
+		take_large(worker);
+
+	if (crc)
+		*crc = htonl((uint32_t)crc32(crc32(0L, Z_NULL, 0), worker->raw, (uInt)len));
+
+	if ((data = git__malloc((size_t)header->size + 1)) == NULL)
+		return false;
+
+	if (inflateReset(&worker->zlib) != Z_OK) {
+		git__free(data);
+		return false;
+	}
+	worker->zlib.next_in = worker->raw + header->len;
+	worker->zlib.avail_in = (uInt)(len - header->len);
+	worker->zlib.next_out = data;
+	worker->zlib.avail_out = (uInt)header->size + 1;
+	done = inflate(&worker->zlib, Z_FINISH);
+
+	/* (the next object begins where this one ends) */
+	if (done != Z_STREAM_END || worker->zlib.avail_in || worker->zlib.avail_out != 1) {
+		git__free(data);
+		return false;
+	}
+
+	if (worker->raw_size > LARGE) {
+		git__free(worker->raw);
+		worker->raw = NULL;
+		worker->raw_size = 0;
+	}
+
+	data[header->size] = '\0';
+	*out = data;
+	return true;
+}
+
+static struct content *unpack_root(struct worker *worker, off64_t at)
+{
+	struct header header;
+	void *data;
+
+	if (!inflate_at(&data, &header, NULL, worker, at))
+		return NULL;
+
+	if (header.type != GIT_OBJECT_COMMIT && header.type != GIT_OBJECT_TREE &&
+	    header.type != GIT_OBJECT_BLOB && header.type != GIT_OBJECT_TAG) {
+		git__free(data);
+		return NULL;
+	}
+
+	return content_new((git_object_t)header.type, data, (size_t)header.size);
+}
+
+/*
+ * `base` is the object with the name `base_id` at `base_at`. The delta has to
+ * say so, too: nothing else checks these bytes, and the checksum in the index
+ * is made of what is read here.
+ */
+static struct content *unpack_delta(
+	struct worker *worker,
+	off64_t at,
+	const struct content *base,
+	off64_t base_at,
+	const git_oid *base_id,
+	uint32_t *crc)
+{
+	struct header header;
+	void *delta, *data = NULL;
+	size_t base_len, len;
+	int error;
+
+	if (!inflate_at(&delta, &header, crc, worker, at))
+		return NULL;
+
+	if (header.type == GIT_PACKFILE_OFS_DELTA ? header.base != base_at :
+	    header.type != GIT_PACKFILE_REF_DELTA ||
+	    memcmp(header.base_id, base_id->id, git_oid_size(worker->resolve->options.oid_type)) != 0) {
+		git__free(delta);
+		return NULL;
+	}
+
+	if (git_delta_read_header(&base_len, &len, delta, (size_t)header.size) < 0 ||
+	    base_len != base->len || len > LARGEST) {
+		git__free(delta);
+		return NULL;
+	}
+
+	if (len >= LARGE)
+		take_large(worker);
+
+	error = git_delta_apply(&data, &len, base->data, base->len, delta, (size_t)header.size);
+	git__free(delta);
+
+	return error < 0 ? NULL : content_new(base->type, data, len);
+}
+
+/*
+ * The first of the line keeps its content: all others can be made from it.
+ * What is far from `at` goes first; it is needed last.
+ */
+static void keep_less(struct worker *worker, size_t at)
+{
+	size_t most = max(worker->resolve->options.keep_most, KEEP_LEAST);
+	struct branch *branch;
+
+	while (worker->kept > most && worker->first_kept < at) {
+		branch = &worker->line.ptr[worker->first_kept++];
+		if (branch->content) {
+			worker->kept -= branch->content->len;
+			content_free(branch->content);
+			branch->content = NULL;
+		}
+	}
+}
+
+/*
+ * Makes it again when it was given up, and keeps what lies above it as far as
+ * it may: that is needed next. So one long way down does for many steps back.
+ */
+static struct content *content_of_last(struct worker *worker)
+{
+	size_t last = worker->line.size - 1, i = last;
+	struct branch *line = worker->line.ptr;
+
+	while (!line[i].content)
+		i--;
+
+	if (i < last && worker->first_kept > i + 1)
+		worker->first_kept = i + 1;
+
+	for (; i < last; i++) {
+		/* (the way down can be long) */
+		if (git_atomic32_get(&worker->resolve->stop) ||
+		    (line[i + 1].content = unpack_delta(worker, line[i + 1].at,
+				line[i].content, line[i].at, &line[i].oid, NULL)) == NULL)
+			return NULL;
+		worker->kept += line[i + 1].content->len;
+
+		/* (nothing is left to do on this one) */
+		if (i && !branches(&line[i])) {
+			worker->kept -= line[i].content->len;
+			content_free(line[i].content);
+			line[i].content = NULL;
+		}
+		keep_less(worker, i + 1);
+	}
+
+	return line[last].content;
+}
+
+static void leave_last(struct worker *worker)
+{
+	struct branch *branch = git_array_pop(worker->line);
+
+	if (branch->content) {
+		if (worker->line.size)
+			worker->kept -= branch->content->len;
+		content_free(branch->content);
+	}
+	if (worker->first_kept > worker->line.size)
+		worker->first_kept = worker->line.size;
+}
+
+/* With the lock. (A wait can end without a reason, so this counts anew.) */
+static void count_hungry(git_pack_resolve *resolve)
+{
+	git_atomic32_set(&resolve->hungry, resolve->asleep > resolve->given);
+}
+
+/* Half of the branches that are left where the line begins, for a thread that waits */
+static void give_away(struct worker *worker)
+{
+	git_pack_resolve *resolve = worker->resolve;
+	struct branch *branch = NULL;
+	struct gift *gift;
+	size_t i, count;
+
+	for (i = 0; i < worker->line.size; i++) {
+		branch = &worker->line.ptr[i];
+		if (branch->content && branches(branch) > (i + 1 == worker->line.size))
+			break;
+	}
+	if (i == worker->line.size || (gift = git__calloc(1, sizeof(*gift))) == NULL)
+		return;
+
+	gift->branch = *branch;
+	if ((count = branch->offset_end - branch->offset) > 0) {
+		count = (count + 1) / 2;
+		branch->offset_end -= count;
+		gift->branch.offset = branch->offset_end;
+		gift->branch.id = gift->branch.id_end;
+	} else {
+		count = (branch->id_end - branch->id + 1) / 2;
+		branch->id_end -= count;
+		gift->branch.id = branch->id_end;
+	}
+	git_atomic32_inc(&gift->branch.content->users);
+
+	git_mutex_lock(&resolve->lock);
+	gift->next = resolve->gifts;
+	resolve->gifts = gift;
+	resolve->given++;
+	count_hungry(resolve);
+	git_cond_signal(&resolve->work);
+	git_mutex_unlock(&resolve->lock);
+}
+
+/* The next branch: a gift, else a root. False: all is done. */
+static bool take_work(struct worker *worker)
+{
+	git_pack_resolve *resolve = worker->resolve;
+	struct branch branch = { 0 };
+	struct gift *gift;
+	bool found = false;
+
+	git_mutex_lock(&resolve->lock);
+	resolve->waiting++;
+	for (;;) {
+		if (git_atomic32_get(&resolve->stop))
+			break;
+
+		if ((gift = resolve->gifts) != NULL) {
+			resolve->gifts = gift->next;
+			resolve->given--;
+			count_hungry(resolve);
+			branch = gift->branch;
+			git__free(gift);
+			found = true;
+			break;
+		}
+
+		while (!found && resolve->root < resolve->roots_len) {
+			branch.at = resolve->roots[resolve->root].at;
+			find_deltas(resolve, &branch, resolve->roots[resolve->root].id);
+			resolve->root++;
+			found = branches(&branch) > 0;
+		}
+		if (found)
+			break;
+
+		/* (whoever works can still give something away) */
+		if (resolve->waiting == resolve->workers)
+			break;
+
+		resolve->asleep++;
+		count_hungry(resolve);
+		git_cond_wait(&resolve->work, &resolve->lock);
+		resolve->asleep--;
+		count_hungry(resolve);
+
+		if (resolve->waiting == resolve->workers && !resolve->gifts)
+			break;
+	}
+	if (found) {
+		resolve->waiting--;
+	} else {
+		/* It is over: each one that waits wakes up the next. */
+		git_cond_signal(&resolve->work);
+		git_cond_signal(&resolve->news);
+	}
+	git_mutex_unlock(&resolve->lock);
+
+	if (found) {
+		struct branch *first = git_array_alloc(worker->line);
+
+		if (!first) {
+			content_free(branch.content);
+			git_atomic32_set(&resolve->left_out, 1);
+			return take_work(worker);
+		}
+		*first = branch;
+		worker->kept = 0;
+		worker->first_kept = 1;
+	}
+
+	return found;
+}
+
+static void save(struct worker *worker, const git_pack_resolved *object)
+{
+	git_pack_resolve *resolve = worker->resolve;
+	int error;
+
+	git_mutex_lock(&resolve->lock);
+	if (!resolve->failed) {
+		if ((error = resolve->options.save(object, resolve->options.payload)) < 0) {
+			resolve->failed = error;
+			git_atomic32_set(&resolve->stop, 1);
+		} else if (error) {
+			git_atomic32_set(&resolve->left_out, 1);
+		} else {
+			git_pack_resolve__count++;
+		}
+		if (!resolve->changed && !resolve->alone) {
+			resolve->changed = true;
+			git_cond_signal(&resolve->news);
+		}
+	}
+	git_mutex_unlock(&resolve->lock);
+
+	if (resolve->alone && !resolve->failed) {
+		resolve->options.shown(resolve->options.payload);
+		if ((error = resolve->options.progress(resolve->options.payload)) < 0) {
+			resolve->failed = error;
+			git_atomic32_set(&resolve->stop, 1);
+		}
+	}
+}
+
+/* One delta on the last of the line */
+static bool unpack_next(struct worker *worker)
+{
+	git_pack_resolve *resolve = worker->resolve;
+	git_object_id_options id_options = GIT_OBJECT_ID_OPTIONS_INIT;
+	git_pack_resolved object = { 0 };
+	struct branch branch = { 0 }, *last, *added;
+	struct content *base, *content;
+
+	last = git_array_last(worker->line);
+	if ((base = content_of_last(worker)) == NULL) {
+		/* nor can anything on it */
+		last->offset = last->offset_end;
+		last->id = last->id_end;
+		return false;
+	}
+
+	object.delta = last->offset < last->offset_end ?
+		resolve->on_offset[last->offset++].delta :
+		resolve->on_id[last->id++].delta;
+	object.at = resolve->deltas[object.delta];
+
+	if ((content = unpack_delta(worker, object.at, base, last->at, &last->oid, &object.crc)) == NULL)
+		return false;
+
+	id_options.object_type = content->type;
+	id_options.oid_type = resolve->options.oid_type;
+	if (git_object_id_from_buffer(&object.id, content->data, content->len, &id_options) < 0) {
+		content_free(content);
+		return false;
+	}
+
+	object.type = content->type;
+	object.data = content->data;
+	object.len = content->len;
+	object.base = base->data;
+	object.base_len = base->len;
+	object.seen = worker->seen;
+	if (resolve->options.see(&object, resolve->options.payload) < 0) {
+		content_free(content);
+		return false;
+	}
+	worker->seen = object.seen;
+	save(worker, &object);
+
+	/* (the last delta of an object: nobody needs it any more, but the first of the line) */
+	if (!branches(last) && worker->line.size > 1) {
+		worker->kept -= base->len;
+		content_free(base);
+		last->content = NULL;
+	}
+
+	branch.at = object.at;
+	find_deltas(resolve, &branch, &object.id);
+	if (!branches(&branch)) {
+		content_free(content);
+		return true;
+	}
+
+	if ((added = git_array_alloc(worker->line)) == NULL) {
+		content_free(content);
+		return false;
+	}
+	branch.content = content;
+	*added = branch;
+	worker->kept += content->len;
+	keep_less(worker, worker->line.size - 1);
+	return true;
+}
+
+static void *work(void *payload)
+{
+	struct worker *worker = payload;
+	git_pack_resolve *resolve = worker->resolve;
+	struct branch *first;
+
+	while (take_work(worker)) {
+		first = worker->line.ptr;
+
+		if (!first->content && (first->content = unpack_root(worker, first->at)) == NULL) {
+			git_atomic32_set(&resolve->left_out, 1);
+			worker->line.size = 0;
+		} else if (first->content->len >= LARGE) {
+			take_large(worker);
+		}
+
+		while (worker->line.size && !git_atomic32_get(&resolve->stop)) {
+			if (!branches(git_array_last(worker->line))) {
+				leave_last(worker);
+				continue;
+			}
+
+			if (!unpack_next(worker))
+				git_atomic32_set(&resolve->left_out, 1);
+
+			if (!worker->has_large && git_atomic32_get(&resolve->hungry))
+				give_away(worker);
+		}
+
+		while (worker->line.size)
+			leave_last(worker);
+
+		if (worker->has_large) {
+			git_mutex_unlock(&resolve->large);
+			worker->has_large = false;
+		}
+	}
+
+	return NULL;
+}
+
+static bool worker_init(struct worker *worker, git_pack_resolve *resolve)
+{
+	worker->resolve = resolve;
+	worker->has_zlib = inflateInit(&worker->zlib) == Z_OK;
+	return worker->has_zlib;
+}
+
+static void worker_dispose(struct worker *worker)
+{
+	if (worker->has_zlib)
+		inflateEnd(&worker->zlib);
+	git__free(worker->raw);
+	git_array_clear(worker->line);
+	if (worker->seen)
+		worker->resolve->options.forget(worker->seen);
+}
+
+/* The caller's thread shows the progress while the others work. */
+static void show_until_done(git_pack_resolve *resolve)
+{
+	int error;
+
+	git_mutex_lock(&resolve->lock);
+	while (resolve->waiting < resolve->workers && !git_atomic32_get(&resolve->stop)) {
+		if (!resolve->changed) {
+			git_cond_wait(&resolve->news, &resolve->lock);
+			continue;
+		}
+
+		resolve->changed = false;
+		resolve->options.shown(resolve->options.payload);
+		git_mutex_unlock(&resolve->lock);
+		error = resolve->options.progress(resolve->options.payload);
+		git_mutex_lock(&resolve->lock);
+
+		if (error < 0 && !resolve->failed) {
+			resolve->failed = error;
+			git_atomic32_set(&resolve->stop, 1);
+		}
+	}
+	git_cond_signal(&resolve->work);
+	git_mutex_unlock(&resolve->lock);
+}
+
+static int run_threads(git_pack_resolve *resolve, unsigned int count)
+{
+	struct worker *workers;
+	git_thread *threads;
+	unsigned int i, started = 0;
+	int error = 0;
+
+	workers = git__calloc(count, sizeof(*workers));
+	threads = git__calloc(count, sizeof(*threads));
+	if (!workers || !threads) {
+		git__free(workers);
+		git__free(threads);
+		return -1;
+	}
+
+	/* (none can find that all the others wait before all are counted) */
+	git_mutex_lock(&resolve->lock);
+	for (i = 0; i < count; i++) {
+		if (!worker_init(&workers[i], resolve) ||
+		    git_thread_create(&threads[started], work, &workers[i]) != 0)
+			break;
+		started++;
+	}
+	resolve->workers = started;
+	git_mutex_unlock(&resolve->lock);
+
+	if (started)
+		show_until_done(resolve);
+
+	for (i = 0; i < started; i++)
+		git_thread_join(&threads[i], NULL);
+
+	/* nothing was done */
+	if (!started)
+		error = 1;
+
+	for (i = 0; i < count; i++) {
+		if (workers[i].resolve)
+			worker_dispose(&workers[i]);
+	}
+	git__free(workers);
+	git__free(threads);
+	return error;
+}
+
+static int run_alone(git_pack_resolve *resolve)
+{
+	struct worker worker = { 0 };
+	int error = 1;
+
+	resolve->alone = true;
+	resolve->workers = 1;
+	if (worker_init(&worker, resolve)) {
+		work(&worker);
+		error = 0;
+	}
+	worker_dispose(&worker);
+	return error;
+}
+
+int git_pack_resolve_run(
+	git_pack_resolve *resolve,
+	const git_pack_resolve_root *roots,
+	size_t roots_len,
+	off64_t end)
+{
+	unsigned int threads = resolve->options.threads;
+	struct gift *gift;
+	int error;
+
+	resolve->end = end;
+	resolve->roots = roots;
+	resolve->roots_len = roots_len;
+	resolve->root = 0;
+	resolve->waiting = resolve->workers = 0;
+	resolve->asleep = resolve->given = 0;
+	resolve->changed = resolve->alone = false;
+	resolve->failed = 0;
+	git_atomic32_set(&resolve->hungry, 0);
+	git_atomic32_set(&resolve->stop, 0);
+	git_atomic32_set(&resolve->left_out, 0);
+
+#ifndef GIT_THREADS
+	threads = 1;
+#endif
+
+	if (git_mutex_init(&resolve->lock) != 0)
+		return -1;
+	git_mutex_init(&resolve->large);
+	git_cond_init(&resolve->work);
+	git_cond_init(&resolve->news);
+
+	/* (roots that come later are the bases of a thin pack, one by one) */
+	if (threads > 1 && resolve->deltas_len >= FEW && roots_len > 1)
+		error = run_threads(resolve, threads);
+	else
+		error = run_alone(resolve);
+
+	while ((gift = resolve->gifts) != NULL) {
+		resolve->gifts = gift->next;
+		content_free(gift->branch.content);
+		git__free(gift);
+	}
+
+	git_cond_free(&resolve->news);
+	git_cond_free(&resolve->work);
+	git_mutex_free(&resolve->large);
+	git_mutex_free(&resolve->lock);
+
+	if (error)
+		return error;
+	if (resolve->failed)
+		return resolve->failed;
+	return git_atomic32_get(&resolve->left_out);
+}
diff --git a/libgit2/src/libgit2/pack_resolve.h b/libgit2/src/libgit2/pack_resolve.h
new file mode 100644
index 00000000..67d3343a
--- /dev/null
+++ b/libgit2/src/libgit2/pack_resolve.h
@@ -0,0 +1,80 @@
+/*
+ * Simple Git Desktop: README.md, patch 26.
+ *
+ * Unpacks the deltas of a new pack, each once, on several threads.
+ */
+#ifndef INCLUDE_pack_resolve_h__
+#define INCLUDE_pack_resolve_h__
+
+#include "common.h"
+
+#include "array.h"
+#include "pack.h"
+
+extern size_t git_pack_resolve__count;
+
+typedef struct git_pack_resolve git_pack_resolve;
+
+/* An object that is no delta. */
+typedef struct {
+	off64_t at;
+	const git_oid *id;
+} git_pack_resolve_root;
+
+/* An object that was a delta. */
+typedef struct {
+	size_t delta; /* its place in the list */
+	off64_t at;
+	git_oid id;
+	uint32_t crc; /* of its bytes in the pack */
+	git_object_t type;
+	const char *data;
+	size_t len;
+	const char *base; /* what it was a delta to */
+	size_t base_len;
+	void *seen; /* for `see` and `save`: one for each thread */
+} git_pack_resolved;
+
+typedef struct {
+	struct git_pack_file *pack;
+	git_oid_t oid_type;
+	unsigned int threads; /* at most; 1 for none beside the caller's */
+	size_t keep_most; /* bytes of bases that each thread keeps */
+
+	/* Looks at an object; on several threads at once. */
+	int (*see)(git_pack_resolved *object, void *payload);
+	/* Notes it, one at a time. 1: it cannot be noted. */
+	int (*save)(const git_pack_resolved *object, void *payload);
+	/* Forgets what `see` has made for a thread. */
+	void (*forget)(void *seen);
+	/* `shown` copies the numbers, `progress` shows them: on the caller's thread. */
+	void (*shown)(void *payload);
+	int (*progress)(void *payload);
+	void *payload;
+} git_pack_resolve_options;
+
+/*
+ * `starts`: where each object of the pack begins, `deltas`: where each delta
+ * does; both in order. `end`: where the last object ends. The lists have to
+ * live as long as the result. 1: this pack is not for us.
+ */
+int git_pack_resolve_new(
+	git_pack_resolve **out,
+	const git_pack_resolve_options *options,
+	const off64_t *starts, size_t starts_len,
+	const off64_t *deltas, size_t deltas_len,
+	off64_t end);
+
+/*
+ * Unpacks what hangs on these. 0: all that can be, 1: something could not be
+ * unpacked or noted, and the caller has to look at what is left.
+ */
+int git_pack_resolve_run(
+	git_pack_resolve *resolve,
+	const git_pack_resolve_root *roots,
+	size_t roots_len,
+	off64_t end);
+
+void git_pack_resolve_free(git_pack_resolve *resolve);
+
+#endif
```

### 63. index.c, util/hash.c, util/hash/checksum.c and win32.c, build.rs (the checksum of an index without the search for a collision)

libgit2 makes every SHA-1 with code that also looks for the marks of a collision attack, and that takes several times as long as
the number itself. For an object that search stays: its number is its name. The number at the end of an index names nothing and
only tells damage, and it's made over the whole file at each reading and each writing. So the index alone, at both places, uses a
second SHA-1, `GIT_HASH_ALGORITHM_SHA1_CHECKSUM`, from the library that SHA-256 already comes from: OpenSSL on Linux,
CommonCrypto on macOS, CNG on Windows, and without the feature `https` libgit2's own code with the search turned off. The number is
the same one. A repository with SHA-256 ids is read and written as before.

Tests: `cargo test -p sgd_core --test native_index_checksum`.

```diff
diff --git a/build.rs b/build.rs
index d221aa4e..c2975fae 100644
--- a/build.rs
+++ b/build.rs
@@ -231,6 +231,8 @@ The build is now aborting. To disable, unset the variable or use `LIBGIT2_NO_VEN
     cfg.file("libgit2/src/util/hash/collisiondetect.c");
     cfg.file("libgit2/src/util/hash/sha1dc/sha1.c");
     cfg.file("libgit2/src/util/hash/sha1dc/ubc_check.c");
+    // Simple Git Desktop: README.md, patch 63
+    cfg.file("libgit2/src/util/hash/checksum.c");
 
     if https {
         if windows {
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index ba125886..05e88190 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -2922,6 +2922,18 @@ static int read_extension(size_t *read_len, git_index *index, size_t checksum_si
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: the checksum of an index tells damage and names no
+ * object, so it's made without the search for a collision attack. See
+ * third_party/libgit2-sys/README.md, patch 63.
+ */
+static git_hash_algorithm_t checksum_algorithm(const git_index *index)
+{
+	return index->oid_type == GIT_OID_SHA1 ?
+		GIT_HASH_ALGORITHM_SHA1_CHECKSUM :
+		git_oid_algorithm(index->oid_type);
+}
+
 static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 {
 	int error = 0;
@@ -2949,7 +2961,7 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 	 * it to the provided checksum in the footer.
 	 */
 	git_hash_buf(checksum, buffer, buffer_size - checksum_size,
-		git_oid_algorithm(index->oid_type));
+		checksum_algorithm(index));
 
 	/* Parse header */
 	if ((error = read_header(&header, buffer)) < 0)
@@ -4069,6 +4081,15 @@ int git_indexwriter_init(
 	/* Simple Git Desktop: README.md, patch 34 */
 	writer->file.fsync_how = p_fsync_wanted(P_FSYNC_INDEX, 0);
 
+	/* Simple Git Desktop: nothing is written yet (README.md, patch 63) */
+	git_hash_ctx_cleanup(&writer->file.digest);
+
+	if ((error = git_hash_ctx_init(&writer->file.digest, checksum_algorithm(index))) < 0) {
+		writer->file.compute_digest = 0;
+		git_filebuf_cleanup(&writer->file);
+		return error;
+	}
+
 	writer->should_write = 1;
 
 	return 0;
diff --git a/libgit2/src/util/hash.c b/libgit2/src/util/hash.c
index ff900cea..43529823 100644
--- a/libgit2/src/util/hash.c
+++ b/libgit2/src/util/hash.c
@@ -27,6 +27,9 @@ int git_hash_ctx_init(git_hash_ctx *ctx, git_hash_algorithm_t algorithm)
 	case GIT_HASH_ALGORITHM_SHA256:
 		error = git_hash_sha256_ctx_init(&ctx->ctx.sha256);
 		break;
+	case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
+		error = git_hash_checksum_ctx_init(&ctx->ctx.checksum);
+		break;
 	default:
 		git_error_set(GIT_ERROR_INTERNAL, "unknown hash algorithm");
 		error = -1;
@@ -45,6 +48,9 @@ void git_hash_ctx_cleanup(git_hash_ctx *ctx)
 	case GIT_HASH_ALGORITHM_SHA256:
 		git_hash_sha256_ctx_cleanup(&ctx->ctx.sha256);
 		return;
+	case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
+		git_hash_checksum_ctx_cleanup(&ctx->ctx.checksum);
+		return;
 	default:
 		/* unreachable */ ;
 	}
@@ -57,6 +63,8 @@ int git_hash_init(git_hash_ctx *ctx)
 		return git_hash_sha1_init(&ctx->ctx.sha1);
 	case GIT_HASH_ALGORITHM_SHA256:
 		return git_hash_sha256_init(&ctx->ctx.sha256);
+	case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
+		return git_hash_checksum_init(&ctx->ctx.checksum);
 	default:
 		/* unreachable */ ;
 	}
@@ -72,6 +80,8 @@ int git_hash_update(git_hash_ctx *ctx, const void *data, size_t len)
 		return git_hash_sha1_update(&ctx->ctx.sha1, data, len);
 	case GIT_HASH_ALGORITHM_SHA256:
 		return git_hash_sha256_update(&ctx->ctx.sha256, data, len);
+	case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
+		return git_hash_checksum_update(&ctx->ctx.checksum, data, len);
 	default:
 		/* unreachable */ ;
 	}
@@ -87,6 +97,8 @@ int git_hash_final(unsigned char *out, git_hash_ctx *ctx)
 		return git_hash_sha1_final(out, &ctx->ctx.sha1);
 	case GIT_HASH_ALGORITHM_SHA256:
 		return git_hash_sha256_final(out, &ctx->ctx.sha256);
+	case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
+		return git_hash_checksum_final(out, &ctx->ctx.checksum);
 	default:
 		/* unreachable */ ;
 	}
diff --git a/libgit2/src/util/hash.h b/libgit2/src/util/hash.h
index 21fcaf04..c7e248db 100644
--- a/libgit2/src/util/hash.h
+++ b/libgit2/src/util/hash.h
@@ -11,6 +11,7 @@
 #include "git2_util.h"
 
 #include "hash/sha.h"
+#include "hash/checksum.h"
 
 typedef struct {
 	void *data;
@@ -20,7 +21,9 @@ typedef struct {
 typedef enum {
 	GIT_HASH_ALGORITHM_NONE = 0,
 	GIT_HASH_ALGORITHM_SHA1,
-	GIT_HASH_ALGORITHM_SHA256
+	GIT_HASH_ALGORITHM_SHA256,
+	/* Simple Git Desktop: hash/checksum.h; never for an object that is made */
+	GIT_HASH_ALGORITHM_SHA1_CHECKSUM
 } git_hash_algorithm_t;
 
 #define GIT_HASH_MAX_SIZE GIT_HASH_SHA256_SIZE
@@ -29,6 +32,7 @@ typedef struct git_hash_ctx {
 	union {
 		git_hash_sha1_ctx sha1;
 		git_hash_sha256_ctx sha256;
+		git_hash_checksum_ctx checksum;
 	} ctx;
 	git_hash_algorithm_t algorithm;
 } git_hash_ctx;
@@ -50,6 +54,7 @@ int git_hash_fmt(char *out, unsigned char *hash, size_t hash_len);
 GIT_INLINE(size_t) git_hash_size(git_hash_algorithm_t algorithm) {
 	switch (algorithm) {
 		case GIT_HASH_ALGORITHM_SHA1:
+		case GIT_HASH_ALGORITHM_SHA1_CHECKSUM:
 			return GIT_HASH_SHA1_SIZE;
 		case GIT_HASH_ALGORITHM_SHA256:
 			return GIT_HASH_SHA256_SIZE;
diff --git a/libgit2/src/util/hash/checksum.c b/libgit2/src/util/hash/checksum.c
new file mode 100644
index 00000000..9eae23c8
--- /dev/null
+++ b/libgit2/src/util/hash/checksum.c
@@ -0,0 +1,109 @@
+/*
+ * Copyright (C) the libgit2 contributors. All rights reserved.
+ *
+ * This file is part of libgit2, distributed under the GNU GPL v2 with
+ * a Linking Exception. For full terms see the included COPYING file.
+ */
+
+/* Simple Git Desktop: see checksum.h. (For Windows it's in win32.c.) */
+
+#include "hash/checksum.h"
+
+#ifndef GIT_SHA256_WIN32
+
+int git_hash_checksum_ctx_init(git_hash_checksum_ctx *ctx)
+{
+	return git_hash_checksum_init(ctx);
+}
+
+void git_hash_checksum_ctx_cleanup(git_hash_checksum_ctx *ctx)
+{
+	GIT_UNUSED(ctx);
+}
+
+#endif
+
+#if defined(GIT_SHA256_OPENSSL)
+
+int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
+{
+	if (SHA1_Init(&ctx->c) != 1) {
+		git_error_set(GIT_ERROR_SHA, "failed to initialize sha1 context");
+		return -1;
+	}
+
+	return 0;
+}
+
+int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len)
+{
+	if (SHA1_Update(&ctx->c, data, len) != 1) {
+		git_error_set(GIT_ERROR_SHA, "failed to update sha1");
+		return -1;
+	}
+
+	return 0;
+}
+
+int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
+{
+	if (SHA1_Final(out, &ctx->c) != 1) {
+		git_error_set(GIT_ERROR_SHA, "failed to finalize sha1");
+		return -1;
+	}
+
+	return 0;
+}
+
+#elif defined(GIT_SHA256_COMMON_CRYPTO)
+
+int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
+{
+	CC_SHA1_Init(&ctx->c);
+	return 0;
+}
+
+int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *_data, size_t len)
+{
+	const unsigned char *data = _data;
+
+	while (len > 0) {
+		CC_LONG chunk = (len > (CC_LONG)-1) ? (CC_LONG)-1 : (CC_LONG)len;
+
+		CC_SHA1_Update(&ctx->c, data, chunk);
+
+		data += chunk;
+		len -= chunk;
+	}
+
+	return 0;
+}
+
+int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
+{
+	CC_SHA1_Final(out, &ctx->c);
+	return 0;
+}
+
+#elif !defined(GIT_SHA256_WIN32)
+
+int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
+{
+	SHA1DCInit(&ctx->c);
+	SHA1DCSetUseDetectColl(&ctx->c, 0);
+	return 0;
+}
+
+int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len)
+{
+	SHA1DCUpdate(&ctx->c, data, len);
+	return 0;
+}
+
+int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
+{
+	SHA1DCFinal(out, &ctx->c);
+	return 0;
+}
+
+#endif
diff --git a/libgit2/src/util/hash/checksum.h b/libgit2/src/util/hash/checksum.h
new file mode 100644
index 00000000..114ed116
--- /dev/null
+++ b/libgit2/src/util/hash/checksum.h
@@ -0,0 +1,40 @@
+/*
+ * Copyright (C) the libgit2 contributors. All rights reserved.
+ *
+ * This file is part of libgit2, distributed under the GNU GPL v2 with
+ * a Linking Exception. For full terms see the included COPYING file.
+ */
+
+#ifndef INCLUDE_hash_checksum_h__
+#define INCLUDE_hash_checksum_h__
+
+/*
+ * Simple Git Desktop: SHA-1 as a checksum, without the search for a collision
+ * attack: the same number, several times as fast. It's for what only tells
+ * damage. It comes from the library that SHA-256 comes from. See
+ * third_party/libgit2-sys/README.md, patch 63.
+ */
+
+#include "hash/sha.h"
+
+#if defined(GIT_SHA256_OPENSSL)
+# include <openssl/sha.h>
+typedef struct { SHA_CTX c; } git_hash_checksum_ctx;
+#elif defined(GIT_SHA256_COMMON_CRYPTO)
+# include <CommonCrypto/CommonDigest.h>
+typedef struct { CC_SHA1_CTX c; } git_hash_checksum_ctx;
+#elif defined(GIT_SHA256_WIN32)
+typedef struct { git_hash_win32_ctx c; } git_hash_checksum_ctx;
+#else
+# include "sha1dc/sha1.h"
+typedef struct { SHA1_CTX c; } git_hash_checksum_ctx;
+#endif
+
+int git_hash_checksum_ctx_init(git_hash_checksum_ctx *ctx);
+void git_hash_checksum_ctx_cleanup(git_hash_checksum_ctx *ctx);
+
+int git_hash_checksum_init(git_hash_checksum_ctx *ctx);
+int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len);
+int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx);
+
+#endif
diff --git a/libgit2/src/util/hash/win32.c b/libgit2/src/util/hash/win32.c
index f80c0d5c..a47ad8c0 100644
--- a/libgit2/src/util/hash/win32.c
+++ b/libgit2/src/util/hash/win32.c
@@ -6,6 +6,7 @@
  */
 
 #include "win32.h"
+#include "hash/checksum.h"
 
 #include "runtime.h"
 
@@ -547,3 +548,34 @@ void git_hash_sha256_ctx_cleanup(git_hash_sha256_ctx *ctx)
 }
 
 #endif
+
+/* Simple Git Desktop: SHA-1 as a checksum, see checksum.h */
+
+#ifdef GIT_SHA256_WIN32
+
+int git_hash_checksum_ctx_init(git_hash_checksum_ctx *ctx)
+{
+	return hash_sha1_win32_ctx_init(&ctx->c);
+}
+
+void git_hash_checksum_ctx_cleanup(git_hash_checksum_ctx *ctx)
+{
+	hash_win32_cleanup(&ctx->c);
+}
+
+int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
+{
+	return hash_win32_init(&ctx->c);
+}
+
+int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len)
+{
+	return hash_win32_update(&ctx->c, data, len);
+}
+
+int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
+{
+	return hash_win32_final(out, &ctx->c);
+}
+
+#endif
```

### 70. index.c and lib.rs (an index is parsed once in one action)

An action that writes the index looks at it before its lock, compares the file under the lock byte by byte with what it read,
edits a private copy and gives its caller a handle with the index as it is then. libgit2 can only read an index from a file, so
the same bytes were parsed three times, and their checksum made as often (three times 60 to 90 ms with 100,000 files).
`git_index__read_buffer` reads an index from bytes that are in memory, with every look of an ordinary reading: the checksum, the
number of entries, the extensions. `git_index__set_path` then names the file that holds the same bytes. The stamp by which
libgit2 notices another program's write is taken from that file before the caller compares its content, or, when the index's
own file was renamed, stays the one of its writing.

Tests: `cargo test -p sgd_core --lib index_txn` (each cut and each changed byte is refused in the same words as from a file; a
write by another program between the reading and the lock, before the end and after it is noticed).

```diff
diff --git a/lib.rs b/lib.rs
index ba4c035b..cea30758 100644
--- a/lib.rs
+++ b/lib.rs
@@ -3762,6 +3762,9 @@ extern "C" {
         buffer: *const c_char,
         len: size_t,
     ) -> c_int;
+    // Simple Git Desktop: defined in index.c; see README.md, section 70.
+    pub fn git_index__read_buffer(index: *mut git_index, buffer: *const c_char, len: size_t) -> c_int;
+    pub fn git_index__set_path(index: *mut git_index, path: *const c_char, moved: c_int) -> c_int;
     pub fn git_index_write_tree_to(
         out: *mut git_oid,
         index: *mut git_index,
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 8c8f5c27..e534cd90 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -975,6 +975,67 @@ int git_index__set_tree_cache(git_index *index, const char *buffer, size_t len)
 	return error;
 }
 
+/*
+ * Simple Git Desktop: reads an index from the bytes of its file; `buffer[len]`
+ * must be zero, as after `git_futils_readbuffer`: a path of version 4 is read
+ * up to its zero. The index belongs to no file until `git_index__set_path`. See
+ * third_party/libgit2-sys/README.md, patch 70.
+ */
+int git_index__read_buffer(git_index *index, const char *buffer, size_t len)
+{
+	int error;
+
+	GIT_ASSERT_ARG(index);
+	GIT_ASSERT_ARG(buffer);
+	GIT_ASSERT_ARG(buffer[len] == '\0');
+
+	if ((error = git_index_clear(index)) < 0 ||
+	    (error = parse_index(index, buffer, len)) < 0)
+		return error;
+
+	index->dirty = 0;
+	return 0;
+}
+
+/*
+ * Simple Git Desktop: `path` is the index's file from now on, and holds what
+ * the index holds. With `moved` the file this index was written to was renamed
+ * to `path`: its stamp stays, so that a file another program has put there in
+ * the meantime is noticed at the next reading. Without, the stamp is taken from
+ * `path`, and the caller compares the content after that. What is known of the
+ * entries beside the file is forgotten, as after a reading.
+ */
+int git_index__set_path(git_index *index, const char *path, int moved)
+{
+	git_futils_filestamp stamp = {{0}};
+	git_index_entry *entry;
+	char *copy;
+	size_t i;
+
+	GIT_ASSERT_ARG(index);
+	GIT_ASSERT_ARG(path);
+
+	if (!moved && git_futils_filestamp_check(&stamp, path) < 0) {
+		git_error_set(GIT_ERROR_INDEX, "the index file '%s' is not there", path);
+		return GIT_ENOTFOUND;
+	}
+
+	copy = git__strdup(path);
+	GIT_ERROR_CHECK_ALLOC(copy);
+
+	git__free(index->index_file_path);
+	index->index_file_path = copy;
+	index->on_disk = 1;
+	index->dirty = 0;
+	if (!moved)
+		git_futils_filestamp_set(&index->stamp, &stamp);
+
+	git_vector_foreach(&index->entries, i, entry)
+		entry->flags_extended &= GIT_INDEX_ENTRY_EXTENDED_FLAGS;
+
+	return 0;
+}
+
 size_t git_index_entrycount(const git_index *index)
 {
 	GIT_ASSERT_ARG(index);
```

### 79. transports/local.c, transports/smart_protocol.c, refdb_fs.c, iterator.c, iterator.h and sys/refdb_backend.h (a reference that can't be read is not one that is gone)

A walk over the references leaves out a loose file that it can't read and a folder that it can't open. The transport for a
folder listed the other repository's references by that walk. So a damaged branch looked like a deleted one, and a fetch that
prunes deleted the remote-tracking branch, which can be the last copy.

- `git_reference_iterator` has a new field, `tell_unreadable`. Who sets it gets what the walk could not read as a reference with
  an id of zeros, and an error when the walk over the files ended early. A folder has a `/` at the end of its name. Nobody else
  sees a difference. `iterator.c` keeps the folders that it passed over for this.
- `local.c` sets it. For a fetch, a reference that can't be read, that leads to one, or whose object is missing or damaged is in
  the list with an id of zeros, as Git's server lists it (before, some of these stopped every fetch). For a push it is an error. A
  HEAD that can't be read is an error for both. One that was deleted during the walk is left out, and one that is there again
  a moment later is read again; so is a folder (`iterator.c`).
- `smart_protocol.c`: a line in a server's list that is no reference (`NAK`, `ng`, a message) was passed over in silence. Now it
  ends the connection as a protocol error, as with Git.

The caller has to look at the zeros: `network_refs::unreadable` refuses a fetch that asks for such a reference, by name, before
anything is written or pruned. A fetch of other branches goes on, as with Git. In two cases it is stricter than Git, which
prunes there: a folder that can't be opened, and a symbolic reference that ends after `ref:`.

The errors that patch 72 kept as they were are changed by this one.

Tests: `cargo test -p sgd_core --test native_damaged_source`, and `native_folder_list` for the list itself.

```diff
diff --git a/libgit2/include/git2/sys/refdb_backend.h b/libgit2/include/git2/sys/refdb_backend.h
index 63995911..7d488d8f 100644
--- a/libgit2/include/git2/sys/refdb_backend.h
+++ b/libgit2/include/git2/sys/refdb_backend.h
@@ -55,6 +55,14 @@ struct git_reference_iterator {
 	 */
 	void GIT_CALLBACK(free)(
 		git_reference_iterator *iter);
+
+	/**
+	 * Simple Git Desktop: README.md, patch 79. Set by who walks: `next`
+	 * then also gives what it could not read, with an id of zeros, and
+	 * fails when the walk ended early. A folder that could not be opened
+	 * has a `/` at the end of its name.
+	 */
+	unsigned int tell_unreadable : 1;
 };
 
 typedef enum {
diff --git a/libgit2/src/libgit2/iterator.c b/libgit2/src/libgit2/iterator.c
index 120164fd..91f6197e 100644
--- a/libgit2/src/libgit2/iterator.c
+++ b/libgit2/src/libgit2/iterator.c
@@ -1361,9 +1361,9 @@ static int filesystem_iterator_frame_push(
 	git_str root = GIT_STR_INIT;
 	const char *path;
 	filesystem_iterator_entry *entry;
-	struct stat statbuf;
+	struct stat statbuf, there;
 	size_t path_len;
-	int error;
+	int error, tries = 0;
 
 	if (iter->frames.size == FILESYSTEM_MAX_DEPTH) {
 		git_error_set(GIT_ERROR_REPOSITORY,
@@ -1389,9 +1389,28 @@ static int filesystem_iterator_frame_push(
 
 	new_frame->path_len = frame_entry ? frame_entry->path_len : 0;
 
+	/* Simple Git Desktop: README.md, patch 79. A folder that was deleted can be
+	 * there again a moment later: it is opened then, and not passed over. */
+	while ((error = git_fs_path_diriter_init(
+			&diriter, root.ptr, iter->dirload_flags)) < 0 &&
+	       frame_entry && tries++ < 3 && p_lstat(root.ptr, &there) == 0)
+		git_fs_path_diriter_free(&diriter);
+
 	/* Any error here is equivalent to the dir not existing, skip over it */
-	if ((error = git_fs_path_diriter_init(
-			&diriter, root.ptr, iter->dirload_flags)) < 0) {
+	if (error < 0) {
+		char *passed_over;
+
+		if (frame_entry &&
+		    (p_lstat(root.ptr, &there) == 0 ||
+		     (errno != ENOENT && errno != ENOTDIR))) {
+			if ((passed_over = git__strdup(frame_entry->path)) == NULL ||
+			    git_vector_insert(&iter->base.unopened, passed_over) < 0) {
+				git__free(passed_over);
+				error = -1;
+				goto done;
+			}
+		}
+
 		error = GIT_ENOTFOUND;
 		goto done;
 	}
@@ -2368,6 +2387,7 @@ void git_iterator_free(git_iterator *iter)
 	iter->cb->free(iter);
 
 	git_vector_dispose(&iter->pathlist);
+	git_vector_dispose_deep(&iter->unopened);
 	git__free(iter->start);
 	git__free(iter->end);
 
diff --git a/libgit2/src/libgit2/iterator.h b/libgit2/src/libgit2/iterator.h
index 1e067f5e..2fb27dc7 100644
--- a/libgit2/src/libgit2/iterator.h
+++ b/libgit2/src/libgit2/iterator.h
@@ -103,6 +103,10 @@ struct git_iterator {
 	int (*entry_srch)(const void *key, const void *array_member);
 	size_t stat_calls;
 	unsigned int flags;
+
+	/* Simple Git Desktop: README.md, patch 79. The folders (`char *`) that
+	 * a filesystem iterator could not open and passed over. */
+	git_vector unopened;
 };
 
 extern int git_iterator_for_nothing(
diff --git a/libgit2/src/libgit2/refdb_fs.c b/libgit2/src/libgit2/refdb_fs.c
index 0531f428..6995deed 100644
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -908,6 +908,12 @@ typedef struct {
 	git_sortedcache *cache;
 	size_t loose_pos;
 	size_t packed_pos;
+
+	/* Simple Git Desktop: README.md, patch 79. The folders that could not
+	 * be opened, and whether the walk over the files ended early. */
+	git_vector unopened;
+	size_t unopened_pos;
+	bool incomplete;
 } refdb_fs_iter;
 
 static void refdb_fs_backend__iterator_free(git_reference_iterator *_iter)
@@ -915,6 +921,7 @@ static void refdb_fs_backend__iterator_free(git_reference_iterator *_iter)
 	refdb_fs_iter *iter = GIT_CONTAINER_OF(_iter, refdb_fs_iter, parent);
 
 	git_vector_dispose(&iter->loose);
+	git_vector_dispose(&iter->unopened);
 	git_pool_clear(&iter->pool);
 	git_sortedcache_free(iter->cache);
 	git__free(iter);
@@ -974,6 +981,8 @@ static int iter_load_paths(
 	git_iterator *fsit = NULL;
 	git_iterator_options fsit_opts = GIT_ITERATOR_OPTIONS_INIT;
 	const git_index_entry *entry;
+	const char *folder;
+	size_t i;
 	int error = 0;
 
 	git_str_clear(&ctx->path);
@@ -997,7 +1006,7 @@ static int iter_load_paths(
 	git_str_clear(&ctx->ref_name);
 	git_str_put(&ctx->ref_name, ctx->ref_prefix, ctx->ref_prefix_len);
 
-	while (git_iterator_advance(&entry, fsit) == 0) {
+	while ((error = git_iterator_advance(&entry, fsit)) == 0) {
 		char *ref_dup;
 
 		git_str_truncate(&ctx->ref_name, ctx->ref_prefix_len);
@@ -1025,6 +1034,26 @@ static int iter_load_paths(
 			goto done;
 	}
 
+	/* Simple Git Desktop: README.md, patch 79 */
+	if (error != GIT_ITEROVER)
+		ctx->iter->incomplete = true;
+	error = 0;
+
+	git_vector_foreach(&fsit->unopened, i, folder) {
+		char *name;
+
+		git_str_truncate(&ctx->ref_name, ctx->ref_prefix_len);
+		git_str_puts(&ctx->ref_name, folder);
+		if (git__suffixcmp(ctx->ref_name.ptr, "/") != 0)
+			git_str_putc(&ctx->ref_name, '/');
+
+		name = git_pool_strdup(&ctx->iter->pool, ctx->ref_name.ptr);
+		GIT_ERROR_CHECK_ALLOC(name);
+
+		if ((error = git_vector_insert(&ctx->iter->unopened, name)) < 0)
+			goto done;
+	}
+
 done:
 	git_iterator_free(fsit);
 	return error;
@@ -1064,6 +1093,20 @@ done:
 	return error;
 }
 
+/* Simple Git Desktop: README.md, patch 79 */
+static int unreadable_reference(
+	git_reference **out, refdb_fs_backend *backend, const char *name)
+{
+	git_oid none;
+
+	git_oid_clear(&none, backend->oid_type);
+	*out = git_reference__alloc(name, &none, NULL);
+	GIT_ERROR_CHECK_ALLOC(*out);
+
+	(*out)->by_name = true;
+	return 0;
+}
+
 static int refdb_fs_backend__iterator_next(
 	git_reference **out, git_reference_iterator *_iter)
 {
@@ -1072,6 +1115,16 @@ static int refdb_fs_backend__iterator_next(
 	refdb_fs_backend *backend = GIT_CONTAINER_OF(iter->parent.db->backend, refdb_fs_backend, parent);
 	struct packref *ref;
 
+	if (_iter->tell_unreadable) {
+		if (iter->incomplete) {
+			git_error_set(GIT_ERROR_REFERENCE, "the references could not all be listed");
+			return -1;
+		}
+		if (iter->unopened_pos < iter->unopened.length)
+			return unreadable_reference(out, backend,
+				git_vector_get(&iter->unopened, iter->unopened_pos++));
+	}
+
 	while (iter->loose_pos < iter->loose.length) {
 		const char *path = git_vector_get(&iter->loose, iter->loose_pos++);
 
@@ -1087,6 +1140,9 @@ static int refdb_fs_backend__iterator_next(
 			ref->flags |= PACKREF_BY_NAME;
 
 		git_error_clear();
+
+		if (!ref && _iter->tell_unreadable)
+			return unreadable_reference(out, backend, path);
 	}
 
 	error = GIT_ITEROVER;
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index a2c26e9a..432364b8 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -32,6 +32,7 @@
 #include "git2/pack.h"
 #include "git2/commit.h"
 #include "git2/revparse.h"
+#include "git2/sys/refdb_backend.h"
 #include "git2/sys/remote.h"
 
 typedef struct {
@@ -68,6 +69,34 @@ static void free_heads(git_vector *heads)
 	git_vector_dispose(heads);
 }
 
+static int insert_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target)
+{
+	git_remote_head *head = git__calloc(1, sizeof(git_remote_head));
+	int error = -1;
+
+	GIT_ERROR_CHECK_ALLOC(head);
+	git_oid_cpy(&head->oid, id);
+
+	if ((head->name = git__strdup(name)) == NULL ||
+	    (symref_target && (head->symref_target = git__strdup(symref_target)) == NULL) ||
+	    (error = git_vector_insert(&t->refs, head)) < 0)
+		free_head(head);
+
+	return error;
+}
+
+/*
+ * Simple Git Desktop: README.md, patch 79. What can't be read is in the list,
+ * with an id of zeros: it is not the same as what is not there.
+ */
+static int insert_unreadable(transport_local *t, const char *name)
+{
+	git_oid none;
+
+	git_oid_clear(&none, t->oid_type);
+	return insert_head(t, name, &none, NULL);
+}
+
 /* Simple Git Desktop: README.md, patch 72 */
 static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target);
 
@@ -102,60 +131,27 @@ static int add_ref(transport_local *t, const char *name)
 static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target)
 {
 	const char peeled[] = "^{}";
-	git_remote_head *head;
 	git_object *obj = NULL, *target = NULL;
 	git_str buf = GIT_STR_INIT;
 	int error;
 
-	head = git__calloc(1, sizeof(git_remote_head));
-	GIT_ERROR_CHECK_ALLOC(head);
-
-	head->name = git__strdup(name);
-	GIT_ERROR_CHECK_ALLOC(head->name);
-
-	git_oid_cpy(&head->oid, id);
-
-	if (symref_target) {
-		head->symref_target = git__strdup(symref_target);
-		GIT_ERROR_CHECK_ALLOC(head->symref_target);
-	}
-
-	if ((error = git_vector_insert(&t->refs, head)) < 0) {
-		free_head(head);
+	/* (all is read before the first line of it is in the list) */
+	if ((error = git_object_lookup(&obj, t->repo, id, GIT_OBJECT_ANY)) < 0)
 		return error;
-	}
-
-	if ((error = git_object_lookup(&obj, t->repo, &head->oid, GIT_OBJECT_ANY)) < 0)
-		return error;
-
-	head = NULL;
-
-	/* If it's not an annotated tag, or if we're mocking
-	 * git-receive-pack, just get out */
-	if (git_object_type(obj) != GIT_OBJECT_TAG ||
-		t->direction != GIT_DIRECTION_FETCH) {
-		git_object_free(obj);
-		return 0;
-	}
-
-	/* And if it's a tag, peel it, and add it to the list */
-	head = git__calloc(1, sizeof(git_remote_head));
-	GIT_ERROR_CHECK_ALLOC(head);
 
-	if (git_str_join(&buf, 0, name, peeled) < 0) {
-		free_head(head);
-		return -1;
-	}
-	head->name = git_str_detach(&buf);
+	/* An annotated tag has a second line with what it leads to, unless
+	 * we're mocking git-receive-pack */
+	if (git_object_type(obj) == GIT_OBJECT_TAG &&
+	    t->direction == GIT_DIRECTION_FETCH &&
+	    ((error = git_tag_peel(&target, (git_tag *)obj)) < 0 ||
+	     (error = git_str_join(&buf, 0, name, peeled)) < 0))
+		goto done;
 
-	if (!(error = git_tag_peel(&target, (git_tag *)obj))) {
-		git_oid_cpy(&head->oid, git_object_id(target));
-
-		if ((error = git_vector_insert(&t->refs, head)) < 0) {
-			free_head(head);
-		}
-	}
+	if ((error = insert_head(t, name, id, symref_target)) == 0 && target)
+		error = insert_head(t, buf.ptr, git_object_id(target), NULL);
 
+done:
+	git_str_dispose(&buf);
 	git_object_free(obj);
 	git_object_free(target);
 
@@ -172,7 +168,7 @@ static int reference_name_cmp(const void *a, const void *b)
  * All else is looked up, for its answer or its error: what leads to another
  * name, a name that is not valid, and what the iterator marks.
  */
-static int add_listed(transport_local *t, const git_reference *ref)
+static int add_value(transport_local *t, const git_reference *ref)
 {
 	const char *name = git_reference_name(ref);
 	int valid = 0;
@@ -194,6 +190,62 @@ static int add_listed(transport_local *t, const git_reference *ref)
 	return add_ref(t, name);
 }
 
+/* Simple Git Desktop: README.md, patch 79 */
+static int add_listed(transport_local *t, const git_reference *ref)
+{
+	const char *name = git_reference_name(ref);
+	bool folder = git__suffixcmp(name, "/") == 0;
+	git_reference *again = NULL;
+	int error, tries;
+
+	if (folder)
+		return t->direction == GIT_DIRECTION_FETCH ?
+			insert_unreadable(t, name) : 0;
+
+	error = add_value(t, ref);
+
+	/* Deleted since the files were listed? A packed one that the look-up
+	 * misses is there, and one can be written again meanwhile: that one is
+	 * read, and only what stays unreadable is told as such. */
+	for (tries = 0; error == GIT_ENOTFOUND && tries < 10 && ref->by_name &&
+	     git_reference_type(ref) == GIT_REFERENCE_DIRECT &&
+	     git_oid_is_zero(git_reference_target(ref)); tries++) {
+		if (git_reference_lookup(&again, t->repo, name) == GIT_ENOTFOUND) {
+			git_error_clear();
+			return 0;
+		}
+		git_reference_free(again);
+		error = add_value(t, ref);
+	}
+
+	if (error == 0)
+		return 0;
+
+	/* (nothing is pushed beside what can't be read) */
+	if (t->direction != GIT_DIRECTION_FETCH)
+		return error;
+
+	git_error_clear();
+	return insert_unreadable(t, name);
+}
+
+/* A HEAD that can't be read is no repository; what it leads to can be broken. */
+static int add_remote_head(transport_local *t)
+{
+	git_reference *head;
+	int error;
+
+	if ((error = add_ref(t, GIT_HEAD_REF)) == 0)
+		return 0;
+
+	if ((error = git_reference_lookup(&head, t->repo, GIT_HEAD_REF)) < 0)
+		return error;
+
+	git_reference_free(head);
+	git_error_clear();
+	return insert_unreadable(t, GIT_HEAD_REF);
+}
+
 static int store_refs(transport_local *t)
 {
 	git_vector listed = GIT_VECTOR_INIT;
@@ -208,6 +260,8 @@ static int store_refs(transport_local *t)
 	    (error = git_reference_iterator_new(&iter, t->repo)) < 0)
 		goto done;
 
+	iter->tell_unreadable = 1;
+
 	while ((error = git_reference_next(&ref, iter)) == 0) {
 		if ((error = git_vector_insert(&listed, ref)) < 0) {
 			git_reference_free(ref);
@@ -224,7 +278,7 @@ static int store_refs(transport_local *t)
 
 	/* Add HEAD iff direction is fetch */
 	if (t->direction == GIT_DIRECTION_FETCH &&
-	    (error = add_ref(t, GIT_HEAD_REF)) < 0)
+	    (error = add_remote_head(t)) < 0)
 		goto done;
 
 	git_vector_foreach(&listed, i, ref) {
diff --git a/libgit2/src/libgit2/transports/smart_protocol.c b/libgit2/src/libgit2/transports/smart_protocol.c
index a9e61191..a026ebee 100644
--- a/libgit2/src/libgit2/transports/smart_protocol.c
+++ b/libgit2/src/libgit2/transports/smart_protocol.c
@@ -26,6 +26,21 @@
 
 bool git_smart__ofs_delta_enabled = true;
 
+static bool belongs_to_the_list(const git_pkt *pkt, bool first)
+{
+	switch (pkt->type) {
+	case GIT_PKT_REF:
+		return ((const git_pkt_ref *)pkt)->head.name[0] != '\0';
+	case GIT_PKT_FLUSH:
+	case GIT_PKT_SHALLOW:
+		return true;
+	case GIT_PKT_COMMENT:
+		return first;
+	default:
+		return false;
+	}
+}
+
 int git_smart__store_refs(transport_smart *t, int flushes)
 {
 	git_vector *refs = &t->refs;
@@ -75,6 +90,18 @@ int git_smart__store_refs(transport_smart *t, int flushes)
 			return -1;
 		}
 
+		/*
+		 * Simple Git Desktop: README.md, patch 79. A line that is no
+		 * reference was passed over, and whatever it was meant to say
+		 * was then not in the list. A server announces its service
+		 * before the first reference; nothing else belongs here.
+		 */
+		if (!belongs_to_the_list(pkt, flush == 0 && refs->length == 0)) {
+			git_error_set(GIT_ERROR_NET, "protocol error: an unexpected line in the list of references");
+			git_pkt_free(pkt);
+			return -1;
+		}
+
 		if (pkt->type != GIT_PKT_FLUSH && git_vector_insert(refs, pkt) < 0)
 			return -1;
 
```

### 80. index.c (a path of an index file is checked from the first folder that differs)

Reading an index checks every path: no `.git` in any of its spellings, no `.` and no `..`. Each component is looked at by
itself, and in an index the paths stand in order, so most folders were looked at again for every file in them. The check now
begins at the first component that the path does not share with the one before it, which has passed. The folders that count as
shared are compared byte by byte in the finished paths, also in version 4, whose own prefix lengths are not used for this. A
path that does not come after the one before it (out of order, or repeated, as the three sides of a conflict are) is checked
whole. What is added to an index in memory is checked whole as before.

Two things make this exact, and a new version of libgit2 has to keep them: the flags of this check
(`GIT_PATH_REJECT_INDEX_DEFAULTS`) have no rule about the length of a path, and the reading gives no file mode, so the rules
for symbolic links are not asked here.

Reading 100,000 entries: 92 to 67 ms with paths six folders deep, 49 to 45 ms with short ones.

Tests: `cargo test -p sgd_core --test native_libgit2_security` (`an_index_is_refused_exactly_when_one_of_its_paths_is`: random
paths in versions 2 and 4, in and out of order, with `core.protectHFS` and `core.protectNTFS` on and off;
`a_dot_git_beside_or_below_a_name_that_was_looked_at_is_refused`). They pass without the patch too: the answers are the same.
They fail when the check begins inside a component.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index e534cd90..1d70e185 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -1101,6 +1101,24 @@ static void index_entry_adjust_namemask(
 		entry->flags |= GIT_INDEX_ENTRY_NAMEMASK;
 }
 
+static int index_entry_alloc(git_index_entry **out, const char *path)
+{
+	size_t pathlen = strlen(path), alloclen;
+	struct entry_internal *entry;
+
+	GIT_ERROR_CHECK_ALLOC_ADD(&alloclen, sizeof(struct entry_internal), pathlen);
+	GIT_ERROR_CHECK_ALLOC_ADD(&alloclen, alloclen, 1);
+	entry = git__calloc(1, alloclen);
+	GIT_ERROR_CHECK_ALLOC(entry);
+
+	entry->pathlen = pathlen;
+	memcpy(entry->path, path, pathlen);
+	entry->entry.path = entry->path;
+
+	*out = (git_index_entry *)entry;
+	return 0;
+}
+
 /* When `from_workdir` is true, we will validate the paths to avoid placing
  * paths that are invalid for the working directory on the current filesystem
  * (eg, on Windows, we will disallow `GIT~1`, `AUX`, `COM1`, etc).  This
@@ -1114,8 +1132,6 @@ static int index_entry_create(
 	struct stat *st,
 	bool from_workdir)
 {
-	size_t pathlen = strlen(path), alloclen;
-	struct entry_internal *entry;
 	unsigned int path_valid_flags = GIT_PATH_REJECT_INDEX_DEFAULTS;
 	uint16_t mode = 0;
 
@@ -1133,17 +1149,7 @@ static int index_entry_create(
 		return -1;
 	}
 
-	GIT_ERROR_CHECK_ALLOC_ADD(&alloclen, sizeof(struct entry_internal), pathlen);
-	GIT_ERROR_CHECK_ALLOC_ADD(&alloclen, alloclen, 1);
-	entry = git__calloc(1, alloclen);
-	GIT_ERROR_CHECK_ALLOC(entry);
-
-	entry->pathlen = pathlen;
-	memcpy(entry->path, path, pathlen);
-	entry->entry.path = entry->path;
-
-	*out = (git_index_entry *)entry;
-	return 0;
+	return index_entry_alloc(out, path);
 }
 
 static int index_entry_init(
@@ -1275,6 +1281,53 @@ static int index_entry_dup(
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: how much of `path` has been checked with `before`, the
+ * path of the entry before it: the folders both are in. Only where `path` comes
+ * after `before`, as in an index that is in order; none of it otherwise. See
+ * third_party/libgit2-sys/README.md, patch 80.
+ */
+static size_t checked_before(const char *before, const char *path)
+{
+	size_t i, folders = 0;
+
+	for (i = 0; before[i] && before[i] == path[i]; i++) {
+		if (path[i] == '/')
+			folders = i + 1;
+	}
+
+	return (unsigned char)path[i] > (unsigned char)before[i] ? folders : 0;
+}
+
+/*
+ * Simple Git Desktop: `index_entry_dup` of an entry that is read from a file.
+ * `before` is the path of the entry before it, which passed this check, or
+ * NULL. The check of a path for the index looks at each component by itself, so
+ * those of the folders that both are in need not be looked at again.
+ */
+static int index_entry_dup_read(
+	git_index_entry **out,
+	git_index *index,
+	const git_index_entry *src,
+	const char *before)
+{
+	const char *rest = src->path;
+
+	if (before)
+		rest += checked_before(before, src->path);
+
+	if (!git_path_is_valid(INDEX_OWNER(index), rest, 0, GIT_PATH_REJECT_INDEX_DEFAULTS)) {
+		git_error_set(GIT_ERROR_INDEX, "invalid path: '%s'", src->path);
+		return -1;
+	}
+
+	if (index_entry_alloc(out, src->path) < 0)
+		return -1;
+
+	index_entry_cpy(*out, src);
+	return 0;
+}
+
 static void index_entry_cpy_nocache(
 	git_index_entry *tgt,
 	const git_index_entry *src)
@@ -2778,7 +2831,8 @@ static int read_entry(
 	size_t checksum_size,
 	const void *buffer,
 	size_t buffer_size,
-	const char *last)
+	const char *last,
+	const char *before)
 {
 	size_t path_length, path_offset, entry_size;
 	const char *path_ptr;
@@ -2910,7 +2964,7 @@ static int read_entry(
 		return -1;
 	}
 
-	if (index_entry_dup(out, index, &entry) < 0) {
+	if (index_entry_dup_read(out, index, &entry, before) < 0) {
 		git__free(tmp_path);
 		return -1;
 	}
@@ -3007,6 +3061,7 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 	unsigned char zero_checksum[GIT_HASH_MAX_SIZE] = { 0 };
 	size_t checksum_size = git_hash_size(git_oid_algorithm(index->oid_type));
 	const char *last = NULL;
+	const char *before = NULL;
 	const char *empty = "";
 
 #define seek_forward(_increase) { \
@@ -3047,7 +3102,7 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 		git_index_entry *entry = NULL;
 		size_t entry_size;
 
-		if ((error = read_entry(&entry, &entry_size, index, checksum_size, buffer, buffer_size, last)) < 0) {
+		if ((error = read_entry(&entry, &entry_size, index, checksum_size, buffer, buffer_size, last, before)) < 0) {
 			error = index_error_invalid("invalid entry");
 			goto done;
 		}
@@ -3065,6 +3120,7 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 
 		if (index->version >= INDEX_VERSION_NUMBER_COMP)
 			last = entry->path;
+		before = entry->path;
 
 		seek_forward(entry_size);
 	}
```

### 81. transports/local.c (a fetch from a folder beside a tag that is on no commit)

A fetch from a folder tells the walk over the other repository which commits the receiver has. A reference that leads to no
commit is to be passed over there, but the check compared the error with `GIT_ERROR_INVALID`, which is a class of errors and not
a code. So when the receiver had a tag on a file or a folder that the other repository has too, each fetch with something new
ended with "object is not a committish". The codes that the walk returns are compared now.

Test: `cargo test -p sgd_core --test native_folder_list a_fetch_from_a_folder_goes_on_beside_a_tag_that_is_on_no_commit`.

```diff
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 432364b8..d12dec70 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -683,7 +683,9 @@ static int foreach_reference_cb(git_reference *reference, void *payload)
 	error = git_revwalk_hide(walk, git_reference_target(reference));
 	/* The reference is in the local repository, so the target may not
 	 * exist on the remote.  It also may not be a commit. */
-	if (error == GIT_ENOTFOUND || error == GIT_ERROR_INVALID) {
+	/* (Simple Git Desktop: README.md, patch 81) */
+	if (error == GIT_ENOTFOUND || error == GIT_EINVALIDSPEC ||
+	    error == GIT_EPEEL) {
 		git_error_clear();
 		error = 0;
 	}
```

### 82. transports/local.c (a symbolic reference of a folder that leads nowhere)

One symbolic branch without its target (`refs/heads/old` that leads to a deleted branch) stopped each fetch, clone and push with a
folder; only for HEAD that was allowed. Git leaves such a reference out of its list. Now the list does the same:

- What leads to no reference, in a circle, to a name that no reference can have, or through more than five names (its own
  included) is left out. What can't be read on the way is still told as such (patch 79).
- The name that a symbolic reference is listed with is the last one, not the first step. So a clone gets the right branch when
  HEAD leads to it over another name.

Test: `cargo test -p sgd_core --test native_folder_list`, compared with `git ls-remote --symref`, and with Git's fetch and clone.

```diff
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index d12dec70..396eeb61 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -100,31 +100,66 @@ static int insert_unreadable(transport_local *t, const char *name)
 /* Simple Git Desktop: README.md, patch 72 */
 static int add_head(transport_local *t, const char *name, const git_oid *id, const char *symref_target);
 
+/* A reference is followed through this many names at most, its own included. */
+#define MAX_NAMES 5
+
+/*
+ * Simple Git Desktop: README.md, patch 82. Where `name` leads: GIT_ENOTFOUND
+ * when that is nowhere (no such reference, a name that can't be one, a circle,
+ * too many names). What can't be read on the way is another error.
+ */
+static int follow(git_reference **out, git_repository *repo, const char *name)
+{
+	git_reference *ref, *next;
+	int error, names;
+
+	if ((error = git_reference_lookup(&ref, repo, name)) < 0)
+		return error;
+
+	for (names = 1; git_reference_type(ref) == GIT_REFERENCE_SYMBOLIC; names++) {
+		if (names == MAX_NAMES) {
+			git_reference_free(ref);
+			return GIT_ENOTFOUND;
+		}
+
+		error = git_reference_lookup(&next, repo, git_reference_symbolic_target(ref));
+		git_reference_free(ref);
+
+		if (error < 0)
+			return error == GIT_EINVALIDSPEC ? GIT_ENOTFOUND : error;
+		ref = next;
+	}
+
+	*out = ref;
+	return 0;
+}
+
 static int add_ref(transport_local *t, const char *name)
 {
-	git_reference *ref, *resolved;
+	git_reference *ref, *end;
+	bool symbolic;
 	int error;
 
 	if ((error = git_reference_lookup(&ref, t->repo, name)) < 0)
 		return error;
 
-	error = git_reference_resolve(&resolved, ref);
-	if (error < 0) {
-		git_reference_free(ref);
-		if (!strcmp(name, GIT_HEAD_REF) && error == GIT_ENOTFOUND) {
-			/* This is actually okay.  Empty repos often have a HEAD that
-			 * points to a nonexistent "refs/heads/master". */
+	symbolic = git_reference_type(ref) == GIT_REFERENCE_SYMBOLIC;
+	git_reference_free(ref);
+
+	if ((error = follow(&end, t->repo, name)) < 0) {
+		/* What leads nowhere is not in the list, HEAD of an empty
+		 * repository for one. */
+		if (symbolic && error == GIT_ENOTFOUND) {
 			git_error_clear();
 			return 0;
 		}
 		return error;
 	}
 
-	error = add_head(t, name, git_reference_target(resolved),
-		git_reference_symbolic_target(ref));
+	error = add_head(t, name, git_reference_target(end),
+		symbolic ? git_reference_name(end) : NULL);
 
-	git_reference_free(resolved);
-	git_reference_free(ref);
+	git_reference_free(end);
 	return error;
 }
 
```

### 84. transports/local.c, pack-objects.c and sys/transport.h (a push into a folder is looked at before it counts)

A push into a folder wrote its pack among the folder's own and moved the references, whether or not the folder had what the new
values lead to. A shallow folder was broken so and the push told as success. Now:

- The pack goes into `objects/tmp_objdir-incoming-XXXXXX/pack` (0700, Git's name for it, so that Git's cleaning knows it).
- `git_folder_push_set_callback` gives the program that uses the library each new value with that place; it says which are whole.
  `crates/sgd_core/src/network_push_check.rs` does it. The others are rejected in Git's words, one by one.
- When one is good, the pack gets its place, then its index, then the folder is flushed as `core.fsync` says, and then the references
  are written. If that fails, the pack is taken away again and no reference changes. A pack of the same name that has other bytes is
  replaced.
- `pack-objects.c`: the indexer of `git_packbuilder_write` sees the pack that lies outside, too.

Test: `cargo test -p sgd_core --test native_push_into_folder`, compared with Git's push.

```diff
diff --git a/libgit2/include/git2/sys/transport.h b/libgit2/include/git2/sys/transport.h
index 1d6e447b..0622c7f4 100644
--- a/libgit2/include/git2/sys/transport.h
+++ b/libgit2/include/git2/sys/transport.h
@@ -509,6 +509,38 @@ GIT_EXTERN(int) git_smart_subtransport_ssh(
 	git_transport *owner,
 	void *param);
 
+/*
+ * Simple Git Desktop: README.md, patch 84. A push into a folder, as it is told
+ * to the application: the new values, before a reference of the folder has
+ * changed. What came is in `incoming` then, not in the folder's own objects.
+ */
+typedef struct {
+	const char *folder;          /* the repository */
+	const char *incoming;        /* like `objects`; NULL: nothing came */
+	git_pack_outside *outside;   /* what the pack names and does not have */
+	size_t count;
+	const char *const *names;    /* the references */
+	const char *const *ids;      /* their new values */
+	int *verdicts;               /* GIT_FOLDER_PUSH_GOOD at first */
+} git_folder_push;
+
+enum {
+	GIT_FOLDER_PUSH_CHECK = 0,   /* fill in `verdicts` */
+	GIT_FOLDER_PUSH_WRITES = 1   /* the references change from now on */
+};
+
+enum {
+	GIT_FOLDER_PUSH_GOOD = 0,
+	GIT_FOLDER_PUSH_MISSING = 1,
+	GIT_FOLDER_PUSH_SHALLOW = 2
+};
+
+/* 0 to go on; all else ends the push. `push` is NULL for WRITES. */
+typedef int (*git_folder_push_cb)(int what, git_folder_push *push);
+
+/* For the whole process, set once before any push. */
+GIT_EXTERN(void) git_folder_push_set_callback(git_folder_push_cb callback);
+
 /** @} */
 GIT_END_DECL
 
diff --git a/libgit2/src/libgit2/pack-objects.c b/libgit2/src/libgit2/pack-objects.c
index 6fd0ac42..12f548d4 100644
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -2480,6 +2480,7 @@ int git_packbuilder_write(
 
 	/* Simple Git Desktop: as for a fetch */
 	git_indexer__use_settings(indexer, pb->odb);
+	git_indexer__set_outside(indexer, pb->odb->outside);
 
 	ctx.indexer = indexer;
 	ctx.stats = &stats;
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 396eeb61..c739372e 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -19,6 +19,7 @@
 #include "hashmap_oid.h"
 #include "oidarray.h"
 #include "pool.h"
+#include "rand.h"
 #include "streams/socket.h"
 
 #include "git2/types.h"
@@ -34,6 +35,7 @@
 #include "git2/revparse.h"
 #include "git2/sys/refdb_backend.h"
 #include "git2/sys/remote.h"
+#include "git2/sys/transport.h"
 
 typedef struct {
 	git_transport parent;
@@ -527,6 +529,264 @@ static int transfer_to_push_transfer(const git_indexer_progress *stats, void *pa
 					   cbs->payload);
 }
 
+/* Simple Git Desktop: README.md, patch 84 */
+static git_folder_push_cb folder_push_callback = NULL;
+
+void git_folder_push_set_callback(git_folder_push_cb callback)
+{
+	folder_push_callback = callback;
+}
+
+static int folder_push_ask(int what, git_folder_push *push)
+{
+	if (!folder_push_callback || folder_push_callback(what, push) == 0)
+		return 0;
+
+	git_error_set(GIT_ERROR_REFERENCE, "what was pushed could not be checked");
+	return GIT_EUSER;
+}
+
+/* What is pushed, while it is not yet the folder's. */
+typedef struct {
+	git_str objects;  /* the folder's own */
+	git_str incoming; /* below it; empty: not made */
+	git_pack_outside *outside;
+	const char *name; /* of the pack */
+	const char **names;
+	const char **ids;
+	char *hex;
+	int *verdicts;
+} incoming_push;
+
+#define INCOMING_PUSH_INIT { GIT_STR_INIT, GIT_STR_INIT }
+
+/* Named as Git's own, so that `git gc` takes away what a killed push leaves. */
+static int make_incoming(incoming_push *in)
+{
+	static const char letters[] =
+		"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
+	git_str path = GIT_STR_INIT;
+	uint64_t random;
+	int tries, i;
+
+	for (tries = 0; tries < 100; tries++) {
+		random = git_rand_next();
+
+		git_str_clear(&path);
+		git_str_joinpath(&path, in->objects.ptr, "tmp_objdir-incoming-");
+		for (i = 0; i < 6; i++, random /= 62)
+			git_str_putc(&path, letters[random % 62]);
+
+		if (git_str_oom(&path))
+			return -1;
+
+		if (p_mkdir(path.ptr, 0700) == 0) {
+			git_str_swap(&in->incoming, &path);
+			git_str_dispose(&path);
+
+			if (git_str_joinpath(&path, in->incoming.ptr, "pack") < 0)
+				return -1;
+			if (p_mkdir(path.ptr, 0777) == 0) {
+				git_str_dispose(&path);
+				return 0;
+			}
+			break;
+		}
+
+		if (errno != EEXIST)
+			break;
+	}
+
+	git_error_set(GIT_ERROR_OS, "failed to make the folder '%s'", path.ptr);
+	git_str_dispose(&path);
+	return -1;
+}
+
+static int store_incoming(incoming_push *in, git_push *push, git_remote_callbacks *cbs)
+{
+	git_odb *odb = push->pb->odb;
+	git_str packs = GIT_STR_INIT;
+	int error;
+
+	if ((error = make_incoming(in)) < 0 ||
+	    (error = git_str_joinpath(&packs, in->incoming.ptr, "pack")) < 0 ||
+	    (error = git_pack_outside_new(&in->outside, odb)) < 0)
+		goto done;
+
+	git_odb_set_pack_outside(odb, in->outside);
+	error = git_packbuilder_write(push->pb, packs.ptr, 0, transfer_to_push_transfer, (void *) cbs);
+	git_odb_set_pack_outside(odb, NULL);
+
+	in->name = push->pb->pack_name;
+
+done:
+	git_str_dispose(&packs);
+	return error;
+}
+
+static bool same_content(const char *one, const char *other)
+{
+	char ours[4096], theirs[4096];
+	git_file a = p_open(one, O_RDONLY), b = p_open(other, O_RDONLY);
+	ssize_t read = -1;
+	bool same = a >= 0 && b >= 0;
+
+	while (same && (read = p_read(a, ours, sizeof(ours))) > 0) {
+		ssize_t got = 0, more = 0;
+
+		while (got < read && (more = p_read(b, theirs + got, read - got)) > 0)
+			got += more;
+		same = got == read && memcmp(ours, theirs, read) == 0;
+	}
+
+	same = same && read == 0 && p_read(b, theirs, 1) == 0;
+
+	if (a >= 0)
+		p_close(a);
+	if (b >= 0)
+		p_close(b);
+	return same;
+}
+
+/* The pack before its index: others see it with the index. */
+static int put_in_place(incoming_push *in, git_repository *repo)
+{
+	static const char *const ends[] = { "pack", "idx" };
+	git_str from = GIT_STR_INIT, to = GIT_STR_INIT, pack = GIT_STR_INIT;
+	int error = 0, how, setting = 0;
+	size_t i;
+
+	for (i = 0; i < ARRAY_SIZE(ends); i++) {
+		bool there;
+
+		git_str_clear(&from);
+		git_str_clear(&to);
+
+		if ((error = git_str_printf(&from, "%s/pack/pack-%s.%s", in->incoming.ptr, in->name, ends[i])) < 0 ||
+		    (error = git_str_printf(&to, "%s/pack/pack-%s.%s", in->objects.ptr, in->name, ends[i])) < 0)
+			goto done;
+
+		/* (the name is made of the content) */
+		there = git_fs_path_exists(to.ptr);
+		if (there && same_content(from.ptr, to.ptr))
+			continue;
+
+		if (p_rename(from.ptr, to.ptr) < 0) {
+			git_error_set(GIT_ERROR_OS, "failed to rename the pack to '%s'", to.ptr);
+			error = -1;
+			goto done;
+		}
+
+		if (i == 0 && !there && (error = git_str_puts(&pack, to.ptr)) < 0)
+			goto done;
+	}
+
+	if (git_repository__configmap_lookup(&setting, repo, GIT_CONFIGMAP_FSYNCOBJECTFILES) < 0) {
+		git_error_clear();
+		setting = 0;
+	}
+
+	how = p_fsync_wanted(P_FSYNC_PACK, setting ? P_FSYNC_HOW_LIBGIT2 : 0);
+	if (how & P_FSYNC_HOW_FOLDER)
+		error = git_futils_fsync_parent(to.ptr);
+
+	git_str_clear(&pack);
+
+done:
+	/* a pack without its index */
+	if (error < 0 && pack.size)
+		p_unlink(pack.ptr);
+
+	git_str_dispose(&from);
+	git_str_dispose(&to);
+	git_str_dispose(&pack);
+	return error;
+}
+
+/* Which new values can be given: all has to be there that they lead to. */
+static int check_incoming(incoming_push *in, git_push *push, git_repository *repo)
+{
+	git_folder_push told = { 0 };
+	size_t i, *places, hexsize = git_oid_hexsize(repo->oid_type) + 1;
+	size_t count = push->specs.length;
+	bool good = false, deletes = false;
+	push_spec *spec;
+	int error = 0, *verdicts;
+
+	in->verdicts = git__calloc(count + 1, sizeof(int));
+	in->names = git__calloc(count + 1, sizeof(char *));
+	in->ids = git__calloc(count + 1, sizeof(char *));
+	in->hex = git__calloc(count + 1, hexsize);
+	places = git__calloc(count + 1, sizeof(size_t));
+	verdicts = git__calloc(count + 1, sizeof(int));
+
+	if (!in->verdicts || !in->names || !in->ids || !in->hex || !places || !verdicts) {
+		error = -1;
+		goto done;
+	}
+
+	git_vector_foreach(&push->specs, i, spec) {
+		char *hex = in->hex + told.count * hexsize;
+
+		if (spec->refspec.src[0] == '\0') {
+			deletes = true;
+			continue;
+		}
+
+		git_oid_tostr(hex, hexsize, &spec->loid);
+		in->names[told.count] = spec->refspec.dst;
+		in->ids[told.count] = hex;
+		places[told.count++] = i;
+	}
+
+	if (told.count) {
+		told.folder = git_repository_commondir(repo);
+		told.incoming = in->incoming.size ? in->incoming.ptr : NULL;
+		told.outside = in->outside;
+		told.names = in->names;
+		told.ids = in->ids;
+		told.verdicts = verdicts;
+
+		if ((error = folder_push_ask(GIT_FOLDER_PUSH_CHECK, &told)) < 0)
+			goto done;
+	}
+
+	for (i = 0; i < told.count; i++) {
+		in->verdicts[places[i]] = verdicts[i];
+		good = good || verdicts[i] == GIT_FOLDER_PUSH_GOOD;
+	}
+
+	if (good && in->incoming.size && (error = put_in_place(in, repo)) < 0)
+		goto done;
+
+	if (good || deletes)
+		error = folder_push_ask(GIT_FOLDER_PUSH_WRITES, NULL);
+
+done:
+	git__free(places);
+	git__free(verdicts);
+	return error;
+}
+
+static void free_incoming(incoming_push *in)
+{
+	git_error *last;
+
+	if (in->incoming.size) {
+		git_error_save(&last);
+		git_futils_rmdir_r(in->incoming.ptr, NULL, GIT_RMDIR_REMOVE_FILES);
+		git_error_restore(last);
+	}
+
+	git_pack_outside_free(in->outside);
+	git__free(in->names);
+	git__free(in->ids);
+	git__free(in->hex);
+	git__free(in->verdicts);
+	git_str_dispose(&in->incoming);
+	git_str_dispose(&in->objects);
+}
+
 static int local_push(
 	git_transport *transport,
 	git_push *push)
@@ -537,7 +797,8 @@ static int local_push(
 	push_spec *spec;
 	char *url = NULL;
 	const char *path;
-	git_str buf = GIT_STR_INIT, odb_path = GIT_STR_INIT;
+	git_str buf = GIT_STR_INIT;
+	incoming_push in = INCOMING_PUSH_INIT;
 	int error;
 	size_t j;
 
@@ -567,14 +828,12 @@ static int local_push(
 		goto on_error;
 	}
 
-	if ((error = git_repository__item_path(&odb_path, remote_repo, GIT_REPOSITORY_ITEM_OBJECTS)) < 0
-		|| (error = git_str_joinpath(&odb_path, odb_path.ptr, "pack")) < 0)
-		goto on_error;
-
-	error = git_packbuilder_write(push->pb, odb_path.ptr, 0, transfer_to_push_transfer, (void *) cbs);
-	git_str_dispose(&odb_path);
-
-	if (error < 0)
+	/* Simple Git Desktop: README.md, patch 84. The pack becomes the folder's
+	 * when a new value was found good; before that no reference changes. */
+	if ((error = git_repository__item_path(&in.objects, remote_repo, GIT_REPOSITORY_ITEM_OBJECTS)) < 0 ||
+	    (git_packbuilder_object_count(push->pb) > 0 &&
+	     (error = store_incoming(&in, push, cbs)) < 0) ||
+	    (error = check_incoming(&in, push, remote_repo)) < 0)
 		goto on_error;
 
 	push->unpack_ok = 1;
@@ -594,8 +853,14 @@ static int local_push(
 			goto on_error;
 		}
 
-		error = local_push_update_remote_ref(remote_repo, spec->refspec.src, spec->refspec.dst,
-			&spec->loid, &spec->roid);
+		/* Simple Git Desktop: README.md, patch 84. In Git's words. */
+		if (in.verdicts[j] != GIT_FOLDER_PUSH_GOOD) {
+			status->msg = git__strdup(in.verdicts[j] == GIT_FOLDER_PUSH_SHALLOW ?
+				"shallow update not allowed" : "missing necessary objects");
+			error = status->msg ? 0 : -1;
+		} else
+			error = local_push_update_remote_ref(remote_repo, spec->refspec.src, spec->refspec.dst,
+				&spec->loid, &spec->roid);
 
 		switch (error) {
 			case GIT_OK:
@@ -641,6 +906,7 @@ static int local_push(
 	error = 0;
 
 on_error:
+	free_incoming(&in);
 	git_repository_free(remote_repo);
 	git__free(url);
 
```

### 86. transports/smart_pkt.c and transports/smart_protocol.c (a server repository that is shallow)

`receive-pack` names the places where its history ends in its list of references, each line with a newline at its end. libgit2 took that
line for a fault, so each push to a shallow repository over HTTP or SSH failed with "invalid packet line". Now a push passes over it.
It is not kept in the list: what reads the list takes each entry for a reference. A fetch is refused as before, but by name.

Test: `cargo test -p sgd_core --test native_transport a_push_into_a_shallow` (with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`).

```diff
diff --git a/libgit2/src/libgit2/transports/smart_pkt.c b/libgit2/src/libgit2/transports/smart_pkt.c
index eb524e0b..1c040142 100644
--- a/libgit2/src/libgit2/transports/smart_pkt.c
+++ b/libgit2/src/libgit2/transports/smart_pkt.c
@@ -467,6 +467,10 @@ static int shallow_pkt(
 	line += 8;
 	len -= 8;
 
+	/* Simple Git Desktop: README.md, patch 86. receive-pack ends it so. */
+	if (len == oid_hexsize + 1 && line[oid_hexsize] == '\n')
+		len--;
+
 	if (len != oid_hexsize)
 		goto out_err;
 
diff --git a/libgit2/src/libgit2/transports/smart_protocol.c b/libgit2/src/libgit2/transports/smart_protocol.c
index a026ebee..8875a43a 100644
--- a/libgit2/src/libgit2/transports/smart_protocol.c
+++ b/libgit2/src/libgit2/transports/smart_protocol.c
@@ -102,6 +102,23 @@ int git_smart__store_refs(transport_smart *t, int flushes)
 			return -1;
 		}
 
+		/*
+		 * Simple Git Desktop: README.md, patch 86. Where the history of
+		 * the other side ends. A push needs nothing of it: receive-pack
+		 * looks whether it has all. What reads the list takes every
+		 * entry for a reference, so this one doesn't go into it.
+		 */
+		if (pkt->type == GIT_PKT_SHALLOW) {
+			git_pkt_free(pkt);
+
+			if (t->direction == GIT_DIRECTION_PUSH)
+				continue;
+
+			git_error_set(GIT_ERROR_NET, "the remote repository is shallow (it has only a part of the history), and fetching from it is not supported; "
+				"use another remote, or run 'git fetch --unshallow' in that repository");
+			return -1;
+		}
+
 		if (pkt->type != GIT_PKT_FLUSH && git_vector_insert(refs, pkt) < 0)
 			return -1;
 
```

### 87. transports/local.c and refdb_fs.c (a push into a folder writes only over what it listed)

A push into a folder wrote each reference with force and didn't look whether it still had the value of the list. What another program
pushed there in between was gone from the branch without a word. Now:

- The value of the list goes along to the reference store, which compares it under the lock (files and reftable). A new reference
  must still be missing, and a deletion is one of the listed value. With force too, as Git.
- The words are Git's: "incorrect old value provided", "reference already exists", "reference does not exist".
- A symbolic branch is written through to the one it leads to, and stays symbolic.
- `refdb_fs.c`: a deletion compares before it takes the log away. The log of a branch that wasn't deleted was gone.

Test: `cargo test -p sgd_core --test native_push_moved`, compared with Git's push.

```diff
diff --git a/libgit2/src/libgit2/refdb_fs.c b/libgit2/src/libgit2/refdb_fs.c
index 6995deed..2355dc6b 100644
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -1929,7 +1929,7 @@ static int refdb_fs_backend__delete(
 {
 	refdb_fs_backend *backend = GIT_CONTAINER_OF(_backend, refdb_fs_backend, parent);
 	git_filebuf file = GIT_FILEBUF_INIT;
-	int error = 0;
+	int error = 0, cmp = 0;
 
 	GIT_ASSERT_ARG(backend);
 	GIT_ASSERT_ARG(ref_name);
@@ -1937,6 +1937,17 @@ static int refdb_fs_backend__delete(
 	if ((error = loose_lock(&file, backend, ref_name)) < 0)
 		return error;
 
+	/* Simple Git Desktop: README.md, patch 87. Compared before the log goes:
+	 * the log of a reference that stays was gone. */
+	if ((error = cmp_old_ref(&cmp, _backend, ref_name, old_id, old_target, NULL, NULL)) < 0 || cmp) {
+		git_filebuf_cleanup(&file);
+		if (!error) {
+			git_error_set(GIT_ERROR_REFERENCE, "old reference value does not match");
+			error = GIT_EMODIFIED;
+		}
+		return error;
+	}
+
 	if ((error = refdb_reflog_fs__delete(_backend, ref_name)) < 0) {
 		git_filebuf_cleanup(&file);
 		return error;
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index c739372e..ce0174f9 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -9,6 +9,7 @@
 
 #include "pack-objects.h"
 #include "refs.h"
+#include "refdb.h"
 #include "posix.h"
 #include "fs_path.h"
 #include "repository.h"
@@ -486,33 +487,50 @@ static int local_shallow_roots(
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 87. The reference gets its value, or goes,
+ * only when it still is what the push was told of (`roid`, zeros: there was none).
+ * That is compared under the reference's lock: GIT_EMODIFIED, or GIT_ENOTFOUND
+ * when it is gone.
+ */
 static int local_push_update_remote_ref(
 	git_repository *remote_repo,
 	const char *lref,
 	const char *rref,
-	git_oid *loid,
-	git_oid *roid)
+	const git_oid *loid,
+	const git_oid *roid)
 {
+	git_reference *ref = NULL, *end = NULL;
+	git_refdb *refdb;
 	int error;
-	git_reference *remote_ref = NULL;
 
-	/* check for lhs, if it's empty it means to delete */
+	/* Create or update: a symbolic reference stays, and the one that it
+	 * leads to is written. */
 	if (lref[0] != '\0') {
-		/* Create or update a ref */
-		error = git_reference_create(NULL, remote_repo, rref, loid,
-					     !git_oid_is_zero(roid), NULL);
-	} else {
-		/* Delete a ref */
-		if ((error = git_reference_lookup(&remote_ref, remote_repo, rref)) < 0) {
-			if (error == GIT_ENOTFOUND)
-				error = 0;
-			return error;
-		}
+		error = follow(&end, remote_repo, rref);
 
-		error = git_reference_delete(remote_ref);
-		git_reference_free(remote_ref);
+		if (!error || error == GIT_ENOTFOUND || error == GIT_EINVALIDSPEC)
+			error = git_reference_create_matching(NULL, remote_repo,
+				end ? git_reference_name(end) : rref, loid, true, roid, NULL);
+
+		git_reference_free(end);
+		return error;
 	}
 
+	/* Delete */
+	if ((error = git_reference_lookup(&ref, remote_repo, rref)) < 0)
+		return error == GIT_ENOTFOUND && git_oid_is_zero(roid) ? 0 : error;
+
+	if (git_reference_type(ref) != GIT_REFERENCE_SYMBOLIC) {
+		if (!(error = git_repository_refdb__weakptr(&refdb, remote_repo)))
+			error = git_refdb_delete(refdb, rref, roid, NULL);
+	} else if (!(error = follow(&end, remote_repo, rref))) {
+		error = git_oid_equal(git_reference_target(end), roid) ?
+			git_reference_delete(ref) : GIT_EMODIFIED;
+	}
+
+	git_reference_free(end);
+	git_reference_free(ref);
 	return error;
 }
 
@@ -869,7 +887,11 @@ static int local_push(
 				status->msg = git__strdup("funny refname");
 				break;
 			case GIT_ENOTFOUND:
-				status->msg = git__strdup("Remote branch not found to delete");
+				status->msg = git__strdup("reference does not exist");
+				break;
+			case GIT_EMODIFIED:
+				status->msg = git__strdup(git_oid_is_zero(&spec->roid) ?
+					"reference already exists" : "incorrect old value provided");
 				break;
 			default:
 				last = git_error_last();
```

### 88. transports/local.c, remote.c, remote.h and git2/remote.h (only a clone begins where a shallow remote does)

A fetch from a shallow folder whose history begins after what is here is refused. "What is here" was read from the references, so a
repository with a detached HEAD and no reference took the cut over and became shallow without being asked. Git takes it over for a clone only, and
so does this now: `git_remote_set_take_cuts` says that the download is one; without it the fetch is refused.
The application asks only for references that do not need such a cut (`network_cuts.rs` in `sgd_core`), so the refusal is for a source that
changes meanwhile.

Test: `cargo test -p sgd_core --test native_push_into_folder a_fetch_from`, compared with Git's fetch and clone.

```diff
diff --git a/libgit2/include/git2/remote.h b/libgit2/include/git2/remote.h
index 3b98ec7c..eac5134c 100644
--- a/libgit2/include/git2/remote.h
+++ b/libgit2/include/git2/remote.h
@@ -1054,6 +1054,15 @@ GIT_EXTERN(int) git_remote_connect_ext(
  */
 GIT_EXTERN(void) git_remote_set_ask_for_all(git_remote *remote, int ask_for_all);
 
+/**
+ * Take over where the history of a shallow remote begins, as a clone does. It
+ * is off at first: a fetch that would cut the history here is refused.
+ *
+ * @param remote the remote
+ * @param take_cuts non-zero to take them over
+ */
+GIT_EXTERN(void) git_remote_set_take_cuts(git_remote *remote, int take_cuts);
+
 /**
  * Download and index the packfile.
  *
diff --git a/libgit2/src/libgit2/remote.c b/libgit2/src/libgit2/remote.c
index 42223dc6..9272623a 100644
--- a/libgit2/src/libgit2/remote.c
+++ b/libgit2/src/libgit2/remote.c
@@ -2194,6 +2194,11 @@ void git_remote_set_ask_for_all(git_remote *remote, int ask_for_all)
 	remote->ask_for_all = ask_for_all;
 }
 
+void git_remote_set_take_cuts(git_remote *remote, int take_cuts)
+{
+	remote->take_cuts = take_cuts;
+}
+
 int git_remote_connected(const git_remote *remote)
 {
 	GIT_ASSERT_ARG(remote);
diff --git a/libgit2/src/libgit2/remote.h b/libgit2/src/libgit2/remote.h
index 4bb0a260..ea5763f7 100644
--- a/libgit2/src/libgit2/remote.h
+++ b/libgit2/src/libgit2/remote.h
@@ -39,6 +39,7 @@ struct git_remote {
 	int prune_refs;
 	int passed_refspecs;
 	int ask_for_all; /* Simple Git Desktop: README.md, patch 60 */
+	int take_cuts; /* Simple Git Desktop: README.md, patch 88 */
 	git_fetch_negotiation nego;
 };
 
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index ce0174f9..688312b6 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -1244,7 +1244,9 @@ static int shallow_insert(
 		if (!oidset_contains(&f.sent, &from_roots[i]))
 			continue;
 
-		if (oidset_size(&f.has) > 0) {
+		/* Simple Git Desktop: README.md, patch 88. Also when no reference
+		 * is here: HEAD can be detached. */
+		if (!t->owner->take_cuts) {
 			git_error_set(GIT_ERROR_NET,
 				"the remote is a shallow repository, and its history "
 				"begins after what is here: shallow update not allowed");
```

### 90. transports/httpclient.c ("not yet" is not the answer, and the status counts after a push in chunks)

A server or a proxy may say "not yet" (100, 103) before its answer, unasked, at any time and more than once. That was passed over
only while a push was being sent. Read afterwards, or for any other request, it was taken for the answer: a fetch, a clone, a small
push and a tunnel failed with "unexpected http status code: 100". A push in chunks was worse off: `git_http_client_read_response`
returned the number of bytes read, and `push_end` looks at the answer only when it returns 0, so neither the status nor the type
was checked; the body of "not yet" is empty, and a push that had arrived ended with "could not read report from remote
repository". A 403, 413 or 502 after a push in chunks was hidden behind the same words.

Now each 1xx but 101 is forgotten with everything it said, up to 100 for one request, wherever an answer is read: the server's,
the proxy's, and the proxy's to CONNECT. A head that was read gives 0. 101 stays an answer, and is refused with its number.

WinHTTP passes over 1xx by itself and `winhttp.c` checks the status of every answer, so by reading neither fault is there.

Test: `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test -p sgd_core --test native_push_connection` (`answers`, and
`an_answer_that_begins_early_does_not_stop_the_push`).

```diff
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -142,6 +142,9 @@ struct git_http_client {
 	         request_ended : 1;
 	http_client_state kept_state;
 
+	/* Simple Git Desktop: "not yet", so often for this request (patch 90) */
+	size_t interim_answers;
+
 	/* Simple Git Desktop: when the last byte came (git_time_monotonic) */
 	uint64_t last_read;
 
@@ -1083,6 +1086,36 @@ GIT_INLINE(int) server_create_stream(git_http_server *server)
 	return -1;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 90. A server or a proxy may say "not
+ * yet" (100, 103) before its answer, unasked, whenever it likes and more than
+ * once. After 101 nothing follows that is HTTP, so that one is an answer.
+ */
+#define GIT_HTTP_INTERIM_MAX 100
+
+GIT_INLINE(bool) is_interim(const git_http_response *response)
+{
+	return response->status >= 100 && response->status < 200 &&
+	       response->status != 101;
+}
+
+/* Nothing it said stays: not a length, not a type, not a question. */
+static int forget_interim(git_http_client *client, git_http_response *response)
+{
+	git_http_response_dispose(response);
+	reset_parser(client);
+	client->state = SENT_REQUEST;
+
+	if (++client->interim_answers > GIT_HTTP_INTERIM_MAX) {
+		git_error_set(GIT_ERROR_HTTP, "too many interim answers");
+		return -1;
+	}
+
+	return 0;
+}
+
+static int read_head(git_http_response *response, git_http_client *client);
+
 GIT_INLINE(void) save_early_response(
 	git_http_client *client,
 	git_http_response *response)
@@ -1508,6 +1541,7 @@ int git_http_client_send_request(
 	client->was_closed = 0;
 	client->is_push = request->is_push;
 	client->request_ended = 0;
+	client->interim_answers = 0;
 
 	/* If we're waiting for proxy auth, don't sending more requests. */
 	if (client->state == HAS_EARLY_RESPONSE)
@@ -1536,7 +1570,7 @@ int git_http_client_send_request(
 	client->state = SENT_REQUEST;
 
 	if (request->expect_continue) {
-		if ((error = git_http_client_read_response(&response, client)) < 0 ||
+		if ((error = read_head(&response, client)) < 0 ||
 		    (error = git_http_client_skip_body(client)) < 0)
 			goto done;
 
@@ -1619,8 +1653,18 @@ bool git_http_client_was_answered(git_http_client *client, bool failed)
 		int error;
 
 		client->state = SENT_REQUEST;
-		error = git_http_client_read_response(&response, client);
+		error = read_head(&response, client);
 		client->kept_state = client->state;
+
+		if (!error && is_interim(&response)) {
+			/* (after too many, reading the answer says so) */
+			error = forget_interim(client, &response);
+			client->state = SENDING_BODY;
+
+			if (!error)
+				continue;
+		}
+
 		client->state = SENDING_BODY;
 
 		if (error < 0) {
@@ -1630,13 +1674,6 @@ bool git_http_client_was_answered(git_http_client *client, bool failed)
 			break;
 		}
 
-		if (response.status < GIT_HTTP_STATUS_OK) {
-			/* "go on", which nobody asked for */
-			git_http_response_dispose(&response);
-			reset_parser(client);
-			continue;
-		}
-
 		git_http_response_dispose(&client->early_response);
 		memcpy(&client->early_response, &response, sizeof(git_http_response));
 		client->has_kept = 1;
@@ -1646,7 +1683,8 @@ bool git_http_client_was_answered(git_http_client *client, bool failed)
 		git_error_restore(failure);
 
 	client->request_ended = client->has_kept &&
-		(failed || client->early_response.status >= 300);
+		(failed || client->early_response.status >= 300 ||
+		 client->early_response.status < GIT_HTTP_STATUS_OK);
 
 	return client->request_ended;
 }
@@ -1727,7 +1765,6 @@ int git_http_client_read_response(
 	git_http_response *response,
 	git_http_client *client)
 {
-	http_parser_context parser_context = {0};
 	int error;
 
 	GIT_ASSERT_ARG(response);
@@ -1739,7 +1776,7 @@ int git_http_client_read_response(
 
 			if (!client->is_push ||
 			    !git_http_client_was_answered(client, true))
-				goto done;
+				return error;
 
 			git_error_clear();
 		} else if (client->is_push) {
@@ -1765,6 +1802,21 @@ int git_http_client_read_response(
 		return 0;
 	}
 
+	/* Simple Git Desktop: 0, as the callers look at the answer then */
+	while ((error = read_head(response, client)) == 0 && is_interim(response)) {
+		if ((error = forget_interim(client, response)) < 0)
+			break;
+	}
+
+	return error;
+}
+
+/* Reads the next head there is, whatever its status. */
+static int read_head(git_http_response *response, git_http_client *client)
+{
+	http_parser_context parser_context = {0};
+	int error;
+
 	if (client->state != SENT_REQUEST) {
 		git_error_set(GIT_ERROR_HTTP, "client is in invalid state");
 		error = -1;
@@ -1796,6 +1848,7 @@ int git_http_client_read_response(
 	}
 
 	GIT_ASSERT(client->state == READING_BODY || client->state == DONE);
+	error = 0;
 
 done:
 	git_str_dispose(&parser_context.parse_header_name);
```

### 91. transports/httpclient.c, transports/httpparser.h and streams/openssl.c (an answer that ends with its connection)

An answer without a length that is not in chunks goes on until the connection ends, as HTTP/1.0 servers and some proxies send it.
Its body was taken for empty, so a fetch, a clone and a push failed ("could not read refs from remote repository") where Git reads
it. Now it is read to the end, when the status is 200 and it is not a proxy's answer to CONNECT. Over TLS the end counts only when
the other side said so; a connection that was cut is an error, as with Git. Whether anything is missing in it is seen by the lengths
and the checksum inside, as before.

Test: as for patch 90 (`a_fetch_and_a_clone_read_the_whole_answer`, `a_report_that_is_cut_short_leaves_the_push_open`).

```diff
--- a/libgit2/src/libgit2/transports/httpclient.c
+++ b/libgit2/src/libgit2/transports/httpclient.c
@@ -446,6 +446,15 @@ static int on_headers_complete(git_http_parser *parser)
 
 	if (ctx->response->content_length || ctx->response->chunked)
 		ctx->client->state = READING_BODY;
+	/*
+	 * Simple Git Desktop: README.md, patch 91. The body goes on until the
+	 * connection ends. (Of a refusal nothing more is wanted, and what a
+	 * proxy says to CONNECT has no body.)
+	 */
+	else if (ctx->response->status == GIT_HTTP_STATUS_OK &&
+	         ctx->client->current_server == SERVER &&
+	         git_http_parser_needs_eof(parser))
+		ctx->client->state = READING_BODY;
 	else
 		ctx->client->state = DONE;
 
@@ -1474,6 +1483,11 @@ GIT_INLINE(int) client_read_and_parse(git_http_client *client)
 		return -1;
 	}
 
+	/* Simple Git Desktop: that was the end of the body (patch 91) */
+	else if (!parsed_len && client->state == DONE) {
+		return 0;
+	}
+
 	/* recv returned 0, the server hung up on us */
 	else if (!parsed_len) {
 		git_error_set(GIT_ERROR_HTTP, "unexpected EOF");
--- a/libgit2/src/libgit2/transports/httpparser.h
+++ b/libgit2/src/libgit2/transports/httpparser.h
@@ -58,6 +58,7 @@ size_t git_http_parser_execute(
 # define git_http_parser_pause(parser) (http_parser_pause(&parser->parser, 1), 0)
 # define git_http_parser_resume(parser) http_parser_pause(&parser->parser, 0)
 # define git_http_parser_remain_after_pause(parser) 1
+# define git_http_parser_needs_eof(parser) 0
 # define git_http_parser_errno(parser) parser->parser.http_errno
 # define git_http_parser_errmsg(parser, errno) http_errno_description(errno)
 
@@ -91,6 +92,7 @@ size_t git_http_parser_execute(
 # define git_http_parser_pause(parser) (llhttp_pause(parser), GIT_HTTP_PARSER_PAUSED)
 # define git_http_parser_resume(parser) llhttp_resume(parser)
 # define git_http_parser_remain_after_pause(parser) 0
+# define git_http_parser_needs_eof(parser) llhttp_message_needs_eof(parser)
 # define git_http_parser_errno(parser) parser->error
 # define git_http_parser_errmsg(parser, errno) llhttp_get_error_reason(parser)
 
--- a/libgit2/src/libgit2/streams/openssl.c
+++ b/libgit2/src/libgit2/streams/openssl.c
@@ -761,8 +761,16 @@ static ssize_t openssl_read(git_stream *stream, void *data, size_t len)
 
 	st->io_error = 0;
 
-	if ((ret = SSL_read(st->ssl, data, len)) <= 0)
+	if ((ret = SSL_read(st->ssl, data, len)) <= 0) {
+		/*
+		 * Simple Git Desktop: README.md, patch 91. The other side said
+		 * that this is the end, which a cut connection does not say.
+		 */
+		if (!st->io_error && SSL_get_error(st->ssl, ret) == SSL_ERROR_ZERO_RETURN)
+			return 0;
+
 		return openssl_failed(st, ret);
+	}
 
 	return ret;
 }
```

### 93. index.c (the checksum of a large index is made by a thread of its own)

Reading an index made the checksum of the whole file first and read the entries after that. The two need nothing from each
other, so a thread makes the checksum while the calling thread reads the entries. The comparison stands where it stood, after
the last entry, and waits for the thread. So the answers are the same: when the entries are wrong, that is what is said, whether
or not the checksum fits too, and an index counts as read only after its checksum was compared.

- `parse_index` waits for the thread on every way out, also when the entries are refused: the thread reads the caller's bytes.
- The thread writes nothing but the checksum. It does not ask whether the work is to stop (patch 89 stops only the thread that
  began the work, and only around objects); at the end of a refusal the caller waits for the rest of one pass over the file.
- Where no thread can be started, and in a build without threads, the calling thread makes the checksum first, as before.
- Files under 256 KiB (about 2,700 entries) have no thread. A test sets that size (`git_index__checksum_thread_from`)
  and how many threads there are to be had (`git_index__checksum_threads_to_be_had`).

Reading by itself, median of 61, with the thread it gets faster from about 30 KiB on (Linux; a thread costs more on Windows):

| entries | SHA-1 before | after | SHA-256 before | after |
|---|---|---|---|---|
| 3,000 | 0.93 ms | 0.64 ms | 1.42 ms | 0.86 ms |
| 20,000 | 6.8 ms | 4.5 ms | 10.3 ms | 5.7 ms |
| 100,000 | 46.6 ms | 34.9 ms | 62.5 ms | 35.0 ms |

Tests: `cargo test -p sgd_core --test native_index_checksum_thread`: a wrong checksum is refused in the same words on both
sides of 256 KiB and where no thread can be started; 2,000 damaged indexes of both formats get the same answer, word for word,
with the thread and without; no thread is left behind. ThreadSanitizer and AddressSanitizer report nothing
for 1,600 readings from four threads, half of them damaged; they do report it when the wait after a refusal is taken out.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 1d70e185..6e2f3ac5 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -34,6 +34,9 @@ static int index_apply_to_wd_diff(git_index *index, int action, const git_strarr
 				  unsigned int flags,
 				  git_index_matched_path_cb cb, void *payload);
 
+/* An index file of this size is read faster with a thread for its checksum. */
+#define CHECKSUM_THREAD_FROM (256 * 1024)
+
 static const size_t INDEX_HEADER_SIZE = 12;
 
 static const unsigned int INDEX_VERSION_NUMBER_DEFAULT = 2;
@@ -3052,12 +3055,89 @@ static git_hash_algorithm_t checksum_algorithm(const git_index *index)
 		git_oid_algorithm(index->oid_type);
 }
 
-static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
+/*
+ * Simple Git Desktop: the checksum of an index file is made by a thread of its
+ * own while this one reads the entries, see third_party/libgit2-sys/README.md,
+ * patch 93. The thread only reads the bytes of the file and writes into this.
+ */
+struct index_checksum {
+	const char *buffer;
+	size_t size;
+	git_hash_algorithm_t algorithm;
+	unsigned char value[GIT_HASH_MAX_SIZE];
+	int error;
+#ifdef GIT_THREADS
+	git_thread thread;
+#endif
+	bool in_thread;
+};
+
+/* From this size of the file on; a test sets it. */
+size_t git_index__checksum_thread_from = CHECKSUM_THREAD_FROM;
+/* How many threads can be started from now on: a test counts them, and lets none start. */
+int git_index__checksum_threads_to_be_had = INT_MAX;
+
+#ifdef GIT_THREADS
+static void *checksum_work(void *payload)
+{
+	struct index_checksum *sum = payload;
+
+	sum->error = git_hash_buf(sum->value, sum->buffer, sum->size, sum->algorithm);
+	return NULL;
+}
+
+static bool checksum_thread(struct index_checksum *sum)
+{
+	if (git_index__checksum_threads_to_be_had <= 0)
+		return false;
+
+	if (git_index__checksum_threads_to_be_had != INT_MAX)
+		git_index__checksum_threads_to_be_had--;
+
+	return git_thread_create(&sum->thread, checksum_work, sum) == 0;
+}
+#endif
+
+static void checksum_begin(struct index_checksum *sum)
+{
+	sum->in_thread = false;
+
+#ifdef GIT_THREADS
+	if (sum->size >= git_index__checksum_thread_from &&
+	    checksum_thread(sum)) {
+		sum->in_thread = true;
+		return;
+	}
+#endif
+
+	git_hash_buf(sum->value, sum->buffer, sum->size, sum->algorithm);
+}
+
+/* Waits for the thread, if there is one. The value counts only after this. */
+static void checksum_end(struct index_checksum *sum)
+{
+	if (!sum->in_thread)
+		return;
+
+	sum->in_thread = false;
+#ifdef GIT_THREADS
+	git_thread_join(&sum->thread, NULL);
+#endif
+
+	/* (what went wrong is told in the thread it went wrong in) */
+	if (sum->error < 0)
+		git_hash_buf(sum->value, sum->buffer, sum->size, sum->algorithm);
+}
+
+static int parse_index_with(
+	git_index *index,
+	const char *buffer,
+	size_t buffer_size,
+	struct index_checksum *sum)
 {
 	int error = 0;
 	unsigned int i;
 	struct index_header header = { 0 };
-	unsigned char checksum[GIT_HASH_MAX_SIZE];
 	unsigned char zero_checksum[GIT_HASH_MAX_SIZE] = { 0 };
 	size_t checksum_size = git_hash_size(git_oid_algorithm(index->oid_type));
 	const char *last = NULL;
@@ -3072,16 +3152,6 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 	buffer_size -= _increase;\
 }
 
-	if (buffer_size < INDEX_HEADER_SIZE + checksum_size)
-		return index_error_invalid("insufficient buffer space");
-
-	/*
-	 * Precalculate the hash of the files's contents -- we'll match
-	 * it to the provided checksum in the footer.
-	 */
-	git_hash_buf(checksum, buffer, buffer_size - checksum_size,
-		checksum_algorithm(index));
-
 	/* Parse header */
 	if ((error = read_header(&header, buffer)) < 0)
 		return error;
@@ -3153,14 +3223,16 @@ static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
 	 * Note: checksum may be 0 if the index was written by a client
 	 * where index.skipHash was set to true.
 	 */
+	checksum_end(sum);
+
 	if (memcmp(zero_checksum, buffer, checksum_size) != 0 &&
-	    memcmp(checksum, buffer, checksum_size) != 0) {
+	    memcmp(sum->value, buffer, checksum_size) != 0) {
 		error = index_error_invalid(
 			"calculated checksum does not match expected");
 		goto done;
 	}
 
-	memcpy(index->checksum, checksum, checksum_size);
+	memcpy(index->checksum, sum->value, checksum_size);
 
 #undef seek_forward
 
@@ -3175,6 +3247,31 @@ done:
 	return error;
 }
 
+static int parse_index(git_index *index, const char *buffer, size_t buffer_size)
+{
+	struct index_checksum sum = { 0 };
+	size_t checksum_size = git_hash_size(git_oid_algorithm(index->oid_type));
+	int error;
+
+	if (buffer_size < INDEX_HEADER_SIZE + checksum_size)
+		return index_error_invalid("insufficient buffer space");
+
+	/*
+	 * Precalculate the hash of the files's contents -- we'll match
+	 * it to the provided checksum in the footer.
+	 */
+	sum.buffer = buffer;
+	sum.size = buffer_size - checksum_size;
+	sum.algorithm = checksum_algorithm(index);
+	checksum_begin(&sum);
+
+	error = parse_index_with(index, buffer, buffer_size, &sum);
+
+	/* (also when the entries were refused: the thread reads `buffer`) */
+	checksum_end(&sum);
+	return error;
+}
+
 static bool is_index_extended(git_index *index)
 {
 	size_t i, extended;
```

### 94. refs.c (the name of a reference keeps its spelling)

With `core.precomposeunicode` on, which only macOS has a use for, every name of a reference that libgit2 was given had its accents
put into one piece: when it was looked up, made, renamed or the target of a symbolic one. So a branch in `packed-refs` with its accents in
pieces could not be found, and a push into a folder with the setting on made the branch there under another name than it was sent. Now
the name is taken as it is given. What a person types is put into one piece by the app where the setting says so
(`same_names::typed`). The list of the loose references still puts the names together, as Git's list does.

Test: `cargo test -p sgd_core --test native_typed_names`, compared with Git. Only macOS compiles the part that made the difference; elsewhere
the test shows that nothing changes. Written and compiled on Linux, and proved by the run of that test on macOS.

```diff
diff --git a/libgit2/src/libgit2/refs.c b/libgit2/src/libgit2/refs.c
index cf81b961..5aa1298a 100644
--- a/libgit2/src/libgit2/refs.c
+++ b/libgit2/src/libgit2/refs.c
@@ -200,12 +200,11 @@ static int reference_normalize_for_repo(
 	const char *name,
 	bool validate)
 {
-	int precompose;
 	unsigned int flags = GIT_REFERENCE_FORMAT_ALLOW_ONELEVEL;
 
-	if (!git_repository__configmap_lookup(&precompose, repo, GIT_CONFIGMAP_PRECOMPOSE) &&
-		precompose)
-		flags |= GIT_REFERENCE_FORMAT__PRECOMPOSE_UNICODE;
+	/* Simple Git Desktop: README.md, patch 94. The name keeps its spelling,
+	 * whatever core.precomposeunicode says. */
+	GIT_UNUSED(repo);
 
 	if (!validate)
 		flags |= GIT_REFERENCE_FORMAT__VALIDATION_DISABLE;
```

### 96. transports/winhttp.c (the bytes of an answer are taken as they come)

`WinHttpReadData` ends when all it was asked for has come, or the answer is over. It was asked for all the room there was, up to
64 KB, so what a server had sent was not seen until there was more. With patches 32 and 44 that was a wait without an end: a server
that works may be silent before the first byte of its answer, and one that had stopped inside a short answer to a fetch or a clone
looked like one that had not begun. The time limit didn't end it; Cancel did. What a server says of its work came late, too.

Now WinHTTP is asked first whether anything is there (`WinHttpQueryDataAvailable`), which ends with the first bytes, and then for no
more than that. That question waits as the read does: in slices, with the limit and Cancel, and what WinHTTP writes goes into the
block of patch 44, never into the caller's memory. "0 bytes are there" is not taken for the end: it is read once more all the same,
and only that says how the answer ended, as before. That a server may work in silence before its first byte (patch 32) stays.
Every answer is read there: the list, a pack, the report of a push. `http.c` had always taken what was there.

Test, on Windows: `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test -p sgd_core --test native_silent_server` (`Middle`, `Chunk`,
`Report`). On Windows, with a limit of 3 s, five rows had no end without the patch (a fetch and a clone, with a length and in chunks,
and the report of a push) and end after 3.00 to 3.05 s with it; Cancel ends every row within 60 ms; an answer that is cut short stays
an error (`native_push_connection`). One more call for each read: a fetch of 50 MB took 0.89 of Git's time before and 0.87 after, the
medians of two machines (`a_fetch_of_a_large_pack`).

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -633,6 +633,33 @@ static int winhttp_receive_response(winhttp_stream *s)
 	return winhttp_wait(s, WinHttpReceiveResponse(s->request, 0), true);
 }
 
+/*
+ * Simple Git Desktop: the next bytes of the answer, as soon as there are any
+ * (README.md, patch 96). WinHttpReadData ends when all it was asked for has
+ * come, so it is asked for what is there. At the end of the answer nothing is
+ * there; it is asked all the same, and says whether that is the end.
+ */
+static int winhttp_receive_some(winhttp_stream *s, size_t wanted)
+{
+	winhttp_exchange *x = s->exchange;
+	int error;
+
+	/* (without the number of bytes: an asynchronous request says it in winhttp_status) */
+	if ((error = winhttp_begin(s)) < 0 ||
+	    (error = winhttp_wait(s, WinHttpQueryDataAvailable(s->request, moved_bytes(s)), true)) < 0)
+		return error;
+
+	wanted = min(wanted, EXCHANGE_BUFFER_SIZE);
+
+	if (x->bytes > 0)
+		wanted = min(wanted, x->bytes);
+
+	if ((error = winhttp_begin(s)) < 0)
+		return error;
+
+	return winhttp_wait(s, WinHttpReadData(s->request, x->buffer, (DWORD)wanted, moved_bytes(s)), true);
+}
+
 static int apply_credentials(
 	HINTERNET request,
 	git_net_url *url,
@@ -1323,6 +1350,7 @@ static void CALLBACK winhttp_status(
 			SetEvent(x->completed);
 			break;
 
+		case WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE:
 		case WINHTTP_CALLBACK_STATUS_WRITE_COMPLETE:
 			x->bytes = *((DWORD *)info);
 			SetEvent(x->completed);
@@ -2167,12 +2195,7 @@ received:
 		s->received_response = 1;
 	}
 
-	/* (without the number of bytes: an asynchronous request says it in winhttp_status) */
-	if ((error = winhttp_begin(s)) < 0 ||
-	    (error = winhttp_wait(s, WinHttpReadData(s->request,
-			s->exchange->buffer,
-			(DWORD)min(buf_size, EXCHANGE_BUFFER_SIZE),
-			moved_bytes(s)), true)) < 0)
+	if ((error = winhttp_receive_some(s, buf_size)) < 0)
 		return winhttp_failure(error, "failed to read data", GetLastError());
 
 	memcpy(buffer, s->exchange->buffer, s->exchange->bytes);
```

### 97. pack-objects.c (the order of a pack takes the ids of the tags from their list)

The objects of a pack go out in an order that begins with the tagged ones. For each tag whose object is in the pack the name was looked
up once more after the list had been read, which for a clone from a folder is every tag. Now the id in the list counts where a look
would give the same. The name is still looked up for a tag that leads to another name, one whose name can't be a reference, one
whose file could not be read (the list marks it, patch 72), and on macOS one with a letter beyond ASCII. The order stays as it was.

Tests: `cargo test -p sgd_core --test native_pack_reuse` (`tags_decide_the_order_of_a_pack` has every kind of tag,
`tags_that_change_meanwhile_do_no_harm` changes them during a push).

```diff
diff --git a/libgit2/src/libgit2/pack-objects.c b/libgit2/src/libgit2/pack-objects.c
index 99f448ba..e6e32832 100644
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -20,6 +20,8 @@
 #include "tree.h"
 #include "util.h"
 #include "revwalk.h"
+#include "refs.h"
+#include "fs_path.h"
 #include "commit_list.h"
 #include "streams/socket.h"
 
@@ -941,10 +943,33 @@ static void add_family_to_write_order(git_pobject **wo, size_t *endp,
 	add_descendants_to_write_order(wo, endp, root);
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 97. Whether the list has what a look at
+ * the name would give: not for one that leads to another name, one that can't be
+ * a name, and one that the list marks.
+ */
+static bool listed_is_enough(const git_reference *ref)
+{
+	const char *name = git_reference_name(ref);
+	int valid = 0;
+
+#ifdef GIT_I18N_ICONV
+	/* (a look can take the other spelling of an accent) */
+	if (git_fs_path_has_non_ascii(name, strlen(name)))
+		return false;
+#endif
+
+	if (git_reference_type(ref) != GIT_REFERENCE_DIRECT || ref->by_name)
+		return false;
+	if (git_reference_name_is_valid(&valid, name) < 0)
+		git_error_clear();
+	return valid != 0;
+}
+
 /*
  * Simple Git Desktop: the tags only say in which order the objects go out, so one
- * that leads nowhere is left out. Their ids are read once, with the list; only for
- * a tag whose object is in the pack the name is looked up, which decides.
+ * that leads nowhere is left out. Their ids are read once, with the list; the name
+ * is looked up, and decides, only where the list doesn't say it all.
  */
 static int mark_tagged(git_packbuilder *pb)
 {
@@ -962,7 +987,9 @@ static int mark_tagged(git_packbuilder *pb)
 
 		/* (a symbolic one has no id of its own) */
 		if (!target || git_packbuilder_pobjectmap_get(&po, &pb->object_ix, target) == 0) {
-			if (git_reference_name_to_id(&id, pb->repo, git_reference_name(ref)) < 0)
+			if (target && listed_is_enough(ref))
+				po->tagged = 1;
+			else if (git_reference_name_to_id(&id, pb->repo, git_reference_name(ref)) < 0)
 				git_error_clear();
 			else if (git_packbuilder_pobjectmap_get(&po, &pb->object_ix, &id) == 0)
 				po->tagged = 1;
```

### 98. pack-objects.c, odb.c, tree.c, transports/local.c (the listing for a clone or a fetch from a folder)

What a clone or a fetch from a folder sends is listed first: every commit and every tree is read. Now each is read once:

- Whether the content of a tree is that of its name is not looked at while the list is made for a clone or a fetch from a folder. The
  receiver names every object by its content, and asks for all that the references need before a reference is made. The look is
  left out by the call (`git_odb__read_unchecked`), not by the option for the whole process: other repositories, a push, and the
  commits of the same listing keep it. A tree that is left out because the receiver has it is looked at after all, for what
  it lists was left out of other trees.
- When the list can't be made, it is made again with the look, and a tree or commit that can't be read is looked for in the other
  packs and as a file of its own (`git_odb__read_any_copy`, patch 31). Without a good copy the error names it; before, it
  could be zlib's words alone.
- The type and size of a tree are those that were read, and of a commit that the walk has read only the first line is looked at.
- Where nothing is known of the receiver, as in a clone, no folders are kept to compare with (patch 92).
- A tree with two entries of one name is refused as before. The set of its names is only made from the first entry that is not in
  Git's order after the one before it, or that is a folder and begins the name before it: until then no name can come twice.
  The mode of an entry is read directly when it has up to six octal digits.

Tests: `cargo test -p sgd_core --test native_pack_reuse` (`a_clone_and_a_fetch_from_a_folder_find_what_is_damaged_there`: files, trees,
commits and tags, beside Git; `a_clone_from_a_folder_takes_the_good_copy`), and `--test native_libgit2_security`
(`a_name_that_a_tree_has_twice_is_found_wherever_it_stands`, `a_mode_of_a_tree_is_read_or_refused`).

```diff
diff --git a/libgit2/src/libgit2/odb.c b/libgit2/src/libgit2/odb.c
index c9b6e5a2..d42e44bf 100644
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1207,7 +1207,8 @@ static int odb_read_1(
 	git_odb *db,
 	const git_oid *id,
 	bool only_refreshed,
-	bool keep)
+	bool keep,
+	bool check)
 {
 	size_t i;
 	git_rawobj raw;
@@ -1293,7 +1294,7 @@ static int odb_read_1(
 	if (!found)
 		return GIT_ENOTFOUND;
 
-	if (git_odb__strict_hash_verification) {
+	if (check && git_odb__strict_hash_verification) {
 		git_object_id_options id_opts = GIT_OBJECT_ID_OPTIONS_INIT;
 
 		id_opts.object_type = raw.type;
@@ -1329,7 +1330,7 @@ out:
 	return error;
 }
 
-static int odb_read(git_odb_object **out, git_odb *db, const git_oid *id, bool keep)
+static int odb_read(git_odb_object **out, git_odb *db, const git_oid *id, bool keep, bool check)
 {
 	int error;
 
@@ -1347,10 +1348,10 @@ static int odb_read(git_odb_object **out, git_odb *db, const git_oid *id, bool k
 	if (*out != NULL)
 		return 0;
 
-	error = odb_read_1(out, db, id, false, keep);
+	error = odb_read_1(out, db, id, false, keep, check);
 
 	if (error == GIT_ENOTFOUND && !git_odb_refresh(db))
-		error = odb_read_1(out, db, id, true, keep);
+		error = odb_read_1(out, db, id, true, keep, check);
 
 	if (error == GIT_ENOTFOUND)
 		return git_odb__error_notfound("no match for id", id, git_oid_hexsize(git_oid_type(id)));
@@ -1360,13 +1361,19 @@ static int odb_read(git_odb_object **out, git_odb *db, const git_oid *id, bool k
 
 int git_odb_read(git_odb_object **out, git_odb *db, const git_oid *id)
 {
-	return odb_read(out, db, id, true);
+	return odb_read(out, db, id, true, true);
 }
 
 /* Simple Git Desktop: for whoever reads an object once and never again: it isn't put into the cache */
 int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id)
 {
-	return odb_read(out, db, id, false);
+	return odb_read(out, db, id, false, true);
+}
+
+/* Simple Git Desktop: README.md, patch 98. As above, and whether the content is that of the name is not looked at */
+int git_odb__read_unchecked(git_odb_object **out, git_odb *db, const git_oid *id)
+{
+	return odb_read(out, db, id, false, false);
 }
 
 static int odb_otype_fast(git_object_t *type_p, git_odb *db, const git_oid *id)
@@ -1387,7 +1394,7 @@ static int odb_otype_fast(git_object_t *type_p, git_odb *db, const git_oid *id)
 	error = odb_read_header_1(&_unused, type_p, db, id, false);
 
 	if (error == GIT_PASSTHROUGH) {
-		error = odb_read_1(&object, db, id, false, true);
+		error = odb_read_1(&object, db, id, false, true, true);
 		if (!error)
 			*type_p = object->cached.type;
 		git_odb_object_free(object);
diff --git a/libgit2/src/libgit2/odb.h b/libgit2/src/libgit2/odb.h
index cc89147b..4ec54d28 100644
--- a/libgit2/src/libgit2/odb.h
+++ b/libgit2/src/libgit2/odb.h
@@ -132,6 +132,7 @@ bool git_odb_backend_loose__is(const git_odb_backend *backend);
 
 /* Simple Git Desktop: as git_odb_read, but the object isn't put into the cache */
 int git_odb__read_once(git_odb_object **out, git_odb *db, const git_oid *id);
+int git_odb__read_unchecked(git_odb_object **out, git_odb *db, const git_oid *id);
 
 /*
  * Simple Git Desktop: reads an object of which one copy is damaged: each copy
diff --git a/libgit2/src/libgit2/pack-objects.c b/libgit2/src/libgit2/pack-objects.c
index 8a254a2c..09ca8642 100644
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -410,7 +410,9 @@ static int rehash(git_packbuilder *pb)
 	return 0;
 }
 
-static int insert_with_hash(git_packbuilder *pb, const git_oid *oid, unsigned int hash)
+/* Simple Git Desktop: `known` (may be NULL) has the type and the size of an object that was read */
+static int insert_with_hash(
+	git_packbuilder *pb, const git_oid *oid, unsigned int hash, const git_rawobj *known)
 {
 	git_pobject *po;
 	size_t newsize;
@@ -446,8 +448,12 @@ static int insert_with_hash(git_packbuilder *pb, const git_oid *oid, unsigned in
 	po = pb->object_list + pb->nr_objects;
 	memset(po, 0x0, sizeof(*po));
 
-	if ((ret = git_odb_read_header(&po->size, &po->type, pb->odb, oid)) < 0)
+	if (known) {
+		po->size = known->len;
+		po->type = known->type;
+	} else if ((ret = git_odb_read_header(&po->size, &po->type, pb->odb, oid)) < 0) {
 		return ret;
+	}
 
 	pb->nr_objects++;
 	git_oid_cpy(&po->id, oid);
@@ -2745,7 +2751,7 @@ static int lookup_walk_object(struct walk_object **out, git_packbuilder *pb, con
 int git_packbuilder_insert(git_packbuilder *pb, const git_oid *oid,
 			   const char *name)
 {
-	return insert_with_hash(pb, oid, name_hash(name));
+	return insert_with_hash(pb, oid, name_hash(name), NULL);
 }
 
 static int retrieve_object(struct walk_object **out, git_packbuilder *pb, const git_oid *id)
@@ -2777,14 +2783,18 @@ static int retrieve_object(struct walk_object **out, git_packbuilder *pb, const
  * Simple Git Desktop: each tree is read once and dropped after it, so nothing is
  * kept in the caches (README.md, patch 66). `tree` is for release_tree only.
  */
-static int read_tree(git_tree *tree, git_packbuilder *pb, const git_oid *id)
+static int read_tree(git_tree *tree, git_packbuilder *pb, const git_oid *id, bool check)
 {
 	git_odb_object *object;
 	int error;
 
 	memset(tree, 0, sizeof(*tree));
 
-	if ((error = git_odb__read_once(&object, pb->odb, id)) < 0)
+	error = check ? git_odb__read_once(&object, pb->odb, id) :
+		git_odb__read_unchecked(&object, pb->odb, id);
+	if (error < 0 && error != GIT_ENOTFOUND && error != GIT_EUSER && pb->list_any_copy)
+		error = git_odb__read_any_copy(&object, pb->odb, id);
+	if (error < 0)
 		return error;
 
 	if (git_odb_object_type(object) != GIT_OBJECT_TREE) {
@@ -2828,6 +2838,8 @@ struct candidate {
 	struct walk_object *obj;
 	unsigned int hash; /* of its name */
 	size_t end; /* what is in a tree ends before this one */
+	size_t size; /* of a tree, which was read */
+	unsigned int is_tree:1;
 };
 
 struct listing {
@@ -2890,7 +2902,7 @@ static int mark_entries(struct listing *all, const git_tree *tree)
 /* `is_there` says whether it could be read; when not, more is sent. */
 static int read_known_tree(git_tree *out, bool *is_there, struct listing *all, struct walk_object *obj)
 {
-	int error = read_tree(out, all->pb, &obj->id);
+	int error = read_tree(out, all->pb, &obj->id, true);
 
 	*is_there = !error;
 
@@ -3015,6 +3027,8 @@ static int add_candidate(struct listing *all, struct walk_object *obj, const cha
 	found->obj = obj;
 	found->hash = name_hash(name);
 	found->end = all->found.size;
+	found->size = 0;
+	found->is_tree = 0;
 	return 0;
 }
 
@@ -3033,7 +3047,7 @@ static int list_tree(struct listing *all, const git_oid *id, struct known_folder
 	if (obj->is_tree && (obj->seen || obj->uninteresting))
 		return 0;
 
-	if ((error = read_tree(&tree, all->pb, id)) < 0)
+	if ((error = read_tree(&tree, all->pb, id, !all->pb->list_unchecked)) < 0)
 		return error;
 
 	/* (what was named as a blob that is there already) */
@@ -3046,8 +3060,11 @@ static int list_tree(struct listing *all, const git_oid *id, struct known_folder
 	obj->is_tree = 1;
 	first = all->found.size;
 
-	if ((error = add_candidate(all, obj, NULL)) == 0)
+	if ((error = add_candidate(all, obj, NULL)) == 0) {
+		all->found.ptr[first].size = git_odb_object_size(tree.odb_obj);
+		all->found.ptr[first].is_tree = 1;
 		error = read_folder(all, folder);
+	}
 
 	for (i = 0; !error && i < tree.entries.size; i++) {
 		const git_tree_entry *entry = git_array_get(tree.entries, i);
@@ -3070,6 +3087,12 @@ static int list_tree(struct listing *all, const git_oid *id, struct known_folder
 			if (obj->is_tree && (obj->seen || obj->uninteresting))
 				continue;
 
+			/* (nothing is known, as in a clone: there is no folder to compare with) */
+			if (all->known.size == 0) {
+				error = list_tree(all, &entry->oid, folder);
+				continue;
+			}
+
 			length = git_str_len(&all->path);
 
 			if ((error = git_str_putc(&all->path, '/')) == 0 &&
@@ -3080,7 +3103,7 @@ static int list_tree(struct listing *all, const git_oid *id, struct known_folder
 			git_str_truncate(&all->path, length);
 		}
 
-		if (is_new_name(folder, entry->filename))
+		if (all->known.size && is_new_name(folder, entry->filename))
 			all->new_names++;
 	}
 
@@ -3227,13 +3250,90 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 98. The tree of a commit that the walk has
+ * read. The walk doesn't look at the first line, and not for an author.
+ */
+static int tree_of_commit(git_oid *tree, git_packbuilder *pb, const git_oid *id)
+{
+	git_odb_object *object;
+	git_oid parent;
+	const char *at, *end;
+	int error;
+
+	if ((error = git_odb_read(&object, pb->odb, id)) < 0)
+		return error;
+
+	at = git_odb_object_data(object);
+	end = at + git_odb_object_size(object);
+
+	if (git_odb_object_type(object) == GIT_OBJECT_COMMIT &&
+	    git_object__parse_oid_header(tree, &at, end, "tree ", pb->oid_type) == 0) {
+		while (git_object__parse_oid_header(&parent, &at, end, "parent ", pb->oid_type) == 0)
+			/* the next line */;
+
+		if (git__prefixncmp(at, end - at, "author ") == 0) {
+			git_odb_object_free(object);
+			return 0;
+		}
+	}
+
+	git_odb_object_free(object);
+	git_error_set(GIT_ERROR_OBJECT, "failed to parse bad commit object");
+	return GIT_EINVALID;
+}
+
+GIT_HASHMAP_OID_FUNCTIONS(git_revwalk_oidmap, GIT_HASHMAP_INLINE, git_commit_list_node *);
+
+/*
+ * Simple Git Desktop: README.md, patch 98. The walk ended with `error` at a commit
+ * that it could not read, and its words needn't say which. When a good copy of it
+ * is found, that is in the cache from now on.
+ */
+static int find_damaged_commit(git_packbuilder *pb, git_revwalk *walk, int error)
+{
+	git_hashmap_iter_t iter = GIT_HASHMAP_ITER_INIT;
+	git_commit_list_node *node;
+	git_odb_object *object;
+	git_error *said;
+	int found = 0;
+
+	if (git_error_save(&said) < 0)
+		return error;
+
+	while (git_revwalk_oidmap_iterate(&iter, NULL, &node, &walk->commits) == 0) {
+		if (node->parsed)
+			continue;
+
+		if ((found = git_odb__read_once(&object, pb->odb, &node->oid)) == GIT_ENOTFOUND)
+			continue;
+
+		if (found < 0) {
+			found = git_odb__read_any_copy(&object, pb->odb, &node->oid);
+			if (!found)
+				git_odb_object_free(object);
+			break;
+		}
+
+		git_odb_object_free(object);
+	}
+
+	if (found < 0 && found != GIT_ENOTFOUND) {
+		git_error_free(said);
+		return found;
+	}
+
+	git_error_restore(said);
+	return error;
+}
+
 int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
 {
 	struct listing all = { pb };
 	struct known_folder *root;
 	git_array_t(struct walk_object *) commits = GIT_ARRAY_INIT;
 	struct walk_object *obj, **at;
-	git_commit *commit;
+	git_odb_object *object;
 	git_oid id;
 	size_t i;
 	int error;
@@ -3272,8 +3372,11 @@ int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
 		*at = obj;
 	}
 
-	if (error != GIT_ITEROVER)
+	if (error != GIT_ITEROVER) {
+		if (pb->list_any_copy && error != GIT_ENOTFOUND && error != GIT_EUSER)
+			error = find_damaged_commit(pb, walk, error);
 		goto done;
+	}
 
 	for (i = 0; i < commits.size; i++) {
 		obj = commits.ptr[i];
@@ -3284,13 +3387,8 @@ int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
 		obj->seen = 1;
 
 		if ((error = add_candidate(&all, obj, NULL)) < 0 ||
-		    (error = git_commit_lookup(&commit, pb->repo, &obj->id)) < 0)
-			goto done;
-
-		error = list_tree(&all, git_commit_tree_id(commit), root);
-		git_commit_free(commit);
-
-		if (error < 0)
+		    (error = tree_of_commit(&id, pb, &obj->id)) < 0 ||
+		    (error = list_tree(&all, &id, root)) < 0)
 			goto done;
 	}
 
@@ -3302,9 +3400,23 @@ int git_packbuilder_insert_walk(git_packbuilder *pb, git_revwalk *walk)
 		struct candidate *found = &all.found.ptr[i];
 
 		if (found->obj->uninteresting) {
-			i = found->end;
+			size_t end = found->end;
+
+			/* (these are not sent, but what they list was left out of other trees) */
+			for (; !error && pb->list_unchecked && i < end; i++) {
+				found = &all.found.ptr[i];
+
+				if (found->is_tree &&
+				    (error = git_odb__read_once(&object, pb->odb, &found->obj->id)) == 0)
+					git_odb_object_free(object);
+			}
+
+			i = end;
 		} else {
-			error = insert_with_hash(pb, &found->obj->id, found->hash);
+			git_rawobj tree = { NULL, found->size, GIT_OBJECT_TREE };
+
+			error = insert_with_hash(pb, &found->obj->id, found->hash,
+				found->is_tree ? &tree : NULL);
 			i++;
 		}
 	}
diff --git a/libgit2/src/libgit2/pack-objects.h b/libgit2/src/libgit2/pack-objects.h
index b72d9eac..a5c0dad4 100644
--- a/libgit2/src/libgit2/pack-objects.h
+++ b/libgit2/src/libgit2/pack-objects.h
@@ -112,6 +112,8 @@ struct git_packbuilder {
 	size_t window_size;
 
 	unsigned int nr_threads; /* nr of threads to use */
+	bool list_unchecked; /* Simple Git Desktop: README.md, patch 98 */
+	bool list_any_copy; /* Simple Git Desktop: the same patch; a damaged object is looked for elsewhere, or named */
 
 	/* Simple Git Desktop */
 	int config_threads; /* pack.threads, or -1 */
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 688312b6..52877cc2 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -1309,14 +1309,58 @@ done:
 	return error;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 98. What is to be sent goes into a new
+ * pack. `unchecked`: nobody looks yet whether the content of a folder is that of
+ * its name. Whoever makes the pack does, and the receiver, who names each object
+ * by its content. An error can come from such a folder; the caller lists again
+ * then, and the error names it.
+ */
+static int list_wanted(
+		git_packbuilder **out,
+		transport_local *t,
+		git_repository *repo,
+		bool unchecked)
+{
+	const git_fetch_negotiation *wants = &t->owner->nego;
+	git_revwalk *walk = NULL;
+	size_t i;
+	int error;
+
+	git_packbuilder_free(*out);
+	*out = NULL;
+
+	if ((error = git_revwalk_new(&walk, t->repo)) < 0)
+		goto done;
+
+	git_revwalk_sorting(walk, GIT_SORT_TIME);
+
+	if ((error = git_packbuilder_new(out, t->repo)) < 0)
+		goto done;
+
+	git_packbuilder_set_callbacks(*out, local_counting, t);
+	(*out)->list_unchecked = unchecked;
+	(*out)->list_any_copy = true;
+
+	for (i = 0; i < wants->refs_len; i++) {
+		if ((error = insert_wanted(*out, walk, t->repo, wants->refs[i])) < 0)
+			goto done;
+	}
+
+	if ((error = git_reference_foreach(repo, foreach_reference_cb, walk)) == 0)
+		error = git_packbuilder_insert_walk(*out, walk);
+
+done:
+	git_revwalk_free(walk);
+	return error;
+}
+
 static int local_download_pack(
 		git_transport *transport,
 		git_repository *repo,
 		git_indexer_progress *stats)
 {
 	transport_local *t = (transport_local*)transport;
-	const git_fetch_negotiation *wants = &t->owner->nego;
-	git_revwalk *walk = NULL;
 	size_t i;
 	int error = -1;
 	git_packbuilder *pack = NULL;
@@ -1337,36 +1381,25 @@ static int local_download_pack(
 			goto cleanup;
 	}
 
-	if ((error = git_revwalk_new(&walk, t->repo)) < 0)
-		goto cleanup;
-
-	git_revwalk_sorting(walk, GIT_SORT_TIME);
-
-	if ((error = git_packbuilder_new(&pack, t->repo)) < 0)
-		goto cleanup;
-
-	git_packbuilder_set_callbacks(pack, local_counting, t);
-
 	stats->total_objects = 0;
 	stats->indexed_objects = 0;
 	stats->received_objects = 0;
 	stats->received_bytes = 0;
 
 	if (from_roots_len || to_roots_len) {
-		if ((error = shallow_insert(t, repo, pack, from_roots, from_roots_len)) < 0)
+		if ((error = git_packbuilder_new(&pack, t->repo)) < 0)
 			goto cleanup;
-		goto counted;
-	}
 
-	for (i = 0; i < wants->refs_len; i++) {
-		if ((error = insert_wanted(pack, walk, t->repo, wants->refs[i])) < 0)
+		git_packbuilder_set_callbacks(pack, local_counting, t);
+
+		if ((error = shallow_insert(t, repo, pack, from_roots, from_roots_len)) < 0)
 			goto cleanup;
+		goto counted;
 	}
 
-	if ((error = git_reference_foreach(repo, foreach_reference_cb, walk)))
-		goto cleanup;
-
-	if ((error = git_packbuilder_insert_walk(pack, walk)))
+	if ((error = list_wanted(&pack, t, repo, true)) < 0 && error != GIT_EUSER)
+		error = list_wanted(&pack, t, repo, false);
+	if (error)
 		goto cleanup;
 
 counted:
@@ -1427,7 +1460,6 @@ cleanup:
 	if (writepack) writepack->free(writepack);
 	git_str_dispose(&progress_info);
 	git_packbuilder_free(pack);
-	git_revwalk_free(walk);
 	git__free(from_roots);
 	git__free(to_roots);
 	return error;
diff --git a/libgit2/src/libgit2/tree.c b/libgit2/src/libgit2/tree.c
index cf96ad7b..e1c54e60 100644
--- a/libgit2/src/libgit2/tree.c
+++ b/libgit2/src/libgit2/tree.c
@@ -382,8 +382,19 @@ static int tree_parse_error(const char *str, const char *path)
 static int parse_mode(uint16_t *mode_out, const char *buffer, size_t buffer_len, const char **buffer_out)
 {
 	int32_t mode;
+	size_t i;
 	int error;
 
+	/* (up to five digits and a space, or six of a mode that fits) */
+	for (i = 0, mode = 0; i < buffer_len && i < 6 && buffer[i] >= '0' && buffer[i] <= '7'; i++)
+		mode = (mode << 3) | (buffer[i] - '0');
+
+	if (i && i < buffer_len && buffer[i] == ' ' && mode <= UINT16_MAX) {
+		*mode_out = (uint16_t)mode;
+		*buffer_out = buffer + i;
+		return 0;
+	}
+
 	if (!buffer_len || git__isspace(*buffer))
 		return -1;
 
@@ -398,6 +409,35 @@ static int parse_mode(uint16_t *mode_out, const char *buffer, size_t buffer_len,
 	return 0;
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 98. Whether `next` can have the name of an
+ * entry before it, when those until `last` are in Git's order. There a folder
+ * comes as if its name ended with a slash. So two of one name are next to each
+ * other, or they are a file and a folder and what is between them begins with
+ * that name.
+ */
+static bool can_be_there(const git_tree_entry *last, const git_tree_entry *next)
+{
+	size_t shorter = min(last->filename_len, next->filename_len);
+	int order = memcmp(last->filename, next->filename, shorter);
+	unsigned char a, b;
+
+	if (order)
+		return order > 0;
+	if (shorter == next->filename_len && git_tree_entry__is_tree(next))
+		return true;
+
+	a = (unsigned char)last->filename[shorter];
+	b = (unsigned char)next->filename[shorter];
+
+	if (!a && git_tree_entry__is_tree(last))
+		a = '/';
+	if (!b && git_tree_entry__is_tree(next))
+		b = '/';
+
+	return a >= b;
+}
+
 int git_tree__parse_raw(void *_tree, const char *data, size_t size, git_oid_t oid_type)
 {
 	git_tree *tree = _tree;
@@ -405,6 +445,8 @@ int git_tree__parse_raw(void *_tree, const char *data, size_t size, git_oid_t oi
 	const char *buffer_end;
 	const long oid_size = (long)git_oid_size(oid_type);
 	git_hashset_str names = GIT_HASHSET_INIT;
+	bool in_order = true;
+	size_t i;
 	int error = 0;
 
 	buffer = data;
@@ -415,7 +457,7 @@ int git_tree__parse_raw(void *_tree, const char *data, size_t size, git_oid_t oi
 	GIT_ERROR_CHECK_ARRAY(tree->entries);
 
 	while (buffer < buffer_end) {
-		git_tree_entry *entry;
+		git_tree_entry *entry, next;
 		size_t filename_len;
 		const char *nul;
 		uint16_t attr;
@@ -445,8 +487,24 @@ int git_tree__parse_raw(void *_tree, const char *data, size_t size, git_oid_t oi
 			goto done;
 		}
 
+		next.attr = attr;
+		next.filename_len = (uint16_t)filename_len;
+		next.filename = buffer;
+
+		/* Simple Git Desktop: README.md, patch 98. The names are only
+		 * collected from where the order doesn't rule it out. */
+		if (git_object__strict_input_validation && in_order && tree->entries.size &&
+		    can_be_there(git_array_last(tree->entries), &next)) {
+			in_order = false;
+
+			git_array_foreach(tree->entries, i, entry) {
+				if ((error = git_hashset_str_add(&names, entry->filename)) < 0)
+					goto done;
+			}
+		}
+
 		/* Reject duplicate tree entries */
-		if (git_object__strict_input_validation) {
+		if (git_object__strict_input_validation && !in_order) {
 			if (git_hashset_str_contains(&names, buffer)) {
 				error = tree_parse_error("failed to parse tree: duplicate entries", buffer);
 				goto done;
@@ -460,9 +518,9 @@ int git_tree__parse_raw(void *_tree, const char *data, size_t size, git_oid_t oi
 		entry = git_array_alloc(tree->entries);
 		GIT_ERROR_CHECK_ALLOC(entry);
 
-		entry->attr = attr;
-		entry->filename_len = (uint16_t)filename_len;
-		entry->filename = buffer;
+		entry->attr = next.attr;
+		entry->filename_len = next.filename_len;
+		entry->filename = next.filename;
 		buffer += filename_len + 1;
 
 		git_oid_from_raw(&entry->oid, (unsigned char *)buffer, oid_type);
```

### 99. tree.c, tree.h, tree-cache.c, iterator.c, pack-objects.c, transports/local.c (very deep folders)

Several functions called themselves for each folder on the way down, so how deep a tree could be depended on the stack of the thread
that read it. Git has a limit of its own, `core.maxTreeDepth`, 2,048 by default: a file under so many folders is read, one folder more is
"exceeded maximum allowed tree depth". That is the limit here too, `GIT_TREE_MAX_DEPTH`, wherever a tree is read: a walk
(`git_tree_walk`), the iterator (a checkout, a comparison, a tree read into an index), the trees kept in the index, and the trees that
are added to a pack or to a clone from a folder. The setting itself is not read.

An index is read however deep its paths are. When its `TREE` extension is deeper than the limit, the extension is left out, and the
next write has none. Writing the trees of such an index is refused before the first of them is written; Git writes them, and then
cannot read them.

The list of the objects for a pack (`list_tree`) is now a loop with a list of the open trees, in the same order as before; so is the
way to an entry by its path, which has no limit in Git either, and that from a tag to the tag it names.

Tests: `cargo test -p sgd_core --test native_deep_folders`, at the limit and one folder deeper, on a thread with half a megabyte of
stack, beside Git.

```diff
diff --git a/libgit2/src/libgit2/iterator.c b/libgit2/src/libgit2/iterator.c
index 91f6197e5..ad6a9ef96 100644
--- a/libgit2/src/libgit2/iterator.c
+++ b/libgit2/src/libgit2/iterator.c
@@ -664,6 +664,10 @@ GIT_INLINE(int) tree_iterator_frame_push(
 	git_tree *tree = NULL;
 	int error;
 
+	/* Simple Git Desktop: README.md, patch 99 (the frame of the root is there) */
+	if ((error = git_tree__check_depth(iter->frames.size)) < 0)
+		return error;
+
 	if ((error = git_tree_lookup(&tree,
 			iter->base.repo, &entry->tree_entry->oid)) < 0 ||
 		(error = tree_iterator_frame_init(iter, tree, entry)) < 0)
diff --git a/libgit2/src/libgit2/pack-objects.c b/libgit2/src/libgit2/pack-objects.c
index 09ca8642c..2e9106bcc 100644
--- a/libgit2/src/libgit2/pack-objects.c
+++ b/libgit2/src/libgit2/pack-objects.c
@@ -2687,7 +2687,7 @@ int git_packbuilder_insert_tree(git_packbuilder *pb, const git_oid *oid)
 
 int git_packbuilder_insert_recur(git_packbuilder *pb, const git_oid *id, const char *name)
 {
-	git_object *obj;
+	git_object *obj, *target;
 	int error;
 
 	GIT_ASSERT_ARG(pb);
@@ -2696,6 +2696,18 @@ int git_packbuilder_insert_recur(git_packbuilder *pb, const git_oid *id, const c
 	if ((error = git_object_lookup(&obj, pb->repo, id, GIT_OBJECT_ANY)) < 0)
 		return error;
 
+	/* Simple Git Desktop: README.md, patch 99. A tag of a tag, as long as it goes on */
+	while (git_object_type(obj) == GIT_OBJECT_TAG) {
+		if ((error = git_packbuilder_insert(pb, git_object_id(obj), name)) < 0 ||
+		    (error = git_object_lookup(&target, pb->repo, git_tag_target_id((git_tag *)obj), GIT_OBJECT_ANY)) < 0)
+			goto cleanup;
+
+		git_object_free(obj);
+		obj = target;
+		id = git_object_id(obj);
+		name = NULL;
+	}
+
 	switch (git_object_type(obj)) {
 	case GIT_OBJECT_BLOB:
 		error = git_packbuilder_insert(pb, id, name);
@@ -2706,12 +2718,6 @@ int git_packbuilder_insert_recur(git_packbuilder *pb, const git_oid *id, const c
 	case GIT_OBJECT_COMMIT:
 		error = git_packbuilder_insert_commit(pb, id);
 		break;
-	case GIT_OBJECT_TAG:
-		if ((error = git_packbuilder_insert(pb, id, name)) < 0)
-			goto cleanup;
-		error = git_packbuilder_insert_recur(pb, git_tag_target_id((git_tag *) obj), NULL);
-		break;
-
 	default:
 		git_error_set(GIT_ERROR_INVALID, "unknown object type");
 		error = -1;
@@ -2842,8 +2848,18 @@ struct candidate {
 	unsigned int is_tree:1;
 };
 
+/* A tree whose entries are being listed (README.md, patch 99) */
+struct open_tree {
+	git_tree tree;
+	struct known_folder *folder;
+	size_t next; /* the entry to look at */
+	size_t first; /* its candidate */
+	size_t length; /* of the path without its name */
+};
+
 struct listing {
 	git_packbuilder *pb;
+	git_array_t(struct open_tree) open; /* from the root down */
 	git_hashmap_str folders;
 	git_pool paths;
 	git_str path;
@@ -3032,12 +3048,20 @@ static int add_candidate(struct listing *all, struct walk_object *obj, const cha
 	return 0;
 }
 
-static int list_tree(struct listing *all, const git_oid *id, struct known_folder *folder)
+static void close_tree(struct listing *all)
+{
+	struct open_tree *last = git_array_pop(all->open);
+
+	release_tree(&last->tree);
+	git_str_truncate(&all->path, last->length);
+}
+
+/* Adds the tree to those that are open, unless it is listed or known already. */
+static int open_tree(struct listing *all, const git_oid *id, struct known_folder *folder, size_t length)
 {
 	struct walk_object *obj;
-	struct known_folder *child;
+	struct open_tree *at;
 	git_tree tree;
-	size_t i, first, length;
 	int error;
 
 	if ((error = retrieve_object(&obj, all->pb, id)) < 0)
@@ -3045,72 +3069,106 @@ static int list_tree(struct listing *all, const git_oid *id, struct known_folder
 
 	/* (most trees of a commit are those of its parent: that is known before one is read) */
 	if (obj->is_tree && (obj->seen || obj->uninteresting))
-		return 0;
+		goto skip;
 
-	if ((error = read_tree(&tree, all->pb, id, !all->pb->list_unchecked)) < 0)
+	if ((error = git_tree__check_depth(all->open.size)) < 0 ||
+	    (error = read_tree(&tree, all->pb, id, !all->pb->list_unchecked)) < 0)
 		return error;
 
 	/* (what was named as a blob that is there already) */
 	if (obj->uninteresting) {
 		release_tree(&tree);
-		return 0;
+		goto skip;
+	}
+
+	if ((at = git_array_alloc(all->open)) == NULL) {
+		release_tree(&tree);
+		return -1;
 	}
 
 	obj->seen = 1;
 	obj->is_tree = 1;
-	first = all->found.size;
-
-	if ((error = add_candidate(all, obj, NULL)) == 0) {
-		all->found.ptr[first].size = git_odb_object_size(tree.odb_obj);
-		all->found.ptr[first].is_tree = 1;
-		error = read_folder(all, folder);
-	}
+	at->tree = tree;
+	at->folder = folder;
+	at->next = 0;
+	at->first = all->found.size;
+	at->length = length;
 
-	for (i = 0; !error && i < tree.entries.size; i++) {
-		const git_tree_entry *entry = git_array_get(tree.entries, i);
-		git_object_t type = git_tree_entry_type(entry);
+	if ((error = add_candidate(all, obj, NULL)) < 0)
+		return error;
 
-		/* (a submodule or something unknown: we don't want it) */
-		if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
-			continue;
+	all->found.ptr[at->first].size = git_odb_object_size(tree.odb_obj);
+	all->found.ptr[at->first].is_tree = 1;
+	return read_folder(all, folder);
 
-		if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
-			break;
+skip:
+	git_str_truncate(&all->path, length);
+	return 0;
+}
 
-		if (type == GIT_OBJECT_BLOB) {
-			if (obj->is_added || obj->uninteresting)
-				continue;
+/* The next entry of the tree that was opened last. */
+static int list_entry(struct listing *all, struct open_tree *at)
+{
+	const git_tree_entry *entry = git_array_get(at->tree.entries, at->next);
+	git_object_t type = git_tree_entry_type(entry);
+	struct known_folder *child = at->folder;
+	struct walk_object *obj;
+	size_t length = git_str_len(&all->path);
+	int error;
 
-			obj->is_added = 1;
-			error = add_candidate(all, obj, entry->filename);
-		} else {
-			if (obj->is_tree && (obj->seen || obj->uninteresting))
-				continue;
+	at->next++;
 
-			/* (nothing is known, as in a clone: there is no folder to compare with) */
-			if (all->known.size == 0) {
-				error = list_tree(all, &entry->oid, folder);
-				continue;
-			}
+	/* (a submodule or something unknown: we don't want it) */
+	if (type != GIT_OBJECT_TREE && type != GIT_OBJECT_BLOB)
+		return 0;
 
-			length = git_str_len(&all->path);
+	if ((error = retrieve_object(&obj, all->pb, &entry->oid)) < 0)
+		return error;
 
-			if ((error = git_str_putc(&all->path, '/')) == 0 &&
-			    (error = git_str_puts(&all->path, entry->filename)) == 0 &&
-			    (error = folder_in(&child, all, folder, entry->filename)) == 0)
-				error = list_tree(all, &entry->oid, child);
+	if (type == GIT_OBJECT_BLOB ? (obj->is_added || obj->uninteresting) :
+	    (obj->is_tree && (obj->seen || obj->uninteresting)))
+		return 0;
 
-			git_str_truncate(&all->path, length);
-		}
+	/* (when nothing is known, as in a clone, there is no folder to compare with) */
+	if (all->known.size && is_new_name(at->folder, entry->filename))
+		all->new_names++;
 
-		if (all->known.size && is_new_name(folder, entry->filename))
-			all->new_names++;
+	if (type == GIT_OBJECT_BLOB) {
+		obj->is_added = 1;
+		return add_candidate(all, obj, entry->filename);
 	}
 
-	release_tree(&tree);
+	if (all->known.size &&
+	    ((error = git_str_putc(&all->path, '/')) < 0 ||
+	     (error = git_str_puts(&all->path, entry->filename)) < 0 ||
+	     (error = folder_in(&child, all, at->folder, entry->filename)) < 0))
+		return error;
 
-	if (!error)
-		all->found.ptr[first].end = all->found.size;
+	/* (`at` may move with this) */
+	return open_tree(all, &entry->oid, child, length);
+}
+
+/*
+ * The candidates in the order of a walk that goes into each folder where it
+ * stands. A list and no function that calls itself: a worker's stack is small.
+ */
+static int list_tree(struct listing *all, const git_oid *id, struct known_folder *folder)
+{
+	int error = open_tree(all, id, folder, git_str_len(&all->path));
+
+	while (!error && all->open.size) {
+		struct open_tree *at = git_array_last(all->open);
+
+		if (at->next < at->tree.entries.size) {
+			error = list_entry(all, at);
+		} else {
+			all->found.ptr[at->first].end = all->found.size;
+			close_tree(all);
+		}
+	}
+
+	while (all->open.size)
+		close_tree(all);
 
 	return error;
 }
@@ -3206,6 +3264,7 @@ static void free_listing(struct listing *all)
 	git_str_dispose(&all->path);
 	git_array_clear(all->found);
 	git_array_clear(all->known);
+	git_array_clear(all->open);
 }
 
 /*
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 52877cc22..a997e732a 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -21,6 +21,7 @@
 #include "oidarray.h"
 #include "pool.h"
 #include "rand.h"
+#include "tree.h"
 #include "streams/socket.h"
 
 #include "git2/types.h"
@@ -1062,7 +1063,7 @@ static int shallow_push(git_array_oid_t *todo, const git_oid *id)
 }
 
 /* The tree and everything in it: into `has_objects`, or into the pack. */
-static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
+static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send, size_t depth)
 {
 	git_repository *repo = send ? f->from : f->to;
 	git_tree *tree = NULL;
@@ -1073,7 +1074,8 @@ static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
 		return 0;
 	if ((error = shallow_add(f, send ? &f->sent : &f->has_objects, id)) <= 0)
 		return error;
-	if ((error = git_tree_lookup(&tree, repo, id)) < 0 ||
+	if ((error = git_tree__check_depth(depth)) < 0 ||
+	    (error = git_tree_lookup(&tree, repo, id)) < 0 ||
 	    (send && (error = git_packbuilder_insert(f->pack, id, NULL)) < 0))
 		goto done;
 
@@ -1083,7 +1085,7 @@ static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
 
 		switch (git_tree_entry_type(entry)) {
 		case GIT_OBJECT_TREE:
-			error = shallow_tree(f, entry_id, send);
+			error = shallow_tree(f, entry_id, send, depth + 1);
 			break;
 		case GIT_OBJECT_BLOB:
 			if (!send)
@@ -1207,7 +1209,7 @@ static int shallow_insert(
 
 		if (oidset_contains(&f.has, &id)) {
 			if ((error = git_commit_lookup(&commit, repo, &id)) < 0 ||
-			    (error = shallow_tree(&f, git_commit_tree_id(commit), false)) < 0)
+			    (error = shallow_tree(&f, git_commit_tree_id(commit), false, 0)) < 0)
 				goto done;
 		} else {
 			if ((error = shallow_add(&f, &f.sent, &id)) < 0)
@@ -1230,7 +1232,7 @@ static int shallow_insert(
 		if (oidset_contains(&f.has, &f.todo.ptr[i]))
 			continue;
 		if ((error = git_commit_lookup(&commit, t->repo, &f.todo.ptr[i])) < 0 ||
-		    (error = shallow_tree(&f, git_commit_tree_id(commit), true)) < 0)
+		    (error = shallow_tree(&f, git_commit_tree_id(commit), true, 0)) < 0)
 			goto done;
 		git_commit_free(commit);
 		commit = NULL;
diff --git a/libgit2/src/libgit2/tree-cache.c b/libgit2/src/libgit2/tree-cache.c
index f3c895f4c..29758b6c6 100644
--- a/libgit2/src/libgit2/tree-cache.c
+++ b/libgit2/src/libgit2/tree-cache.c
@@ -71,17 +71,22 @@ const git_tree_cache *git_tree_cache_get(const git_tree_cache *tree, const char
 	}
 }
 
+/* Simple Git Desktop: README.md, patch 99. GIT_ITEROVER for one that is deeper than a tree is read. */
 static int read_tree_internal(
 	git_tree_cache **out,
 	const char **buffer_in,
 	const char *buffer_end,
 	git_oid_t oid_type,
-	git_pool *pool)
+	git_pool *pool,
+	size_t depth)
 {
 	git_tree_cache *tree = NULL;
 	const char *name_start, *buffer;
 	size_t oid_size = git_oid_size(oid_type);
-	int count;
+	int count, error;
+
+	if (depth > GIT_TREE_MAX_DEPTH)
+		return GIT_ITEROVER;
 
 	buffer = name_start = *buffer_in;
 
@@ -134,7 +139,9 @@ static int read_tree_internal(
 		memset(tree->children, 0x0, bufsize);
 
 		for (i = 0; i < tree->children_count; ++i) {
-			if (read_tree_internal(&tree->children[i], &buffer, buffer_end, oid_type, pool) < 0)
+			if ((error = read_tree_internal(&tree->children[i], &buffer, buffer_end, oid_type, pool, depth + 1)) == GIT_ITEROVER)
+				return error;
+			if (error < 0)
 				goto corrupted;
 		}
 	}
@@ -156,8 +163,15 @@ int git_tree_cache_read(
 	git_pool *pool)
 {
 	const char *buffer_end = buffer + buffer_size;
+	int error = read_tree_internal(tree, &buffer, buffer_end, oid_type, pool, 0);
+
+	/* (the entries of the index say the same: it is read without the extension) */
+	if (error == GIT_ITEROVER) {
+		*tree = NULL;
+		return 0;
+	}
 
-	if (read_tree_internal(tree, &buffer, buffer_end, oid_type, pool) < 0)
+	if (error < 0)
 		return -1;
 
 	if (buffer < buffer_end) {
@@ -168,12 +182,15 @@ int git_tree_cache_read(
 	return 0;
 }
 
-static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_pool *pool)
+static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_pool *pool, size_t depth)
 {
 	git_repository *repo;
 	size_t i, j, nentries, ntrees, alloc_size;
 	int error;
 
+	if ((error = git_tree__check_depth(depth)) < 0)
+		return error;
+
 	repo = git_tree_owner(tree);
 
 	git_oid_cpy(&cache->oid, git_tree_id(tree));
@@ -216,7 +233,7 @@ static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_
 		if ((error = git_tree_lookup(&subtree, repo, git_tree_entry_id(entry))) < 0)
 			return error;
 
-		error = read_tree_recursive(cache->children[j], subtree, pool);
+		error = read_tree_recursive(cache->children[j], subtree, pool, depth + 1);
 		git_tree_free(subtree);
 		cache->entry_count += cache->children[j]->entry_count;
 		j++;
@@ -236,7 +253,7 @@ int git_tree_cache_read_tree(git_tree_cache **out, const git_tree *tree, git_oid
 	if ((error = git_tree_cache_new(&cache, "", oid_type, pool)) < 0)
 		return error;
 
-	if ((error = read_tree_recursive(cache, tree, pool)) < 0)
+	if ((error = read_tree_recursive(cache, tree, pool, 0)) < 0)
 		return error;
 
 	*out = cache;
diff --git a/libgit2/src/libgit2/tree.c b/libgit2/src/libgit2/tree.c
index e1c54e602..e31f951c9 100644
--- a/libgit2/src/libgit2/tree.c
+++ b/libgit2/src/libgit2/tree.c
@@ -689,6 +689,29 @@ static int check_file_and_folder(
 	return -1;
 }
 
+/* Simple Git Desktop: README.md, patch 99. Asked before the first tree is written. */
+static int check_depth_of_paths(git_index *index)
+{
+	size_t i, depth, entries = git_index_entrycount(index);
+	const char *slash;
+
+	for (i = 0; i < entries; i++) {
+		const char *path = git_index_get_byindex(index, i)->path;
+
+		/* (a folder takes two bytes or more) */
+		if (p_strnlen(path, 2 * GIT_TREE_MAX_DEPTH) < 2 * GIT_TREE_MAX_DEPTH)
+			continue;
+
+		for (depth = 0, slash = path; (slash = strchr(slash, '/')) != NULL; slash++)
+			depth++;
+
+		if (git_tree__check_depth(depth) < 0)
+			return -1;
+	}
+
+	return 0;
+}
+
 static int write_tree(
 	git_oid *oid,
 	git_repository *repo,
@@ -816,6 +839,9 @@ int git_tree__write_index(
 		return 0;
 	}
 
+	if (check_depth_of_paths(index) < 0)
+		return -1;
+
 	/* The tree cache didn't help us; we'll have to write
 	 * out a tree. If the index is ignore_case, we must
 	 * make it case-sensitive for the duration of the tree-write
@@ -1011,6 +1037,16 @@ void git_treebuilder_free(git_treebuilder *bld)
 	git__free(bld);
 }
 
+/* Simple Git Desktop: README.md, patch 99 */
+int git_tree__check_depth(size_t depth)
+{
+	if (depth <= GIT_TREE_MAX_DEPTH)
+		return 0;
+
+	git_error_set(GIT_ERROR_TREE, "exceeded maximum allowed tree depth (%d folders)", GIT_TREE_MAX_DEPTH);
+	return -1;
+}
+
 static size_t subpath_len(const char *path)
 {
 	const char *slash_pos = strchr(path, '/');
@@ -1020,13 +1056,14 @@ static size_t subpath_len(const char *path)
 	return slash_pos - path;
 }
 
-int git_tree_entry_bypath(
-	git_tree_entry **entry_out,
+/* The entry of the first name in `path`; `is_last` says whether the path ends with it. */
+static int entry_of_first_name(
+	const git_tree_entry **out,
+	size_t *name_len,
+	bool *is_last,
 	const git_tree *root,
 	const char *path)
 {
-	int error = 0;
-	git_tree *subtree;
 	const git_tree_entry *entry;
 	size_t filename_len;
 
@@ -1047,6 +1084,10 @@ int git_tree_entry_bypath(
 		return GIT_ENOTFOUND;
 	}
 
+	*out = entry;
+	*name_len = filename_len;
+	*is_last = false;
+
 	switch (path[filename_len]) {
 	case '/':
 		/* If there are more components in the path...
@@ -1066,17 +1107,40 @@ int git_tree_entry_bypath(
 	case '\0':
 		/* If there are no more components in the path, return
 		 * this entry */
-		return git_tree_entry_dup(entry_out, entry);
+		*is_last = true;
 	}
 
-	if (git_tree_lookup(&subtree, root->object.repo, &entry->oid) < 0)
-		return -1;
+	return 0;
+}
 
-	error = git_tree_entry_bypath(
-		entry_out,
-		subtree,
-		path + filename_len + 1
-	);
+int git_tree_entry_bypath(
+	git_tree_entry **entry_out,
+	const git_tree *root,
+	const char *path)
+{
+	const git_tree *tree = root;
+	git_tree *subtree = NULL, *next;
+	const git_tree_entry *entry;
+	size_t name_len;
+	bool is_last;
+	int error;
+
+	/* Simple Git Desktop: a loop, as a path has any number of folders. README.md, patch 99 */
+	while ((error = entry_of_first_name(&entry, &name_len, &is_last, tree, path)) == 0) {
+		if (is_last) {
+			error = git_tree_entry_dup(entry_out, entry);
+			break;
+		}
+
+		if (git_tree_lookup(&next, root->object.repo, &entry->oid) < 0) {
+			error = -1;
+			break;
+		}
+
+		git_tree_free(subtree);
+		tree = subtree = next;
+		path += name_len + 1;
+	}
 
 	git_tree_free(subtree);
 	return error;
@@ -1087,7 +1151,8 @@ static int tree_walk(
 	git_treewalk_cb callback,
 	git_str *path,
 	void *payload,
-	bool preorder)
+	bool preorder,
+	size_t depth)
 {
 	int error = 0;
 	size_t i;
@@ -1110,6 +1175,9 @@ static int tree_walk(
 			git_tree *subtree;
 			size_t path_len = git_str_len(path);
 
+			if ((error = git_tree__check_depth(depth + 1)) < 0)
+				break;
+
 			error = git_tree_lookup(&subtree, tree->object.repo, &entry->oid);
 			if (error < 0)
 				break;
@@ -1121,7 +1189,7 @@ static int tree_walk(
 			if (git_str_oom(path))
 				error = -1;
 			else
-				error = tree_walk(subtree, callback, path, payload, preorder);
+				error = tree_walk(subtree, callback, path, payload, preorder, depth + 1);
 
 			git_tree_free(subtree);
 			if (error != 0)
@@ -1158,7 +1226,7 @@ int git_tree_walk(
 	}
 
 	error = tree_walk(
-		tree, callback, &root_path, payload, (mode == GIT_TREEWALK_PRE));
+		tree, callback, &root_path, payload, (mode == GIT_TREEWALK_PRE), 0);
 
 	git_str_dispose(&root_path);
 
diff --git a/libgit2/src/libgit2/tree.h b/libgit2/src/libgit2/tree.h
index 8deec6040..70ed1d1d7 100644
--- a/libgit2/src/libgit2/tree.h
+++ b/libgit2/src/libgit2/tree.h
@@ -15,6 +15,16 @@
 #include "vector.h"
 #include "pool.h"
 
+/*
+ * Simple Git Desktop: README.md, patch 99. How many folders deep a tree is read
+ * and written: a file under so many is read, one folder more is refused. It is
+ * the default of Git's core.maxTreeDepth, and `MAX_TREE_DEPTH` in sgd_core.
+ */
+#define GIT_TREE_MAX_DEPTH 2048
+
+/* Sets the error and returns -1 for a tree that lies `depth` folders deep, when that is too deep. */
+extern int git_tree__check_depth(size_t depth);
+
 struct git_tree_entry {
 	uint16_t attr;
 	uint16_t filename_len;
```

### 100. util/filebuf.c, util/filebuf.h (a long path in the index, and the reason of a write that failed)

An index entry was put together in the buffer of the file that is written, which has 8,192 bytes. A longer one ended the write, and no
reason was set: the person read "no error". The buffer now grows with the entry, and a path in an index of version 2 or 3 is as long
as it is. (Version 4 keeps libgit2's limit of 4,095 bytes for a path that is read.)

The same words came when the disk was full. A write that fails is remembered in the file, and only the last step before the rename
turned that into an error; who stopped at the first failed write, as the index, packed-refs and a file from a stream do, had none. Now
the error is set where the write fails. The system's reason ("No space left on device") is kept with it, since setting an error uses it
up, and the last step asks again.

Tests: `cargo test -p sgd_core --test native_long_paths --test native_no_space` (the second has the index, a setting, branches loose and
packed, HEAD, objects, and the app's own stage and commit: the old file stays whole, no lock is left, and the reason is said).

```diff
diff --git a/libgit2/src/util/filebuf.c b/libgit2/src/util/filebuf.c
index 77632bafb..7994e0e6a 100644
--- a/libgit2/src/util/filebuf.c
+++ b/libgit2/src/util/filebuf.c
@@ -18,12 +18,27 @@ enum buferr_t {
 	BUFERR_MEM
 };
 
-#define ENSURE_BUF_OK(buf) if ((buf)->last_error != BUFERR_OK) { return -1; }
+#define ENSURE_BUF_OK(buf) if ((buf)->last_error != BUFERR_OK) { return verify_last_error(buf); }
+
+/* Simple Git Desktop: README.md, patch 100. To be called at once, while the system still has its reason. */
+static void write_failed(git_filebuf *file)
+{
+	file->last_error = BUFERR_WRITE;
+	file->write_errno = errno;
+#ifdef GIT_WIN32
+	file->write_os_error = GetLastError();
+#endif
+}
 
 static int verify_last_error(git_filebuf *file)
 {
 	switch (file->last_error) {
 	case BUFERR_WRITE:
+		/* (whoever sets an error takes the system's reason away, and this can be asked again) */
+		errno = file->write_errno;
+#ifdef GIT_WIN32
+		SetLastError((DWORD)file->write_os_error);
+#endif
 		git_error_set(GIT_ERROR_OS, "failed to write out file");
 		return -1;
 
@@ -133,7 +148,9 @@ GIT_INLINE(int) flush_buffer(git_filebuf *file)
 {
 	int result = file->write(file, file->buffer, file->buf_pos);
 	file->buf_pos = 0;
-	return result;
+
+	/* Simple Git Desktop: README.md, patch 100. Said here, as a caller may stop at once */
+	return result < 0 ? verify_last_error(file) : 0;
 }
 
 int git_filebuf_flush(git_filebuf *file)
@@ -145,7 +162,7 @@ static int write_normal(git_filebuf *file, void *source, size_t len)
 {
 	if (len > 0) {
 		if (p_write(file->fd, (void *)source, len) < 0) {
-			file->last_error = BUFERR_WRITE;
+			write_failed(file);
 			return -1;
 		}
 
@@ -178,7 +195,7 @@ static int write_deflate(git_filebuf *file, void *source, size_t len)
 			have = file->buf_size - (size_t)zs->avail_out;
 
 			if (p_write(file->fd, file->z_buf, have) < 0) {
-				file->last_error = BUFERR_WRITE;
+				write_failed(file);
 				return -1;
 			}
 
@@ -485,7 +502,7 @@ int git_filebuf_write(git_filebuf *file, const void *buff, size_t len)
 	ENSURE_BUF_OK(file);
 
 	if (file->do_not_buffer)
-		return file->write(file, (void *)buff, len);
+		return file->write(file, (void *)buff, len) < 0 ? verify_last_error(file) : 0;
 
 	for (;;) {
 		size_t space_left = file->buf_size - file->buf_pos;
@@ -505,18 +522,48 @@ int git_filebuf_write(git_filebuf *file, const void *buff, size_t len)
 	}
 }
 
+/* Simple Git Desktop: README.md, patch 100. Room for `len` bytes in an empty buffer. */
+static int grow_buffer(git_filebuf *file, size_t len)
+{
+	unsigned char *buffer, *z_buf;
+
+	if (flush_buffer(file) < 0)
+		return -1;
+
+	len = max(len, file->buf_size * 2);
+
+	/* (the two buffers have one size) */
+	if (file->z_buf) {
+		if ((z_buf = git__realloc(file->z_buf, len)) == NULL)
+			goto on_error;
+		file->z_buf = z_buf;
+	}
+
+	if ((buffer = git__realloc(file->buffer, len)) == NULL)
+		goto on_error;
+
+	file->buffer = buffer;
+	file->buf_size = len;
+	return 0;
+
+on_error:
+	file->last_error = BUFERR_MEM;
+	return verify_last_error(file);
+}
+
 int git_filebuf_reserve(git_filebuf *file, void **buffer, size_t len)
 {
-	size_t space_left = file->buf_size - file->buf_pos;
+	size_t space_left;
 
 	*buffer = NULL;
 
 	ENSURE_BUF_OK(file);
 
-	if (len > file->buf_size) {
-		file->last_error = BUFERR_MEM;
+	/* (an entry of an index is as long as its path) */
+	if (len > file->buf_size && grow_buffer(file, len) < 0)
 		return -1;
-	}
+
+	space_left = file->buf_size - file->buf_pos;
 
 	if (space_left <= len) {
 		if (flush_buffer(file) < 0)
@@ -547,7 +594,7 @@ int git_filebuf_printf(git_filebuf *file, const char *format, ...)
 
 		if (written < 0) {
 			file->last_error = BUFERR_MEM;
-			return -1;
+			return verify_last_error(file);
 		}
 
 		len = written;
@@ -566,7 +613,7 @@ int git_filebuf_printf(git_filebuf *file, const char *format, ...)
 	if (GIT_ADD_SIZET_OVERFLOW(&alloclen, len, 1) ||
 		!(tmp_buffer = git__malloc(alloclen))) {
 		file->last_error = BUFERR_MEM;
-		return -1;
+		return verify_last_error(file);
 	}
 
 	va_start(arglist, format);
@@ -576,7 +623,7 @@ int git_filebuf_printf(git_filebuf *file, const char *format, ...)
 	if (written < 0) {
 		git__free(tmp_buffer);
 		file->last_error = BUFERR_MEM;
-		return -1;
+		return verify_last_error(file);
 	}
 
 	res = git_filebuf_write(file, tmp_buffer, len);
diff --git a/libgit2/src/util/filebuf.h b/libgit2/src/util/filebuf.h
index 2df3191eb..f745548fb 100644
--- a/libgit2/src/util/filebuf.h
+++ b/libgit2/src/util/filebuf.h
@@ -51,6 +51,9 @@ struct git_filebuf {
 	bool created_lock;
 	bool did_rename;
 	bool do_not_buffer;
+	/* Simple Git Desktop: the system's reason for a write that failed (README.md, patch 100) */
+	int write_errno;
+	unsigned long write_os_error;
 	/* Simple Git Desktop: P_FSYNC_HOW bits (README.md, patch 34) */
 	int fsync_how;
 	/*
```

### 101. util/filebuf.c, util/posix.h, util/posix.c and deps/reftable/system.c (a lock that nobody holds, on macOS)

macOS (15.8.3, APFS) can keep the old name of a file that was renamed while another program tried to create a file under that
name. When the file was a lock, `index.lock` and `index` are then one file with one link, the folder lists only `index`, creating
the lock says that it exists and removing it that it does not. It stays so, for every program: Git's `add` says "Unable to create
index.lock: File exists". Giving the file one more name and removing that one takes the name away.

`p_lock_refused_set` takes one function of the application. `git_filebuf_open` and `flock_acquire` ask it when a lock is there, with
the path of the lock; when it answers 1, they try once more, and an answer of the system that it exists is then the refusal it always
was. It may be called on any thread. Without it libgit2 does what it always did; the application sets it on macOS only.

What proves such a name, and the second name, are in `sgd_core/src/native_write/left_name.rs`.

Test: `cargo test -p sgd_core --test native_left_lock_names` (it makes such names on macOS; elsewhere there are none).

```diff
--- a/libgit2/deps/reftable/system.c
+++ b/libgit2/deps/reftable/system.c
@@ -132,6 +132,11 @@
 			goto out;
 		}
 
+		/* Simple Git Desktop: README.md, patch 101 */
+		if (p_lock_refused(flock->lock_path) &&
+		    (fd = p_open(flock->lock_path, O_WRONLY | O_EXCL | O_CREAT, 0666)) >= 0)
+			break;
+
 		now = git_time_monotonic();
 		if (now > deadline) {
 			error = REFTABLE_LOCK_ERROR;
--- a/libgit2/src/util/filebuf.c
+++ b/libgit2/src/util/filebuf.c
@@ -43,7 +43,9 @@
 
 static int lock_file(git_filebuf *file, int flags, mode_t mode)
 {
-	if (git_fs_path_exists(file->path_lock) == true) {
+	/* Simple Git Desktop: README.md, patch 101 */
+	if (git_fs_path_exists(file->path_lock) == true &&
+	    !p_lock_refused(file->path_lock)) {
 		git_error_clear(); /* actual OS error code just confuses */
 		git_error_set(GIT_ERROR_OS,
 			"failed to lock file '%s' for writing", file->path_lock);
--- a/libgit2/src/util/posix.c
+++ b/libgit2/src/util/posix.c
@@ -60,6 +60,19 @@
 	return -1;
 }
 
+/* Simple Git Desktop: README.md, patch 101 */
+static p_lock_refused_fn lock_refused_fn = NULL;
+
+void p_lock_refused_set(p_lock_refused_fn refused)
+{
+	lock_refused_fn = refused;
+}
+
+int p_lock_refused(const char *path)
+{
+	return lock_refused_fn ? lock_refused_fn(path) : 0;
+}
+
 #ifndef GIT_WIN32
 
 #ifdef NO_ADDRINFO
--- a/libgit2/src/util/posix.h
+++ b/libgit2/src/util/posix.h
@@ -189,6 +189,17 @@
 
 extern int p_made(int fd, const char *path);
 
+/*
+ * Simple Git Desktop (README.md, patch 101): asked when the lock file at
+ * `path` was refused because it exists. The function answers 1 when nobody
+ * holds it and it can be taken now, so that it is tried once more.
+ */
+typedef int (*p_lock_refused_fn)(const char *path);
+
+GIT_EXTERN(void) p_lock_refused_set(p_lock_refused_fn refused);
+
+extern int p_lock_refused(const char *path);
+
 /**
  * Platform-dependent methods
  */
```

### 102. index.c and index.h (the map of the names is made when many names are looked up)

Reading an index put every entry into a map of the names, too, besides the sorted list. Only `git_index_get_bypath` asks that
map; adding, removing and everything else search the list. Most readings of a large index are followed by a few lookups or by
none. Now the names stay in the list, and a lookup searches it by halves. When more lookups than a quarter of the number of
entries have come since the reading (`NAMES_ASKED_SHARE`), the map is made and asked from then on.

- An index that is not in the order that Git writes, or that has a name twice, gets the map at the reading, as before. One with
  names that differ in capitals only gets it when capitals stop counting. An index that was filled in another way than by
  reading a file has the map, too.
- Several threads may look names up in one index while nobody changes it, as before. The thread whose lookup is the first over
  the number makes the map. The others go on in the list until the map is whole, and nobody waits.
- When memory runs out while the map is made, it is emptied: it never holds some of the names only, and the list goes on
  giving the answers.
- A known difference: when a program changes the case setting of an index back and forth and adds names in between, a lookup can
  find another spelling than before. No caller here does that; `git_repository_index` sets it once, after the reading.

The diff below is on top of patch 104.

Measured on Linux with 100,000 files, medians in ms of two runs each, before and after in turns, on a machine that did nothing
else. "Lookups" is what one operation asks the largest index that it reads, counted with a build for that purpose:

| operation | lookups | before | after |
|---|---|---|---|
| status | none | 96.4, 97.5 | 96.6, 97.3 |
| stage one file | 9 | 98.4, 97.8 | 80.2, 79.5 |
| commit of one file | 0 | 109.6, 109.1 | 91.3, 91.5 |
| switch, one file | 24 | 169.6, 169.9 | 150.1, 149.7 |
| merge, one file | 14 | 129.6, 127.3 | 110.0, 109.9 |
| stage all, 20,000 files | 22,044 | 700, 697 | 673, 674 |
| switch, 20,000 files | 142,044 | 684, 675 | 688, 677 |

About 5 of the 18 ms of the small operations come from making the map in one go after the reading instead of entry by entry;
the rest is the map that isn't made. These runs had the share at a half. None of the operations lies between a quarter and a
half, so they do the same with a quarter.
Staging 25,001 to 50,000 files at once would lie there; that size was not run.

The share, by reading an index of 100,000 entries and then looking names up, in ms (medians of 31 rounds, the ways in turns, on
a machine with other work):

| lookups | order of the names | map at the reading | list only | share of a half | of a quarter | of an eighth |
|---|---|---|---|---|---|---|
| 12,501 | as in the index | 39.6 | 25.8 | 25.7 | 25.7 | 40.0 |
| 25,000 | as in the index | 43.8 | 29.0 | 29.0 | 29.1 | 44.0 |
| 25,001 | as in the index | 45.0 | 29.3 | 29.5 | 44.2 | 44.8 |
| 50,001 | as in the index | 51.1 | 35.4 | 50.4 | 52.1 | 51.7 |
| 12,501 | at random | 41.8 | 31.7 | 31.7 | 31.7 | 45.8 |
| 25,000 | at random | 49.0 | 42.3 | 42.3 | 42.3 | 52.4 |
| 25,001 | at random | 48.4 | 42.0 | 41.8 | 55.4 | 51.5 |
| 50,000 | at random | 57.4 | 59.4 | 59.7 | 64.8 | 61.5 |
| 50,001 | at random | 57.0 | 59.0 | 71.2 | 63.6 | 60.6 |

Up to a quarter the list is faster than the map in either order. The worst case is the first lookup over the share, which pays
for both: 7 ms more than with the map at the reading for names at random, nothing for names in the order of the index.

Against Git 2.56.1 (15 rounds in turns, twice, the same files, on a busy machine, medians in ms; Git's start takes
1.5 to 1.8 of its time):

| operation | engine | Git |
|---|---|---|
| commit of one file | 110, 111 | 141, 141 |
| stage one file | 93, 93 | 87, 90 |

What is left of staging one file, in the median round: reading the index 21, comparing it under the lock 5, the copy 7, the
file itself and the files as new as the index 7, proving the trees 20, writing the new index 26, reading it once more 5. Of
the commit: 25 for reading, 5 for comparing, 8 for the copy, 29 for the files as new as the index and the trees, 25 for
writing, 6 for comparing with the old one and the renames, 12 for the rest.

Tests: `cargo test -p sgd_core --test native_index_names`: 6,000 random indexes with lookups, adds and removes get the same
answers with the map made at the reading, never, and after a few lookups, with and without `core.ignoreCase`; eight threads look
names up while the map is made; the map comes with many lookups and not with few. A test sets the number
(`git_index__map_after`). ThreadSanitizer reports nothing for 60 rounds of eight threads, and AddressSanitizer and
UndefinedBehaviorSanitizer nothing for 20,000 random indexes at each of three numbers.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 4bf98352..5df7882e 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -37,6 +37,9 @@ static int index_apply_to_wd_diff(git_index *index, int action, const git_strarr
 /* An index file of this size is read faster with a thread for its checksum. */
 #define CHECKSUM_THREAD_FROM (256 * 1024)
 
+/* The map of the names is made when more than one lookup came for this many entries (names_are_due). */
+#define NAMES_ASKED_SHARE 4
+
 static const size_t INDEX_HEADER_SIZE = 12;
 
 static const unsigned int INDEX_VERSION_NUMBER_DEFAULT = 2;
@@ -387,8 +390,128 @@ GIT_INLINE(int) index_find(
 		out, &index->entries, index->entries_search, path, path_len, stage);
 }
 
+/*
+ * Simple Git Desktop: the map of the names is made when many are looked up, see
+ * third_party/libgit2-sys/README.md, patch 102. An index that was read keeps its
+ * entries in the sorted list only (NAMES_IN_LIST), where each name with its stage
+ * is there once. All else has the map (NAMES_IN_MAP).
+ *
+ * Several threads may look names up in one index while nobody changes it. So the
+ * thread that makes the map (the first that counts itself in `names_makers`) is the
+ * only one that touches it, and the others go on in the list until it's whole.
+ */
+enum {
+	NAMES_IN_MAP = 0,
+	NAMES_IN_LIST
+};
+
+/* After how many lookups the map is made: a test sets it. Below zero, by the number of entries; zero, at the reading. */
+int git_index__map_after = -1;
+
+/* For a test: whether the names are in the map. */
+int git_index__names_are_mapped(git_index *index)
+{
+	return git_atomic32_get(&index->names_state) == NAMES_IN_MAP;
+}
+
+/* When memory runs out the map is empty: it never holds some of the names only. */
+static int names_into_map(git_index *index, const git_vector *entries)
+{
+	git_index_entry *entry;
+	size_t i;
+	int error;
+
+	error = git_index_entrymap_resize(&index->entries_map, entries->length);
+
+	for (i = 0; !error && i < entries->length; i++) {
+		entry = git_vector_get(entries, i);
+		error = git_index_entrymap_put(&index->entries_map, entry);
+	}
+
+	if (error < 0)
+		git_index_entrymap_clear(&index->entries_map);
+
+	return error;
+}
+
+/* Whether two entries have the same stage and, as names are compared here, the same name. The list is sorted. */
+static bool names_are_doubled(const git_index *index)
+{
+	size_t i;
+
+	for (i = 1; i < index->entries.length; i++) {
+		if (index->entries._cmp(index->entries.contents[i - 1], index->entries.contents[i]) == 0)
+			return true;
+	}
+
+	return false;
+}
+
+/* The map as a reading makes it, with the entries in the order that they have in the file. */
+static int names_into_map_as_in_file(git_index *index)
+{
+	git_vector in_file = GIT_VECTOR_INIT;
+	int error;
+
+	if ((error = git_vector_dup(&in_file, &index->entries, git_index_entry_cmp)) < 0)
+		return error;
+
+	git_vector_set_sorted(&in_file, false);
+	git_vector_sort(&in_file);
+	error = names_into_map(index, &in_file);
+	git_vector_dispose(&in_file);
+	return error;
+}
+
+static bool names_are_due(git_index *index)
+{
+	int asked = git_atomic32_inc(&index->names_asked);
+
+	if (git_index__map_after >= 0)
+		return asked > git_index__map_after;
+
+	return (size_t)asked > index->entries.length / NAMES_ASKED_SHARE;
+}
+
+/* A lookup in an index that was read. It changes nothing that another lookup sees before it's done. */
+static git_index_entry *name_in_list(git_index *index, const char *path, int stage)
+{
+	size_t pos;
+
+	if (names_are_due(index) && git_atomic32_inc(&index->names_makers) == 1) {
+		if (names_into_map(index, &index->entries) == 0) {
+			git_atomic32_set(&index->names_state, NAMES_IN_MAP);
+		} else {
+			/* (out of memory: the list has every answer) */
+			git_error_clear();
+			git_atomic32_set(&index->names_asked, 0);
+			git_atomic32_set(&index->names_makers, 0);
+		}
+	}
+
+	if (index_find(&pos, index, path, 0, stage) < 0)
+		return NULL;
+
+	return git_vector_get(&index->entries, pos);
+}
+
+/* For the changes, which have the index to themselves. */
+static int name_put(git_index *index, git_index_entry *entry)
+{
+	return git_index__names_are_mapped(index) ?
+		git_index_entrymap_put(&index->entries_map, entry) : 0;
+}
+
+static void name_remove(git_index *index, git_index_entry *entry)
+{
+	if (git_index__names_are_mapped(index))
+		git_index_entrymap_remove(&index->entries_map, entry);
+}
+
 void git_index__set_ignore_case(git_index *index, bool ignore_case)
 {
+	bool before = index->entries_map.ignore_case;
+
 	index->ignore_case = ignore_case;
 	index->entries_map.ignore_case = ignore_case;
 
@@ -408,6 +531,16 @@ void git_index__set_ignore_case(git_index *index, bool ignore_case)
 		ignore_case ? git_index_entry_icmp : git_index_entry_cmp);
 	git_vector_sort(&index->entries);
 
+	/* (such an index has the map from here on, the one that the reading would have made) */
+	if (ignore_case && !git_index__names_are_mapped(index) && names_are_doubled(index)) {
+		index->entries_map.ignore_case = before;
+
+		if (names_into_map_as_in_file(index) == 0)
+			git_atomic32_set(&index->names_state, NAMES_IN_MAP);
+
+		index->entries_map.ignore_case = ignore_case;
+	}
+
 	git_vector_set_cmp(&index->reuc, ignore_case ? reuc_icmp : reuc_cmp);
 	git_vector_sort(&index->reuc);
 }
@@ -551,7 +684,7 @@ static int index_remove_entry(git_index *index, size_t pos)
 
 	if (entry != NULL) {
 		git_tree_cache_invalidate_path(index->tree, entry->path);
-		git_index_entrymap_remove(&index->entries_map, entry);
+		name_remove(index, entry);
 	}
 
 	error = git_vector_remove(&index->entries, pos);
@@ -580,6 +713,9 @@ int git_index_clear(git_index *index)
 	git_pool_clear(&index->tree_pool);
 
 	git_index_entrymap_clear(&index->entries_map);
+	git_atomic32_set(&index->names_state, NAMES_IN_MAP);
+	git_atomic32_set(&index->names_asked, 0);
+	git_atomic32_set(&index->names_makers, 0);
 
 	while (!error && index->entries.length > 0)
 		error = index_remove_entry(index, index->entries.length - 1);
@@ -1066,7 +1202,12 @@ const git_index_entry *git_index_get_bypath(
 	key.path = path;
 	GIT_INDEX_ENTRY_STAGE_SET(&key, stage);
 
-	if (git_index_entrymap_get(&value, &index->entries_map, &key) != 0) {
+	if (!git_index__names_are_mapped(index))
+		value = name_in_list(index, path, stage);
+	else if (git_index_entrymap_get(&value, &index->entries_map, &key) != 0)
+		value = NULL;
+
+	if (value == NULL) {
 		git_error_set(GIT_ERROR_INDEX, "index does not contain '%s'", path);
 		return NULL;
 	}
@@ -1290,7 +1431,7 @@ static int index_entry_dup(
  * after `before`, as in an index that is in order; none of it otherwise. See
  * third_party/libgit2-sys/README.md, patch 80.
  */
-static size_t checked_before(const char *before, const char *path)
+static size_t checked_before(bool *in_order, const char *before, const char *path)
 {
 	size_t i, folders = 0;
 
@@ -1299,7 +1440,8 @@ static size_t checked_before(const char *before, const char *path)
 			folders = i + 1;
 	}
 
-	return (unsigned char)path[i] > (unsigned char)before[i] ? folders : 0;
+	*in_order = (unsigned char)path[i] > (unsigned char)before[i];
+	return *in_order ? folders : 0;
 }
 
 /*
@@ -1312,12 +1454,13 @@ static int index_entry_dup_read(
 	git_index_entry **out,
 	git_index *index,
 	const git_index_entry *src,
-	const char *before)
+	const char *before,
+	bool *in_order)
 {
 	const char *rest = src->path;
 
 	if (before)
-		rest += checked_before(before, src->path);
+		rest += checked_before(in_order, before, src->path);
 
 	if (!git_path_is_valid(INDEX_OWNER(index), rest, 0, GIT_PATH_REJECT_INDEX_DEFAULTS)) {
 		git_error_set(GIT_ERROR_INDEX, "invalid path: '%s'", src->path);
@@ -1663,7 +1806,7 @@ static int index_insert(
 		 * check for dups, this is actually cheaper in the long run.)
 		 */
 		if ((error = git_vector_insert_sorted(&index->entries, entry, index_no_dups)) < 0 ||
-		    (error = git_index_entrymap_put(&index->entries_map, entry)) < 0)
+		    (error = name_put(index, entry)) < 0)
 			goto out;
 	}
 
@@ -1891,6 +2034,13 @@ int git_index__fill(git_index *index, const git_vector *source_entries)
 	if (!source_entries->length)
 		return 0;
 
+	/* (its names go into the map here, those that are there already too) */
+	if (!git_index__names_are_mapped(index)) {
+		if (names_into_map(index, &index->entries) < 0)
+			return -1;
+		git_atomic32_set(&index->names_state, NAMES_IN_MAP);
+	}
+
 	if (git_vector_size_hint(&index->entries, source_entries->length) < 0 ||
 	    git_index_entrymap_resize(&index->entries_map, (size_t)(source_entries->length * 1.3)) < 0)
 		return -1;
@@ -1949,7 +2099,7 @@ int git_index_remove(git_index *index, const char *path, int stage)
 	remove_key.path = path;
 	GIT_INDEX_ENTRY_STAGE_SET(&remove_key, stage);
 
-	git_index_entrymap_remove(&index->entries_map, &remove_key);
+	name_remove(index, &remove_key);
 
 	if (index_find(&position, index, path, 0, stage) < 0) {
 		git_error_set(
@@ -2835,7 +2985,8 @@ static int read_entry(
 	const void *buffer,
 	size_t buffer_size,
 	const char *last,
-	const char *before)
+	const char *before,
+	bool *in_order)
 {
 	size_t path_length, path_offset, entry_size;
 	const char *path_ptr;
@@ -2970,7 +3121,7 @@ static int read_entry(
 		return -1;
 	}
 
-	if (index_entry_dup_read(out, index, &entry, before) < 0) {
+	if (index_entry_dup_read(out, index, &entry, before, in_order) < 0) {
 		git__free(tmp_path);
 		return -1;
 	}
@@ -3145,6 +3296,8 @@ static int parse_index_with(
 	size_t checksum_size = git_hash_size(git_oid_algorithm(index->oid_type));
 	const char *last = NULL;
 	const char *before = NULL;
+	const git_index_entry *previous = NULL;
+	bool ordered = true;
 	const char *empty = "";
 
 #define seek_forward(_increase) { \
@@ -3167,15 +3320,13 @@ static int parse_index_with(
 
 	GIT_ASSERT(!index->entries.length);
 
-	if ((error = git_index_entrymap_resize(&index->entries_map, header.entry_count)) < 0)
-		return error;
-
 	/* Parse all the entries */
 	for (i = 0; i < header.entry_count && buffer_size > checksum_size; ++i) {
 		git_index_entry *entry = NULL;
 		size_t entry_size;
+		bool in_order = true;
 
-		if ((error = read_entry(&entry, &entry_size, index, checksum_size, buffer, buffer_size, last, before)) < 0) {
+		if ((error = read_entry(&entry, &entry_size, index, checksum_size, buffer, buffer_size, last, before, &in_order)) < 0) {
 			error = error == GIT_EBUFS ? -1 : index_error_invalid("invalid entry");
 			goto done;
 		}
@@ -3185,15 +3336,14 @@ static int parse_index_with(
 			goto done;
 		}
 
-		if ((error = git_index_entrymap_put(&index->entries_map, entry)) < 0) {
-			index_entry_free(entry);
-			goto done;
-		}
-		error = 0;
+		/* (the stages of one name follow each other) */
+		if (!in_order && git_index_entry_cmp(previous, entry) >= 0)
+			ordered = false;
 
 		if (index->version >= INDEX_VERSION_NUMBER_COMP)
 			last = entry->path;
 		before = entry->path;
+		previous = entry;
 
 		seek_forward(entry_size);
 	}
@@ -3239,14 +3389,31 @@ static int parse_index_with(
 
 #undef seek_forward
 
+	/* Simple Git Desktop: an index out of order has the map that it always had. */
+	if ((!ordered || git_index__map_after == 0) &&
+	    (error = names_into_map(index, &index->entries)) < 0)
+		goto done;
+
 	/* Entries are stored case-sensitively on disk, so re-sort now if
 	 * in-memory index is supposed to be case-insensitive
 	 */
 	git_vector_set_sorted(&index->entries, !index->ignore_case);
 	git_vector_sort(&index->entries);
 
+	if (ordered && git_index__map_after != 0) {
+		if (index->ignore_case && names_are_doubled(index)) {
+			if ((error = names_into_map_as_in_file(index)) < 0)
+				goto done;
+		} else {
+			git_atomic32_set(&index->names_state, NAMES_IN_LIST);
+		}
+	}
+
 	index->dirty = 0;
 done:
+	/* (what was read before the fault is found as it always was) */
+	if (error < 0 && git_index__names_are_mapped(index))
+		(void)names_into_map(index, &index->entries);
 	return error;
 }
 
@@ -3939,6 +4106,7 @@ static int git_index_read_iterator(
 
 	git_vector_swap(&new_entries, &index->entries);
 	git_index_entrymap_swap(&index->entries_map, &new_entries_map);
+	git_atomic32_set(&index->names_state, NAMES_IN_MAP);
 
 	git_vector_foreach(&remove_entries, i, entry) {
 		if (index->tree)
diff --git a/libgit2/src/libgit2/index.h b/libgit2/src/libgit2/index.h
index db3a7f73..b3086065 100644
--- a/libgit2/src/libgit2/index.h
+++ b/libgit2/src/libgit2/index.h
@@ -36,6 +36,14 @@ struct git_index {
 	git_vector entries;
 	git_index_entrymap entries_map;
 
+	/*
+	 * Simple Git Desktop: where a name is looked up, and how often one was
+	 * since the index was read (README.md, patch 102). Zero: in the map.
+	 */
+	git_atomic32 names_state;
+	git_atomic32 names_asked;
+	git_atomic32 names_makers;
+
 	git_vector deleted; /* deleted entries if readers > 0 */
 	git_atomic32 readers; /* number of active iterators */
 
```

### 104. index.c (a path that is too long for version 4 is named)

An index of version 4 writes a path as what differs from the one before, so a small file can hold very long ones, and a path of more
than 4,095 bytes is refused there. The reason was lost: whatever is wrong with an entry, the caller said "invalid entry". For this
one the reason stays, "unreasonable path length", because something helps: `git update-index --index-version 2`, as versions 2 and 3
have no such limit.

Test: `cargo test -p sgd_core --test native_long_paths`.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 6e2f3ac5..1158c4f4 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -2946,8 +2946,11 @@ static int read_entry(
 		GIT_ERROR_CHECK_ALLOC_ADD(&path_len, prefix_len, suffix_len);
 		GIT_ERROR_CHECK_ALLOC_ADD(&path_len, path_len, 1);
 
-		if (path_len > GIT_PATH_MAX)
-			return index_error_invalid("unreasonable path length");
+		/* Simple Git Desktop: README.md, patch 104. The one reason that the caller keeps */
+		if (path_len > GIT_PATH_MAX) {
+			index_error_invalid("unreasonable path length");
+			return GIT_EBUFS;
+		}
 
 		tmp_path = git__malloc(path_len);
 		GIT_ERROR_CHECK_ALLOC(tmp_path);
@@ -3173,7 +3176,7 @@ static int parse_index_with(
 		size_t entry_size;
 
 		if ((error = read_entry(&entry, &entry_size, index, checksum_size, buffer, buffer_size, last, before)) < 0) {
-			error = index_error_invalid("invalid entry");
+			error = error == GIT_EBUFS ? -1 : index_error_invalid("invalid entry");
 			goto done;
 		}
 
```

### 105. tree.c, tree-cache.c, transports/local.c (no call for each folder)

After patch 99 six functions still called themselves for each folder: the writing of the trees of an index, the walk through a
tree, the reading and writing of the trees that an index remembers, those made from a tree, and the look through the trees of a clone
that is cut off. With 2,048 folders each step costs that many times, and how much depends on the compiler: half a megabyte was enough
on Linux and on macOS, and not on Windows. Each is now a loop with a list of the folders that are open. The order is the same: what is
written, what the walk calls back for and in which order a pack is filled.

Tests: `cargo test -p sgd_core --test native_deep_folders`.

```diff
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index a997e732..d550366a 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -1062,30 +1062,61 @@ static int shallow_push(git_array_oid_t *todo, const git_oid *id)
 	return 0;
 }
 
-/* The tree and everything in it: into `has_objects`, or into the pack. */
-static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send, size_t depth)
+/* Simple Git Desktop: README.md, patch 105. A tree that is looked through. */
+struct shallow_open {
+	git_tree *tree;
+	size_t next;
+};
+
+typedef git_array_t(struct shallow_open) shallow_trees;
+
+/* Puts the tree on the list, unless it was looked through before. */
+static int shallow_open(shallow_trees *open, shallow_fetch *f, const git_oid *id, bool send)
 {
-	git_repository *repo = send ? f->from : f->to;
-	git_tree *tree = NULL;
-	size_t i, count;
+	struct shallow_open *last;
+	git_tree *tree;
 	int error;
 
 	if (send && oidset_contains(&f->has_objects, id))
 		return 0;
 	if ((error = shallow_add(f, send ? &f->sent : &f->has_objects, id)) <= 0)
 		return error;
-	if ((error = git_tree__check_depth(depth)) < 0 ||
-	    (error = git_tree_lookup(&tree, repo, id)) < 0 ||
-	    (send && (error = git_packbuilder_insert(f->pack, id, NULL)) < 0))
-		goto done;
+	if ((error = git_tree__check_depth(open->size)) < 0 ||
+	    (error = git_tree_lookup(&tree, send ? f->from : f->to, id)) < 0)
+		return error;
+
+	if ((last = git_array_alloc(*open)) == NULL) {
+		git_tree_free(tree);
+		return -1;
+	}
+	last->tree = tree;
+	last->next = 0;
+
+	return send ? git_packbuilder_insert(f->pack, id, NULL) : 0;
+}
 
-	for (i = 0, count = git_tree_entrycount(tree); i < count; i++) {
-		const git_tree_entry *entry = git_tree_entry_byindex(tree, i);
-		const git_oid *entry_id = git_tree_entry_id(entry);
+/* The tree and everything in it: into `has_objects`, or into the pack. */
+static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send)
+{
+	shallow_trees open = GIT_ARRAY_INIT;
+	struct shallow_open *at;
+	int error = shallow_open(&open, f, id, send);
+
+	while (error >= 0 && (at = git_array_last(open)) != NULL) {
+		const git_tree_entry *entry = git_tree_entry_byindex(at->tree, at->next);
+		const git_oid *entry_id;
+
+		if (!entry) {
+			git_tree_free(at->tree);
+			open.size--;
+			continue;
+		}
+		at->next++;
+		entry_id = git_tree_entry_id(entry);
 
 		switch (git_tree_entry_type(entry)) {
 		case GIT_OBJECT_TREE:
-			error = shallow_tree(f, entry_id, send, depth + 1);
+			error = shallow_open(&open, f, entry_id, send);
 			break;
 		case GIT_OBJECT_BLOB:
 			if (!send)
@@ -1098,16 +1129,12 @@ static int shallow_tree(shallow_fetch *f, const git_oid *id, bool send, size_t d
 		default: /* a submodule's commit is not here */
 			break;
 		}
-
-		if (error < 0)
-			goto done;
 	}
 
-	error = 0;
-
-done:
-	git_tree_free(tree);
-	return error;
+	while ((at = git_array_pop(open)) != NULL)
+		git_tree_free(at->tree);
+	git_array_clear(open);
+	return error < 0 ? error : 0;
 }
 
 /* The commit `id` leads to; a tag on the way is sent, too. */
@@ -1209,7 +1236,7 @@ static int shallow_insert(
 
 		if (oidset_contains(&f.has, &id)) {
 			if ((error = git_commit_lookup(&commit, repo, &id)) < 0 ||
-			    (error = shallow_tree(&f, git_commit_tree_id(commit), false, 0)) < 0)
+			    (error = shallow_tree(&f, git_commit_tree_id(commit), false)) < 0)
 				goto done;
 		} else {
 			if ((error = shallow_add(&f, &f.sent, &id)) < 0)
@@ -1232,7 +1259,7 @@ static int shallow_insert(
 		if (oidset_contains(&f.has, &f.todo.ptr[i]))
 			continue;
 		if ((error = git_commit_lookup(&commit, t->repo, &f.todo.ptr[i])) < 0 ||
-		    (error = shallow_tree(&f, git_commit_tree_id(commit), true, 0)) < 0)
+		    (error = shallow_tree(&f, git_commit_tree_id(commit), true)) < 0)
 			goto done;
 		git_commit_free(commit);
 		commit = NULL;
diff --git a/libgit2/src/libgit2/tree-cache.c b/libgit2/src/libgit2/tree-cache.c
index 29758b6c..dcdc5d57 100644
--- a/libgit2/src/libgit2/tree-cache.c
+++ b/libgit2/src/libgit2/tree-cache.c
@@ -71,22 +71,55 @@ const git_tree_cache *git_tree_cache_get(const git_tree_cache *tree, const char
 	}
 }
 
-/* Simple Git Desktop: README.md, patch 99. GIT_ITEROVER for one that is deeper than a tree is read. */
-static int read_tree_internal(
+/*
+ * Simple Git Desktop: README.md, patch 105. A folder that is open, and the next one
+ * in it. A list of them and not a call for each: how much stack a thread has differs.
+ */
+struct open_node {
+	git_tree_cache *node;
+	size_t next;
+};
+
+typedef git_array_t(struct open_node) open_nodes;
+
+static int open_node(open_nodes *open, git_tree_cache *node)
+{
+	struct open_node *last = git_array_alloc(*open);
+	GIT_ERROR_CHECK_ALLOC(last);
+
+	last->node = node;
+	last->next = 0;
+	return 0;
+}
+
+/* Where the next node goes; NULL when there is none. */
+static git_tree_cache **next_node(open_nodes *open)
+{
+	struct open_node *last;
+
+	while ((last = git_array_last(*open)) != NULL) {
+		if (last->next < last->node->children_count) {
+			last->next++;
+			return &last->node->children[last->next - 1];
+		}
+		open->size--;
+	}
+
+	return NULL;
+}
+
+/* One node, with room for those in it. */
+static int read_node(
 	git_tree_cache **out,
 	const char **buffer_in,
 	const char *buffer_end,
 	git_oid_t oid_type,
-	git_pool *pool,
-	size_t depth)
+	git_pool *pool)
 {
 	git_tree_cache *tree = NULL;
 	const char *name_start, *buffer;
 	size_t oid_size = git_oid_size(oid_type);
-	int count, error;
-
-	if (depth > GIT_TREE_MAX_DEPTH)
-		return GIT_ITEROVER;
+	int count;
 
 	buffer = name_start = *buffer_in;
 
@@ -127,9 +160,8 @@ static int read_tree_internal(
 		buffer += oid_size;
 	}
 
-	/* Parse children: */
 	if (tree->children_count > 0) {
-		size_t i, bufsize;
+		size_t bufsize;
 
 		GIT_ERROR_CHECK_ALLOC_MULTIPLY(&bufsize, tree->children_count, sizeof(git_tree_cache*));
 
@@ -137,13 +169,6 @@ static int read_tree_internal(
 		GIT_ERROR_CHECK_ALLOC(tree->children);
 
 		memset(tree->children, 0x0, bufsize);
-
-		for (i = 0; i < tree->children_count; ++i) {
-			if ((error = read_tree_internal(&tree->children[i], &buffer, buffer_end, oid_type, pool, depth + 1)) == GIT_ITEROVER)
-				return error;
-			if (error < 0)
-				goto corrupted;
-		}
 	}
 
 	*buffer_in = buffer;
@@ -155,6 +180,36 @@ static int read_tree_internal(
 	return -1;
 }
 
+/* Simple Git Desktop: README.md, patch 99. GIT_ITEROVER for one that is deeper than a tree is read. */
+static int read_nodes(
+	git_tree_cache **out,
+	const char **buffer,
+	const char *buffer_end,
+	git_oid_t oid_type,
+	git_pool *pool)
+{
+	git_tree_cache *root = NULL, **next = &root;
+	open_nodes open = GIT_ARRAY_INIT;
+	int error = 0;
+
+	do {
+		if (open.size > GIT_TREE_MAX_DEPTH) {
+			error = GIT_ITEROVER;
+			break;
+		}
+
+		if ((error = read_node(next, buffer, buffer_end, oid_type, pool)) < 0 ||
+		    (error = open_node(&open, *next)) < 0)
+			break;
+	} while ((next = next_node(&open)) != NULL);
+
+	git_array_clear(open);
+
+	if (!error)
+		*out = root;
+	return error;
+}
+
 int git_tree_cache_read(
 	git_tree_cache **tree,
 	const char *buffer,
@@ -163,7 +218,7 @@ int git_tree_cache_read(
 	git_pool *pool)
 {
 	const char *buffer_end = buffer + buffer_size;
-	int error = read_tree_internal(tree, &buffer, buffer_end, oid_type, pool, 0);
+	int error = read_nodes(tree, &buffer, buffer_end, oid_type, pool);
 
 	/* (the entries of the index say the same: it is read without the extension) */
 	if (error == GIT_ITEROVER) {
@@ -182,16 +237,28 @@ int git_tree_cache_read(
 	return 0;
 }
 
-static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_pool *pool, size_t depth)
-{
-	git_repository *repo;
-	size_t i, j, nentries, ntrees, alloc_size;
-	int error;
+/* A folder of a tree, and the node that is made of it. */
+struct open_tree {
+	git_tree_cache *cache;
+	git_tree *tree;
+	size_t next_entry, next_child;
+};
 
-	if ((error = git_tree__check_depth(depth)) < 0)
-		return error;
+typedef git_array_t(struct open_tree) open_trees;
 
-	repo = git_tree_owner(tree);
+/* `tree` belongs to the list, or is freed. */
+static int open_tree(open_trees *open, git_tree_cache *cache, git_tree *tree, git_pool *pool)
+{
+	struct open_tree *last;
+	size_t i, nentries, ntrees = 0, alloc_size;
+
+	if (git_tree__check_depth(open->size) < 0 || (last = git_array_alloc(*open)) == NULL) {
+		git_tree_free(tree);
+		return -1;
+	}
+	last->cache = cache;
+	last->tree = tree;
+	last->next_entry = last->next_child = 0;
 
 	git_oid_cpy(&cache->oid, git_tree_id(tree));
 	nentries = git_tree_entrycount(tree);
@@ -201,12 +268,8 @@ static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_
 	 * so we don't have to realloc and change the pointers for the
 	 * parents.
 	 */
-	ntrees = 0;
 	for (i = 0; i < nentries; i++) {
-		const git_tree_entry *entry;
-
-		entry = git_tree_entry_byindex(tree, i);
-		if (git_tree_entry_filemode(entry) == GIT_FILEMODE_TREE)
+		if (git_tree_entry_filemode(git_tree_entry_byindex(tree, i)) == GIT_FILEMODE_TREE)
 			ntrees++;
 	}
 
@@ -215,34 +278,58 @@ static int read_tree_recursive(git_tree_cache *cache, const git_tree *tree, git_
 	cache->children_count = ntrees;
 	cache->children = git_pool_mallocz(pool, alloc_size);
 	GIT_ERROR_CHECK_ALLOC(cache->children);
+	return 0;
+}
 
-	j = 0;
-	for (i = 0; i < nentries; i++) {
-		const git_tree_entry *entry;
-		git_tree *subtree;
+/* Simple Git Desktop: README.md, patch 105. */
+static int read_trees(git_tree_cache *cache, git_tree *root, git_pool *pool)
+{
+	git_repository *repo = git_tree_owner(root);
+	open_trees open = GIT_ARRAY_INIT;
+	struct open_tree *at;
+	const git_tree_entry *entry;
+	git_tree_cache *child;
+	git_tree *tree;
+	int error;
 
-		entry = git_tree_entry_byindex(tree, i);
-		if (git_tree_entry_filemode(entry) != GIT_FILEMODE_TREE) {
-			cache->entry_count++;
+	if ((error = git_tree_dup(&tree, root)) < 0)
+		return error;
+
+	error = open_tree(&open, cache, tree, pool);
+
+	while (!error && (at = git_array_last(open)) != NULL) {
+		if (at->next_entry == git_tree_entrycount(at->tree)) {
+			child = at->cache;
+			git_tree_free(at->tree);
+			open.size--;
+
+			if ((at = git_array_last(open)) != NULL)
+				at->cache->entry_count += child->entry_count;
 			continue;
 		}
 
-		if ((error = git_tree_cache_new(&cache->children[j], git_tree_entry_name(entry), cache->oid_type, pool)) < 0)
-			return error;
+		entry = git_tree_entry_byindex(at->tree, at->next_entry);
+		at->next_entry++;
+
+		if (git_tree_entry_filemode(entry) != GIT_FILEMODE_TREE) {
+			at->cache->entry_count++;
+			continue;
+		}
 
-		if ((error = git_tree_lookup(&subtree, repo, git_tree_entry_id(entry))) < 0)
-			return error;
+		if ((error = git_tree_cache_new(&child, git_tree_entry_name(entry), cache->oid_type, pool)) < 0)
+			break;
 
-		error = read_tree_recursive(cache->children[j], subtree, pool, depth + 1);
-		git_tree_free(subtree);
-		cache->entry_count += cache->children[j]->entry_count;
-		j++;
+		at->cache->children[at->next_child] = child;
+		at->next_child++;
 
-		if (error < 0)
-			return error;
+		if ((error = git_tree_lookup(&tree, repo, git_tree_entry_id(entry))) == 0)
+			error = open_tree(&open, child, tree, pool);
 	}
 
-	return 0;
+	while ((at = git_array_pop(open)) != NULL)
+		git_tree_free(at->tree);
+	git_array_clear(open);
+	return error;
 }
 
 int git_tree_cache_read_tree(git_tree_cache **out, const git_tree *tree, git_oid_t oid_type, git_pool *pool)
@@ -253,7 +340,7 @@ int git_tree_cache_read_tree(git_tree_cache **out, const git_tree *tree, git_oid
 	if ((error = git_tree_cache_new(&cache, "", oid_type, pool)) < 0)
 		return error;
 
-	if ((error = read_tree_recursive(cache, tree, pool, 0)) < 0)
+	if ((error = read_trees(cache, (git_tree *)tree, pool)) < 0)
 		return error;
 
 	*out = cache;
@@ -283,22 +370,27 @@ int git_tree_cache_new(git_tree_cache **out, const char *name, git_oid_t oid_typ
 	return 0;
 }
 
-static void write_tree(git_str *out, git_tree_cache *tree)
+static void write_node(git_str *out, const git_tree_cache *tree)
 {
-	size_t i;
-
 	git_str_printf(out, "%s%c%"PRIdZ" %"PRIuZ"\n", tree->name, 0, tree->entry_count, tree->children_count);
 
 	if (tree->entry_count != -1)
 		git_str_put(out, (char *)&tree->oid.id, git_oid_size(tree->oid_type));
-
-	for (i = 0; i < tree->children_count; i++)
-		write_tree(out, tree->children[i]);
 }
 
 int git_tree_cache_write(git_str *out, git_tree_cache *tree)
 {
-	write_tree(out, tree);
+	/* Simple Git Desktop: README.md, patch 105 */
+	open_nodes open = GIT_ARRAY_INIT;
+	git_tree_cache **next = &tree;
+	int error;
+
+	do {
+		write_node(out, *next);
+		error = open_node(&open, *next);
+	} while (!error && (next = next_node(&open)) != NULL);
+
+	git_array_clear(open);
 
-	return git_str_oom(out) ? -1 : 0;
+	return error < 0 || git_str_oom(out) ? -1 : 0;
 }
diff --git a/libgit2/src/libgit2/tree.c b/libgit2/src/libgit2/tree.c
index e31f951c..466a7017 100644
--- a/libgit2/src/libgit2/tree.c
+++ b/libgit2/src/libgit2/tree.c
@@ -712,108 +712,124 @@ static int check_depth_of_paths(git_index *index)
 	return 0;
 }
 
-static int write_tree(
-	git_oid *oid,
-	git_repository *repo,
-	git_index *index,
-	const char *dirname,
-	size_t start,
-	git_str *shared_buf)
+/* Simple Git Desktop: README.md, patch 105. A folder whose tree is being made. */
+struct open_folder {
+	git_treebuilder *bld;
+	char *name; /* from the root, without a slash at the end */
+};
+
+typedef git_array_t(struct open_folder) open_folders;
+
+/* `name` belongs to the list, or is freed. */
+static int open_folder(open_folders *open, git_repository *repo, char *name)
 {
-	git_treebuilder *bld = NULL;
-	size_t i, entries = git_index_entrycount(index);
-	int error;
-	size_t dirname_len = strlen(dirname);
-	const git_tree_cache *cache;
+	struct open_folder *last;
+	git_treebuilder *bld;
 
-	cache = git_tree_cache_get(index->tree, dirname);
-	if (cache != NULL && cache->entry_count >= 0){
-		git_oid_cpy(oid, &cache->oid);
-		return (int)find_next_dir(dirname, index, start);
+	if (!name || git_treebuilder_new(&bld, repo, NULL) < 0) {
+		git__free(name);
+		return -1;
 	}
 
-	if ((error = git_treebuilder_new(&bld, repo, NULL)) < 0 || bld == NULL)
+	if ((last = git_array_alloc(*open)) == NULL) {
+		git_treebuilder_free(bld);
+		git__free(name);
 		return -1;
+	}
 
-	/*
-	 * This loop is unfortunate, but necessary. The index doesn't have
-	 * any directories, so we need to handle that manually, and we
-	 * need to keep track of the current position.
-	 */
-	for (i = start; i < entries; ++i) {
-		const git_index_entry *entry = git_index_get_byindex(index, i);
+	last->bld = bld;
+	last->name = name;
+	return 0;
+}
+
+static int add_to_folder(struct open_folder *folder, const char *name, const git_oid *id, git_filemode_t mode)
+{
+	return check_file_and_folder(folder->bld, folder->name, name) < 0 ? -1 :
+		append_entry(folder->bld, name, id, mode, true);
+}
+
+/* The tree of `path` goes into the folder that it is in, by the last part of its name. */
+static int add_subtree(struct open_folder *folder, const char *path, const git_oid *id)
+{
+	const char *last_comp = strrchr(path, '/');
+
+	return add_to_folder(folder, last_comp ? last_comp + 1 : path, id, S_IFDIR);
+}
+
+/*
+ * The index doesn't have any directories, so the list has the folders that the
+ * entry at `i` is in, as far as they are open.
+ */
+static int write_tree(git_oid *oid, git_repository *repo, git_index *index, git_str *shared_buf)
+{
+	open_folders open = GIT_ARRAY_INIT;
+	struct open_folder *at;
+	size_t i = 0, entries = git_index_entrycount(index);
+	int error = open_folder(&open, repo, git__strdup(""));
+
+	while (!error && (at = git_array_last(open)) != NULL) {
+		const git_index_entry *entry = i < entries ? git_index_get_byindex(index, i) : NULL;
+		size_t name_len = strlen(at->name);
 		const char *filename, *next_slash;
 
-	/*
-	 * If we've left our (sub)tree, exit the loop and return. The
-	 * first check is an early out (and security for the
-	 * third). The second check is a simple prefix comparison. The
-	 * third check catches situations where there is a directory
-	 * win32/sys and a file win32mmap.c. Without it, the following
-	 * code believes there is a file win32/mmap.c
-	 */
-		if (strlen(entry->path) < dirname_len ||
-		    memcmp(entry->path, dirname, dirname_len) ||
-		    (dirname_len > 0 && entry->path[dirname_len] != '/')) {
-			break;
+		/*
+		 * If we've left this folder, its tree is complete. The length is
+		 * looked at first, for the other two; the slash tells the folder
+		 * win32 from a file win32mmap.c.
+		 */
+		if (!entry || strlen(entry->path) < name_len ||
+		    memcmp(entry->path, at->name, name_len) ||
+		    (name_len > 0 && entry->path[name_len] != '/')) {
+			struct open_folder done = *at;
+			git_oid id;
+
+			open.size--;
+			error = git_treebuilder__write_with_buffer(&id, done.bld, shared_buf);
+
+			if (!error && (at = git_array_last(open)) != NULL)
+				error = add_subtree(at, done.name, &id);
+			else if (!error)
+				git_oid_cpy(oid, &id);
+
+			git_treebuilder_free(done.bld);
+			git__free(done.name);
+			continue;
 		}
 
-		filename = entry->path + dirname_len;
+		filename = entry->path + name_len;
 		if (*filename == '/')
 			filename++;
-		next_slash = strchr(filename, '/');
-		if (next_slash) {
-			git_oid sub_oid;
-			int written;
-			char *subdir, *last_comp;
-
-			subdir = git__strndup(entry->path, next_slash - entry->path);
-			GIT_ERROR_CHECK_ALLOC(subdir);
-
-			/* Write out the subtree */
-			written = write_tree(&sub_oid, repo, index, subdir, i, shared_buf);
-			if (written < 0) {
-				git__free(subdir);
-				goto on_error;
-			} else {
-				i = written - 1; /* -1 because of the loop increment */
+
+		if ((next_slash = strchr(filename, '/')) != NULL) {
+			char *subdir = git__strndup(entry->path, next_slash - entry->path);
+			const git_tree_cache *cache;
+
+			if (!subdir) {
+				error = -1;
+				break;
 			}
 
-			/*
-			 * We need to figure out what we want toinsert
-			 * into this tree. If we're traversing
-			 * deps/zlib/, then we only want to write
-			 * 'zlib' into the tree.
-			 */
-			last_comp = strrchr(subdir, '/');
-			if (last_comp) {
-				last_comp++; /* Get rid of the '/' */
-			} else {
-				last_comp = subdir;
+			cache = git_tree_cache_get(index->tree, subdir);
+			if (cache == NULL || cache->entry_count < 0) {
+				error = open_folder(&open, repo, subdir);
+				continue;
 			}
 
-			if ((error = check_file_and_folder(bld, dirname, last_comp)) == 0)
-				error = append_entry(bld, last_comp, &sub_oid, S_IFDIR, true);
+			i = find_next_dir(subdir, index, i);
+			error = add_subtree(at, subdir, &cache->oid);
 			git__free(subdir);
-			if (error < 0)
-				goto on_error;
 		} else {
-			if ((error = check_file_and_folder(bld, dirname, filename)) == 0)
-				error = append_entry(bld, filename, &entry->id, entry->mode, true);
-			if (error < 0)
-				goto on_error;
+			error = add_to_folder(at, filename, &entry->id, entry->mode);
+			i++;
 		}
 	}
 
-	if (git_treebuilder__write_with_buffer(oid, bld, shared_buf) < 0)
-		goto on_error;
-
-	git_treebuilder_free(bld);
-	return (int)i;
-
-on_error:
-	git_treebuilder_free(bld);
-	return -1;
+	while ((at = git_array_pop(open)) != NULL) {
+		git_treebuilder_free(at->bld);
+		git__free(at->name);
+	}
+	git_array_clear(open);
+	return error < 0 ? -1 : 0;
 }
 
 int git_tree__write_index(
@@ -852,7 +868,7 @@ int git_tree__write_index(
 		git_index__set_ignore_case(index, false);
 	}
 
-	ret = write_tree(oid, repo, index, "", 0, &shared_buf);
+	ret = write_tree(oid, repo, index, &shared_buf);
 	git_str_dispose(&shared_buf);
 
 	if (old_ignore_case)
@@ -1146,68 +1162,100 @@ int git_tree_entry_bypath(
 	return error;
 }
 
+/* Simple Git Desktop: README.md, patch 105. A tree that the walk is in. */
+struct walked_tree {
+	const git_tree *tree;
+	size_t next;
+	size_t path_len; /* of the folder that it is in */
+};
+
+static int walk_callback(git_treewalk_cb callback, const git_str *path, const git_tree_entry *entry, void *payload)
+{
+	int error = callback(path->ptr, entry, payload);
+
+	/* negative value stops iteration */
+	return error < 0 ? git_error_set_after_callback_function(error, "git_tree_walk") : error;
+}
+
 static int tree_walk(
-	const git_tree *tree,
+	const git_tree *root,
 	git_treewalk_cb callback,
 	git_str *path,
 	void *payload,
-	bool preorder,
-	size_t depth)
+	bool preorder)
 {
-	int error = 0;
-	size_t i;
+	git_array_t(struct walked_tree) open = GIT_ARRAY_INIT;
+	struct walked_tree *at;
 	const git_tree_entry *entry;
+	git_tree *subtree;
+	int error = 0;
 
-	git_array_foreach(tree->entries, i, entry) {
-		if (preorder) {
-			error = callback(path->ptr, entry, payload);
-			if (error < 0) { /* negative value stops iteration */
-				git_error_set_after_callback_function(error, "git_tree_walk");
-				break;
-			}
-			if (error > 0) { /* positive value skips this entry */
-				error = 0;
-				continue;
-			}
-		}
-
-		if (git_tree_entry__is_tree(entry)) {
-			git_tree *subtree;
-			size_t path_len = git_str_len(path);
+	if ((at = git_array_alloc(open)) == NULL)
+		return -1;
+	at->tree = root;
+	at->next = at->path_len = 0;
 
-			if ((error = git_tree__check_depth(depth + 1)) < 0)
+	while ((at = git_array_last(open)) != NULL) {
+		if (at->next == at->tree->entries.size) {
+			if (open.size == 1)
 				break;
 
-			error = git_tree_lookup(&subtree, tree->object.repo, &entry->oid);
-			if (error < 0)
-				break;
+			/* (the entry that it was opened for is the one before the next) */
+			git_tree_free((git_tree *)at->tree);
+			git_str_truncate(path, at->path_len);
+			open.size--;
+			at = git_array_last(open);
+			entry = git_array_get(at->tree->entries, at->next - 1);
+		} else {
+			entry = git_array_get(at->tree->entries, at->next);
+			at->next++;
+
+			if (preorder) {
+				if ((error = walk_callback(callback, path, entry, payload)) < 0)
+					break;
+				if (error > 0) { /* positive value skips this entry */
+					error = 0;
+					continue;
+				}
+			}
 
-			/* append the next entry to the path */
-			git_str_puts(path, entry->filename);
-			git_str_putc(path, '/');
+			if (git_tree_entry__is_tree(entry)) {
+				size_t path_len = git_str_len(path);
 
-			if (git_str_oom(path))
-				error = -1;
-			else
-				error = tree_walk(subtree, callback, path, payload, preorder, depth + 1);
+				if ((error = git_tree__check_depth(open.size)) < 0 ||
+				    (error = git_tree_lookup(&subtree, root->object.repo, &entry->oid)) < 0)
+					break;
 
-			git_tree_free(subtree);
-			if (error != 0)
-				break;
+				/* append the next entry to the path */
+				git_str_puts(path, entry->filename);
+				git_str_putc(path, '/');
+
+				if (git_str_oom(path) || (at = git_array_alloc(open)) == NULL) {
+					git_tree_free(subtree);
+					error = -1;
+					break;
+				}
 
-			git_str_truncate(path, path_len);
+				at->tree = subtree;
+				at->next = 0;
+				at->path_len = path_len;
+				continue;
+			}
 		}
 
 		if (!preorder) {
-			error = callback(path->ptr, entry, payload);
-			if (error < 0) { /* negative value stops iteration */
-				git_error_set_after_callback_function(error, "git_tree_walk");
+			if ((error = walk_callback(callback, path, entry, payload)) < 0)
 				break;
-			}
 			error = 0;
 		}
 	}
 
+	/* (the first is the caller's) */
+	while (open.size > 1) {
+		at = git_array_pop(open);
+		git_tree_free((git_tree *)at->tree);
+	}
+	git_array_clear(open);
 	return error;
 }
 
@@ -1226,7 +1274,7 @@ int git_tree_walk(
 	}
 
 	error = tree_walk(
-		tree, callback, &root_path, payload, (mode == GIT_TREEWALK_PRE), 0);
+		tree, callback, &root_path, payload, (mode == GIT_TREEWALK_PRE));
 
 	git_str_dispose(&root_path);
 
```

### 106. util/filebuf.c (what is appended to is read without a large piece of the stack)

A file that is appended to through a lock file is copied into that first, and the 64 KB for the copy were on the stack. Not every file
is opened in this way, but a compiler can give each of them that frame, and a thread can have half a megabyte or one. The copy is a
function of its own with its buffer on the heap, asked for only when there is something to copy. Without memory for it the call fails
like for any other.

When the copy failed, the lock file stayed, and every later write was refused because of it. It goes now.

Tests: `cargo test -p sgd_core --test native_append`: what was there comes first, at lengths around that of the buffer; no memory for
the buffer; a file that can't be read, where the lock file stayed before.

```diff
diff --git a/libgit2/src/util/filebuf.c b/libgit2/src/util/filebuf.c
index 1fc4a0ac..3b79a761 100644
--- a/libgit2/src/util/filebuf.c
+++ b/libgit2/src/util/filebuf.c
@@ -56,6 +56,50 @@ static int verify_last_error(git_filebuf *file)
 	}
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 106. What is appended to comes first. The
+ * buffer isn't on the stack, where it took 64 KB of each thread that locks a file.
+ */
+static int copy_original(git_filebuf *file)
+{
+	git_file source;
+	char *buffer;
+	ssize_t read_bytes;
+	int error = 0;
+
+	if ((buffer = git__malloc(GIT_BUFSIZE_FILEIO)) == NULL)
+		return -1;
+
+	source = p_open(file->path_original, O_RDONLY);
+	if (source < 0) {
+		git_error_set(GIT_ERROR_OS,
+			"failed to open file '%s' for reading",
+			file->path_original);
+		git__free(buffer);
+		return -1;
+	}
+
+	while ((read_bytes = p_read(source, buffer, GIT_BUFSIZE_FILEIO)) > 0) {
+		if ((error = p_write(file->fd, buffer, read_bytes)) < 0)
+			break;
+		if (file->compute_digest)
+			git_hash_update(&file->digest, buffer, read_bytes);
+	}
+
+	p_close(source);
+	git__free(buffer);
+
+	if (read_bytes < 0) {
+		git_error_set(GIT_ERROR_OS, "failed to read file '%s'", file->path_original);
+		return -1;
+	} else if (error < 0) {
+		git_error_set(GIT_ERROR_OS, "failed to write file '%s'", file->path_lock);
+		return -1;
+	}
+
+	return 0;
+}
+
 static int lock_file(git_filebuf *file, int flags, mode_t mode)
 {
 	/* Simple Git Desktop: README.md, patch 101 */
@@ -79,38 +123,10 @@ static int lock_file(git_filebuf *file, int flags, mode_t mode)
 		return file->fd;
 
 	file->fd_is_open = true;
+	file->created_lock = true; /* (it goes when the rest fails) */
 
-	if ((flags & GIT_FILEBUF_APPEND) && git_fs_path_exists(file->path_original) == true) {
-		git_file source;
-		char buffer[GIT_BUFSIZE_FILEIO];
-		ssize_t read_bytes;
-		int error = 0;
-
-		source = p_open(file->path_original, O_RDONLY);
-		if (source < 0) {
-			git_error_set(GIT_ERROR_OS,
-				"failed to open file '%s' for reading",
-				file->path_original);
-			return -1;
-		}
-
-		while ((read_bytes = p_read(source, buffer, sizeof(buffer))) > 0) {
-			if ((error = p_write(file->fd, buffer, read_bytes)) < 0)
-				break;
-			if (file->compute_digest)
-				git_hash_update(&file->digest, buffer, read_bytes);
-		}
-
-		p_close(source);
-
-		if (read_bytes < 0) {
-			git_error_set(GIT_ERROR_OS, "failed to read file '%s'", file->path_original);
-			return -1;
-		} else if (error < 0) {
-			git_error_set(GIT_ERROR_OS, "failed to write file '%s'", file->path_lock);
-			return -1;
-		}
-	}
+	if ((flags & GIT_FILEBUF_APPEND) && git_fs_path_exists(file->path_original) == true)
+		return copy_original(file);
 
 	return 0;
 }
@@ -400,7 +416,6 @@ int git_filebuf_open_withsize(git_filebuf *file, const char *path, int flags, mo
 		if ((error = lock_file(file, flags, mode)) < 0)
 			goto cleanup;
 
-		file->created_lock = true;
 		file->plain_rename = true;
 	}
 
```

### 107. util/sortedcache.c, libgit2/refdb_fs.c and index.c (a file that could not be read is read again)

libgit2 looks at the time and the size of `packed-refs`, and notes them, before it reads the file. When the reading then failed (on
Windows another program holds the file), the first question got an error; the next one to the same open repository found the time
and the size it had noted, took the file for read, and listed the references without the packed ones. That stayed so until the file
changed again. Meanwhile a branch could be made over a packed one or in the place of its folder, and `git_refdb_compress`, which
this app does not call, wrote `packed-refs` without what it had held.

After a failure the note is taken back, so the next question reads the file or fails as the first did. That holds for a file that was
cut while it was read or could not be understood, too, and for an index whose entries were thrown away for a file that is none: when
the file came back as it was, the index stayed empty. On Windows the copy of `packed-refs` in which single names are looked up is
thrown away when it could not be filled.

Test: `cargo test -p sgd_core --test native_read_again`; on Windows `native_held_references`.

```diff
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -731,6 +731,13 @@ int git_index_read(git_index *index, int force)
 	if (!error) {
 		git_futils_filestamp_set(&index->stamp, &stamp);
 		index->dirty = 0;
+	} else {
+		/*
+		 * Simple Git Desktop: README.md, patch 107. The entries are gone, so
+		 * the file they came from has to be read again too. (Zeros are what
+		 * a file without a checksum has.)
+		 */
+		memset(index->checksum, 0xff, sizeof(index->checksum));
 	}
 
 	git_str_dispose(&buffer);
--- a/libgit2/src/libgit2/refdb_fs.c
+++ b/libgit2/src/libgit2/refdb_fs.c
@@ -229,6 +229,8 @@ parse_failed:
 	git_error_set(GIT_ERROR_REFERENCE, "corrupted packed references file");
 
 	GIT_UNUSED(git_sortedcache_clear(backend->refcache, false));
+	/* Simple Git Desktop: README.md, patch 107 */
+	git_futils_filestamp_set(&backend->refcache->stamp, NULL);
 	git_sortedcache_wunlock(backend->refcache);
 	git_str_dispose(&packedrefs);
 
@@ -683,6 +685,8 @@ static int packed_map_check(refdb_fs_backend *backend)
 #endif
 	p_close(fd);
 	if (error < 0) {
+		/* Simple Git Desktop: README.md, patch 107 */
+		packed_map_free(backend);
 		git_mutex_unlock(&backend->prlock);
 		return error;
 	}
--- a/libgit2/src/util/sortedcache.c
+++ b/libgit2/src/util/sortedcache.c
@@ -241,6 +241,13 @@ int git_sortedcache_lockandload(git_sortedcache *sc, git_str *buf)
 	return 1; /* return 1 -> file needs reload and was successfully loaded */
 
 unlock:
+	/*
+	 * Simple Git Desktop: README.md, patch 107. The stamp is that of a
+	 * file that was not read.
+	 */
+	if (error < 0)
+		git_futils_filestamp_set(&sc->stamp, NULL);
+
 	git_sortedcache_wunlock(sc);
 	return error;
 }
```

### 108. cache.c (no memory to keep an object that was read)

The cache of a repository first has an object as it was read, and then the parsed one in its place. When there was no memory for that,
the caller was given the first where it had asked for the second. It is given the parsed one now, which is not kept: the object is
read again the next time.

Test: `cargo test -p sgd_core --test native_object_cache`.

```diff
diff --git a/libgit2/src/libgit2/cache.c b/libgit2/src/libgit2/cache.c
index 475ce9ba2..725a640e0 100644
--- a/libgit2/src/libgit2/cache.c
+++ b/libgit2/src/libgit2/cache.c
@@ -195,11 +195,8 @@ static void *cache_store(git_cache *cache, git_cached_obj *entry)
 			if (git_cache_oidmap_put(&cache->map, &entry->oid, entry) == 0) {
 				git_cached_obj_decref(stored_entry);
 				git_cached_obj_incref(entry);
-			} else {
-				git_cached_obj_decref(entry);
-				git_cached_obj_incref(stored_entry);
-				entry = stored_entry;
 			}
+			/* Simple Git Desktop: README.md, patch 108. Else the caller has it, and it is not kept. */
 		} else {
 			/* NO OP */
 		}
```

### 111. index.c (when memory runs out, an add leaves the index as it was)

An entry that is added can push others out: a file in the place of a folder, or the files of a folder in the place of a file. The
memory for the longer list, for the map of the names, and, while somebody goes through the entries, for the list of those that are
freed later, is asked for before the first of them is removed. After that no step of the insertion needs memory. The list grows by
the same share as before, and the map as it does by itself.

This is about the insertion of one entry. A call that adds several (the three sides of a conflict, a folder) can stop between two of
them, and an add that also takes a conflict of the same name away can stop before that is done; the index is valid then.

Test: `cargo test -p sgd_core --test native_index_names`, which refuses each piece of memory in turn. The diff is on top of patches
102, 104 and 107.

```diff
diff --git a/libgit2/src/libgit2/index.c b/libgit2/src/libgit2/index.c
index 2af27c97..89544110 100644
--- a/libgit2/src/libgit2/index.c
+++ b/libgit2/src/libgit2/index.c
@@ -1723,6 +1723,46 @@ static void index_existing_and_best(
 	}
 }
 
+/*
+ * Simple Git Desktop: README.md, patch 111. Asks for the memory that an entry
+ * and the removal of those it pushes out need, before anything is changed.
+ * Afterwards the insertion can't fail for want of it.
+ */
+static int room_for_insert(
+	git_index *index,
+	git_index_entry *entry,
+	size_t position,
+	bool is_new,
+	int replace)
+{
+	git_vector *entries = &index->entries;
+	git_index_entrymap *map = &index->entries_map;
+
+	/* (what is removed while somebody reads is kept until later) */
+	if (replace && git_atomic32_get(&index->readers) > 0 &&
+	    check_file_directory_collision(index, entry, position, 0) < 0) {
+		git_error_clear();
+
+		if (git_vector_size_hint(&index->deleted,
+				index->deleted.length + entries->length) < 0)
+			return -1;
+	}
+
+	if (!is_new)
+		return 0;
+
+	if (entries->length >= entries->_alloc_size &&
+	    git_vector_size_hint(entries, entries->length + entries->length / 2 + 8) < 0)
+		return -1;
+
+	/* (as the map would do it itself: anew without the removed ones, or larger) */
+	if (git_index__names_are_mapped(index) && map->n_occupied >= map->upper_bound)
+		return git_index_entrymap_resize(map,
+			(size_t)map->n_buckets + (map->n_buckets > (map->size << 1) ? -1 : 1));
+
+	return 0;
+}
+
 /* index_insert takes ownership of the new entry - if it can't insert
  * it, then it will return an error **and also free the entry**.  When
  * it replaces an existing entry, it will update the entry_ptr with the
@@ -1788,6 +1828,10 @@ static int index_insert(
 		}
 	}
 
+	/* Simple Git Desktop: README.md, patch 111 */
+	if ((error = room_for_insert(index, entry, position, !existing, replace)) < 0)
+		goto out;
+
 	/* Look for tree / blob name collisions, removing conflicts if requested */
 	if ((error = check_file_directory_collision(index, entry, position, replace)) < 0)
 		goto out;
```

### 113. odb.c (an object that is written makes nobody look for new packs)

Before `git_odb_write` stores an object it looks whether the object is there already, and gives its file a new time then. When it
was not there, all packs were looked for again, which means that the folder of the packs was listed, and then the object was looked
up once more. For an object that is new, the usual case, that is work for nothing, once for each object of a commit, a merge or a
stage. Now the object is looked for where libgit2 knows of it. When it is only in a pack that another program made since then, it is
stored a second time, which Git allows: both copies are the same, and the next `git gc` keeps one. The copy that was just written is
also the one that nothing clears away soon. During a commit of seven new objects with Git 2.56.1 each of its processes lists the
folder once.

Only this look has changed. Reading an object, and asking whether one is there, still look for new packs when they do not find it,
and so does the end of a stream (`git_odb_stream_finalize_write`).

Test: `cargo test -p sgd_core --test native_object_cache` (`an_object_that_a_new_pack_has_is_stored_a_second_time`, also with
borrowed objects, fails without this change; `an_object_that_is_there_already_is_made_young_again` holds what stays).

```diff
diff --git a/libgit2/src/libgit2/odb.c b/libgit2/src/libgit2/odb.c
index d42e44bf..cf8fba68 100644
--- a/libgit2/src/libgit2/odb.c
+++ b/libgit2/src/libgit2/odb.c
@@ -1593,7 +1593,8 @@ int git_odb_write(
 	if (git_oid_is_zero(oid))
 		return error_null_oid(GIT_EINVALID, "cannot write object");
 
-	if (git_odb__freshen(db, oid))
+	/* Simple Git Desktop: README.md, patch 113. No look for new packs. */
+	if (odb_freshen_1(db, oid, false))
 		return 0;
 
 	if ((error = git_mutex_lock(&db->lock)) < 0) {
```

### 114. config_file.c, config_snapshot.c, config_list.c and config_list.h (a pass over the settings copies nothing)

Each pass over the settings (`git_config_iterator_new` and all that use it) copied the whole list first, and a snapshot made two
copies: that of the pass, and its own from it. With thousands of `[branch]` sections these copies were the largest part of a switch
and of a commit. Now the pass holds the list, and a snapshot holds the list of the pass.

That is right as long as nobody changes a list that others can see. All places that change one (`git_config_list_append`,
`git_config_list_add_string`, `git_config_list_dup_entry`), and whose list it is there:

- `config_file.c`, `read_on_variable` and `config_condition_undecided`: only in `config_file_read` and `config_file_read_buffer`. These
  fill the list of a file that is being opened and that no configuration has yet (`config_file_open`), a new one
  (`config_file_refresh`, `config_file_refresh_from_buffer`), or one that is thrown away (`config_hasconfig_scan`). A new one takes the
  place of the old one in `config_file_set_entries`, under the lock; from then on nobody adds to it. A write and a deletion change
  the file and make a new list from it.
- `config_mem.c`, `parse_config` and `parse_values`: into the list that the backend keeps, when it is opened. Its pass still makes a copy,
  which nobody else has, and a snapshot holds that copy.
- `config_snapshot.c`: a source whose passes are not libgit2's own is still copied, into a new list.
- `config_list.c`: `git_config_list_dup`, into a new list.
- `config.c` changes none.

A list has a reference count, which is atomic as before. A pass, a snapshot and each entry that was handed out hold the list, so it stays
when the file is read again, when something is set or deleted, and when the handle is freed. What a pass and a snapshot show is what they
showed as copies. A failed copy for want of memory was reported as a success
without a list; for a file there is no copy any more.

Test: `cargo test -p sgd_core --test native_settings_shared`.

```diff
--- a/libgit2/src/libgit2/config_file.c
+++ b/libgit2/src/libgit2/config_file.c
@@ -393,19 +393,20 @@ static int config_file_iterator(
 	struct git_config_backend *backend)
 {
 	config_file_backend *b = GIT_CONTAINER_OF(backend, config_file_backend, parent);
-	git_config_list *dupped = NULL, *config_list = NULL;
+	git_config_list *config_list = NULL;
 	int error;
 
 	if ((error = config_file_refresh(backend)) < 0 ||
 	    (error = config_file_take_list(&config_list, b)) < 0 ||
-	    (error = git_config_list_dup(&dupped, config_list)) < 0 ||
-	    (error = git_config_list_iterator_new(iter, dupped)) < 0)
+	    (error = git_config_list_iterator_new(iter, config_list)) < 0)
 		goto out;
 
 out:
-	/* Let iterator delete duplicated config_list when it's done */
+	/*
+	 * Simple Git Desktop: README.md, patch 114. The iterator holds the
+	 * list itself: once it is the backend's, nobody changes it.
+	 */
 	git_config_list_free(config_list);
-	git_config_list_free(dupped);
 	return error;
 }
 
--- a/libgit2/src/libgit2/config_list.c
+++ b/libgit2/src/libgit2/config_list.c
@@ -261,6 +261,13 @@ int git_config_list_iterator_new(git_config_iterator **out, git_config_list *con
 	return 0;
 }
 
+/* Simple Git Desktop: README.md, patch 114 */
+git_config_list *git_config_list_of_iterator(git_config_iterator *iter)
+{
+	return iter->next == config_iterator_next ?
+		((config_list_iterator *) iter)->list : NULL;
+}
+
 /* release the map containing the entry as an equivalent to freeing it */
 void git_config_list_entry_free(git_config_backend_entry *e)
 {
--- a/libgit2/src/libgit2/config_list.h
+++ b/libgit2/src/libgit2/config_list.h
@@ -26,7 +26,13 @@ void git_config_list_free(git_config_list *list);
 int git_config_list_append(git_config_list *list, git_config_list_entry *entry);
 int git_config_list_get(git_config_list_entry **out, git_config_list *list, const char *key);
 int git_config_list_get_unique(git_config_list_entry **out, git_config_list *list, const char *key);
+/*
+ * Simple Git Desktop: README.md, patch 114. The iterator holds `list` and does
+ * not copy it: nobody may change the list from here on.
+ */
 int git_config_list_iterator_new(git_config_iterator **out, git_config_list *list);
+/* The list of such an iterator, which keeps its reference; NULL for any other. */
+git_config_list *git_config_list_of_iterator(git_config_iterator *iter);
 const char *git_config_list_add_string(git_config_list *list, const char *str);
 
 void git_config_list_entry_free(git_config_backend_entry *entry);
--- a/libgit2/src/libgit2/config_snapshot.c
+++ b/libgit2/src/libgit2/config_snapshot.c
@@ -28,17 +28,9 @@ static int config_snapshot_iterator(
 	struct git_config_backend *backend)
 {
 	config_snapshot_backend *b = GIT_CONTAINER_OF(backend, config_snapshot_backend, parent);
-	git_config_list *config_list = NULL;
-	int error;
-
-	if ((error = git_config_list_dup(&config_list, b->config_list)) < 0 ||
-	    (error = git_config_list_iterator_new(iter, config_list)) < 0)
-		goto out;
 
-out:
-	/* Let iterator delete duplicated config_list when it's done */
-	git_config_list_free(config_list);
-	return error;
+	/* Simple Git Desktop: README.md, patch 114. The list of a snapshot never changes. */
+	return git_config_list_iterator_new(iter, b->config_list);
 }
 
 static int config_snapshot_get(
@@ -145,8 +137,20 @@ static int config_snapshot_open(git_config_backend *cfg, git_config_level_t leve
 	GIT_UNUSED(level);
 	GIT_UNUSED(repo);
 
-	if ((error = git_config_list_new(&config_list)) < 0 ||
-	    (error = b->source->iterator(&it, b->source)) < 0)
+	if ((error = b->source->iterator(&it, b->source)) < 0)
+		goto out;
+
+	/*
+	 * Simple Git Desktop: README.md, patch 114. The list of an iterator
+	 * of our own does not change any more: the snapshot holds it, too.
+	 */
+	if ((config_list = git_config_list_of_iterator(it)) != NULL) {
+		git_config_list_incref(config_list);
+		b->config_list = config_list;
+		goto out;
+	}
+
+	if ((error = git_config_list_new(&config_list)) < 0)
 		goto out;
 
 	while ((error = git_config_next(&entry, it)) == 0)
```

### 115. transports/local.c (after a push into a folder its references are listed when somebody asks)

A push into a folder closed the connection at its end and opened it again, which listed every reference of the folder a second time.
Nothing in a push reads that list. Beside many branches it took longer than writing the new one. Now the push only marks the list as
old, and whoever asks for it next (`git_remote_ls`, and with it a fetch or another push on the same connection) gets it read again.
That is the folder's own state then, also after a branch that was refused or deleted, and with what somebody else changed since.

- Each reader goes through `local_ls`, the only place that gives the list away. A new connection lists for itself, as before.
- After the connection is closed the list is still given, as it was: the folder is opened for it once more.
- What an earlier `git_remote_ls` gave stays valid until the next one after a push, or a new connection. Before, it ended with the
  push.
- When the folder can't be listed again, the old list stays marked and is not given to anybody: the one who asks gets the error, and
  the next question tries again. This differs from before, where the error was dropped at the end of the push and the list was empty.

Test: `cargo test -p sgd_core --test native_push_list`.

```diff
diff --git a/libgit2/src/libgit2/transports/local.c b/libgit2/src/libgit2/transports/local.c
index 560da219..a465e78d 100644
--- a/libgit2/src/libgit2/transports/local.c
+++ b/libgit2/src/libgit2/transports/local.c
@@ -50,6 +50,9 @@ typedef struct {
 	git_vector refs;
 	unsigned connected : 1,
 		have_refs : 1;
+	/* Simple Git Desktop: README.md, patch 115. Where a push changed the list
+	 * since it was read; NULL while it was not. */
+	char *renew_from;
 	git_oid_t oid_type;
 	/* Simple Git Desktop: README.md, patch 38 */
 	git_array_oid_t shallow_roots;
@@ -341,6 +344,58 @@ done:
 	return 0;
 }
 
+static int open_folder(git_repository **out, const char *url)
+{
+	git_str path = GIT_STR_INIT;
+	int error;
+
+	/* 'url' may be a url or path; convert to a path */
+	if ((error = git_fs_path_from_url_or_path(&path, url)) == 0)
+		error = git_repository_open(out, git_str_cstr(&path));
+
+	git_str_dispose(&path);
+	return error;
+}
+
+/*
+ * Simple Git Desktop: README.md, patch 115. A push does not list the references
+ * again, whoever asks for them after it does. The list is the old one until the
+ * new one is whole, and nobody is given the old one.
+ */
+static int renew_refs(transport_local *t)
+{
+	git_repository *before = t->repo;
+	git_vector old = t->refs;
+	int error;
+
+	if (!t->renew_from)
+		return 0;
+	if ((error = open_folder(&t->repo, t->renew_from)) < 0) {
+		t->repo = before;
+		return error;
+	}
+
+	memset(&t->refs, 0, sizeof(t->refs));
+	if ((error = store_refs(t)) < 0) {
+		t->refs = old;
+		git_repository_free(t->repo);
+		t->repo = before;
+		return error;
+	}
+
+	/* (a transport that was closed has no repository) */
+	if (t->connected)
+		git_repository_free(before);
+	else {
+		git_repository_free(t->repo);
+		t->repo = before;
+	}
+	free_heads(&old);
+	git__free(t->renew_from);
+	t->renew_from = NULL;
+	return 0;
+}
+
 /*
  * Try to open the url as a git directory. The direction doesn't
  * matter in this case because we're calculating the heads ourselves.
@@ -366,6 +421,8 @@ static int local_connect(
 		return -1;
 
 	free_heads(&t->refs);
+	git__free(t->renew_from);
+	t->renew_from = NULL;
 
 	t->url = git__strdup(url);
 	GIT_ERROR_CHECK_ALLOC(t->url);
@@ -441,12 +498,16 @@ static int local_oid_type(git_oid_t *out, git_transport *transport)
 static int local_ls(const git_remote_head ***out, size_t *size, git_transport *transport)
 {
 	transport_local *t = (transport_local *)transport;
+	int error;
 
 	if (!t->have_refs) {
 		git_error_set(GIT_ERROR_NET, "the transport has not yet loaded the refs");
 		return -1;
 	}
 
+	if ((error = renew_refs(t)) < 0)
+		return error;
+
 	*out = (const git_remote_head **)t->refs.contents;
 	*size = t->refs.length;
 
@@ -814,7 +875,6 @@ static int local_push(
 	git_remote_callbacks *cbs = &t->connect_opts.callbacks;
 	git_repository *remote_repo = NULL;
 	push_spec *spec;
-	char *url = NULL;
 	const char *path;
 	git_str buf = GIT_STR_INIT;
 	incoming_push in = INCOMING_PUSH_INIT;
@@ -857,6 +917,13 @@ static int local_push(
 
 	push->unpack_ok = 1;
 
+	/* Simple Git Desktop: README.md, patch 115. From here on the list is old. */
+	if (push->specs.length && !t->renew_from &&
+	    (t->renew_from = git__strdup(t->url)) == NULL) {
+		error = -1;
+		goto on_error;
+	}
+
 	git_vector_foreach(&push->specs, j, spec) {
 		push_status *status;
 		const git_error *last;
@@ -917,21 +984,17 @@ static int local_push(
 		}
 	}
 
-	if (push->specs.length) {
-		url = git__strdup(t->url);
-
-		if (!url || t->parent.close(&t->parent) < 0 ||
-			t->parent.connect(&t->parent, url,
-			GIT_DIRECTION_PUSH, NULL))
-			goto on_error;
-	}
+	/* The callbacks were for this push. (They are gone also when a setting
+	 * can't be read then, and the references have moved: no error.) */
+	if (push->specs.length &&
+	    git_remote_connect_options_normalize(&t->connect_opts, t->owner->repo, NULL) < 0)
+		git_error_clear();
 
 	error = 0;
 
 on_error:
 	free_incoming(&in);
 	git_repository_free(remote_repo);
-	git__free(url);
 
 	return error;
 }
@@ -1532,6 +1595,7 @@ static void local_free(git_transport *transport)
 	transport_local *t = (transport_local *)transport;
 
 	free_heads(&t->refs);
+	git__free(t->renew_from);
 
 	/* Close the transport, if it's still open. */
 	local_close(transport);
```

### 116. push.c, revwalk.c and revwalk.h (a push looks at the newest of the server's branches first)

A push goes through the history from what it sends and from every branch that the server has, and stops when all that is left is on
the server. It began with the branches in the order of their names. When an old one came first, its whole history was read before a
newer one showed that nothing more is new. Now the starting points are sorted by date once, the newest first, by the function of
patch 21. The walk itself is the same as before.

- Everything that the other side needs is sent, as before.
- Where dates go backwards in the history, a few objects that the other side has already can be sent. Git does the same, and it
  can be more than before this change. With dates in order it is the same as before.
- A commit in the old part that can't be read here no longer stops a push that has no need to read it, as with Git. Damage in what is
  sent stops the push before a branch moves.

Test: `cargo test -p sgd_core --test native_push_sent`, compared with Git's push.

```diff
diff --git a/libgit2/src/libgit2/push.c b/libgit2/src/libgit2/push.c
index acbf6ae03..528092a88 100644
--- a/libgit2/src/libgit2/push.c
+++ b/libgit2/src/libgit2/push.c
@@ -14,6 +14,7 @@
 #include "remote.h"
 #include "vector.h"
 #include "tree.h"
+#include "revwalk.h"
 
 static int push_spec_rref_cmp(const void *a, const void *b)
 {
@@ -386,6 +387,11 @@ static int queue_objects(git_push *push)
 			goto on_error;
 	}
 
+	/* Simple Git Desktop: README.md, patch 116. The walk ends when only hidden
+	 * commits are left, which it sees sooner from the newest on. */
+	if ((error = git_revwalk__sort_input_by_date(rw)) < 0)
+		goto on_error;
+
 	error = git_packbuilder_insert_walk(push->pb, rw);
 
 on_error:
diff --git a/libgit2/src/libgit2/revwalk.c b/libgit2/src/libgit2/revwalk.c
index b7448c95d..b132abc5e 100644
--- a/libgit2/src/libgit2/revwalk.c
+++ b/libgit2/src/libgit2/revwalk.c
@@ -164,7 +164,7 @@ int git_revwalk__push_ref(git_revwalk *walk, const char *refname, const git_revw
  * insert_by_date puts them one by one. See third_party/libgit2-sys/README.md,
  * patch 21.
  */
-static int sort_user_input_by_date(git_revwalk *walk)
+int git_revwalk__sort_input_by_date(git_revwalk *walk)
 {
 	git_vector commits = GIT_VECTOR_INIT;
 	git_commit_list *list;
@@ -250,7 +250,7 @@ int git_revwalk__push_glob(git_revwalk *walk, const char *glob, const git_revwal
 	git_reference_iterator_free(iter);
 
 	if (error == GIT_ITEROVER)
-		error = by_date ? sort_user_input_by_date(walk) : 0;
+		error = by_date ? git_revwalk__sort_input_by_date(walk) : 0;
 out:
 	git_str_dispose(&buf);
 	return error;
diff --git a/libgit2/src/libgit2/revwalk.h b/libgit2/src/libgit2/revwalk.h
index 44c716706..ba8bfeee9 100644
--- a/libgit2/src/libgit2/revwalk.h
+++ b/libgit2/src/libgit2/revwalk.h
@@ -61,6 +61,9 @@ typedef struct {
 
 #define GIT_REVWALK__PUSH_OPTIONS_INIT { 0 }
 
+/* Simple Git Desktop: README.md, patch 21. The newest starting point first. */
+int git_revwalk__sort_input_by_date(git_revwalk *walk);
+
 int git_revwalk__push_commit(git_revwalk *walk,
 	const git_oid *oid,
 	const git_revwalk__push_options *opts);
```

### 112. merge.c and merge.h (the searches for merge bases of one merge read each commit once)

A merge with many merge bases merges them one after the other, and asks each time for the merge bases of those that are done and the
next one. Each search began with an empty walk and read the same commits again. `git_merge_base_search_new`, `_many` and `_free` keep
the walk with the commits it has read; between two searches only the marks on them are cleared, by the functions that clear them within
a search. The search itself is the one of `git_merge_bases_many` and is not changed, nor is its answer or the order in it.

- The commits are freed with the search, at the end of the merge. A walk with more than 1,000,000 commits is not kept for the next
  search.
- The highest use of memory of a merge is the same as before: a single search can already read the whole history.
- After a failed search the next one begins with an empty walk.
- One search belongs to one thread and ends before its repository.

Test: `cargo test -p sgd_core --test native_merge_bases searches_that_keep_their_commits_answer_like_searches_of_their_own`.

```diff
diff --git a/libgit2/include/git2/merge.h b/libgit2/include/git2/merge.h
index 6dfdb4536..4d8e01205 100644
--- a/libgit2/include/git2/merge.h
+++ b/libgit2/include/git2/merge.h
@@ -541,6 +541,28 @@ GIT_EXTERN(int) git_merge_bases_many(
 	size_t length,
 	const git_oid input_array[]);
 
+/**
+ * Simple Git Desktop (README.md, patch 112): several searches for merge
+ * bases that read each commit once. The answers are those of
+ * `git_merge_bases_many`. Not for several threads at once.
+ */
+typedef struct git_merge_base_search git_merge_base_search;
+
+/** Prepares searches in `repo`, which has to outlive them. */
+GIT_EXTERN(int) git_merge_base_search_new(
+	git_merge_base_search **out,
+	git_repository *repo);
+
+/** As `git_merge_bases_many`. */
+GIT_EXTERN(int) git_merge_base_search_many(
+	git_oidarray *out,
+	git_merge_base_search *search,
+	size_t length,
+	const git_oid input_array[]);
+
+/** Frees the search and the commits it kept. */
+GIT_EXTERN(void) git_merge_base_search_free(git_merge_base_search *search);
+
 /**
  * Find a merge base in preparation for an octopus merge
  *
diff --git a/libgit2/src/libgit2/merge.c b/libgit2/src/libgit2/merge.c
index 1b5101695..ed885e4b5 100644
--- a/libgit2/src/libgit2/merge.c
+++ b/libgit2/src/libgit2/merge.c
@@ -586,6 +586,117 @@ int git_merge__bases_many(
 
 /* MERGE_HEAD handling */
 
+/*
+ * Simple Git Desktop: README.md, patch 112. The walk of a search stays, with
+ * the commits it has read; only their marks are cleared before the next one.
+ */
+struct git_merge_base_search {
+	git_repository *repo;
+	git_revwalk *walk;
+};
+
+/* With more commits than this a walk is not kept for the next search. */
+#define KEPT_COMMITS_MAX 1000000
+
+int git_merge_base_search_new(git_merge_base_search **out, git_repository *repo)
+{
+	git_merge_base_search *search;
+
+	GIT_ASSERT_ARG(out);
+	GIT_ASSERT_ARG(repo);
+
+	search = git__calloc(1, sizeof(*search));
+	GIT_ERROR_CHECK_ALLOC(search);
+
+	search->repo = repo;
+	*out = search;
+	return 0;
+}
+
+void git_merge_base_search_free(git_merge_base_search *search)
+{
+	if (!search)
+		return;
+
+	git_revwalk_free(search->walk);
+	git__free(search);
+}
+
+int git_merge_base_search_many(
+	git_oidarray *out,
+	git_merge_base_search *search,
+	size_t length,
+	const git_oid input_array[])
+{
+	git_vector others = GIT_VECTOR_INIT;
+	git_commit_list *result = NULL, *item;
+	git_commit_list_node *one, *commit;
+	git_array_oid_t array = GIT_ARRAY_INIT;
+	git_oid *id;
+	size_t i;
+	int error = -1;
+
+	GIT_ASSERT_ARG(out);
+	GIT_ASSERT_ARG(search);
+	GIT_ASSERT_ARG(input_array);
+
+	if (length < 2) {
+		git_error_set(GIT_ERROR_INVALID, "at least two commits are required to find an ancestor");
+		return -1;
+	}
+
+	if (!search->walk && git_revwalk_new(&search->walk, search->repo) < 0)
+		goto done;
+
+	if ((one = git_revwalk__commit_lookup(search->walk, &input_array[0])) == NULL)
+		goto done;
+
+	for (i = 1; i < length; i++) {
+		if ((commit = git_revwalk__commit_lookup(search->walk, &input_array[i])) == NULL ||
+		    git_vector_insert(&others, commit) < 0)
+			goto done;
+	}
+
+	if (git_merge__bases_many(&result, search->walk, one, &others, 0) < 0)
+		goto done;
+
+	for (item = result; item; item = item->next) {
+		if ((id = git_array_alloc(array)) == NULL)
+			goto done;
+
+		git_oid_cpy(id, &item->item->oid);
+	}
+
+	if (clear_commit_marks(one, ALL_FLAGS) < 0 ||
+	    clear_commit_marks_many(&others, ALL_FLAGS) < 0)
+		goto done;
+
+	if (!result) {
+		git_error_set(GIT_ERROR_MERGE, "no merge base found");
+		error = GIT_ENOTFOUND;
+		goto done;
+	}
+
+	git_oidarray__from_array(out, &array);
+	error = 0;
+
+done:
+	if (error < 0)
+		git_array_clear(array);
+
+	/* after a failure some marks may be left */
+	if (search->walk &&
+	    ((error < 0 && error != GIT_ENOTFOUND) ||
+	     search->walk->commits.size > KEPT_COMMITS_MAX)) {
+		git_revwalk_free(search->walk);
+		search->walk = NULL;
+	}
+
+	git_commit_list_free(&result);
+	git_vector_dispose(&others);
+	return error;
+}
+
 int git_repository_mergehead_foreach(
 	git_repository *repo,
 	git_repository_mergehead_foreach_cb cb,
```

### 117. repository.c (the format questions are asked of one state of the file)

What an opened repository is follows from up to five settings of its own configuration file: the version of its format, the
extensions, the format of the object ids and that of the references. Each question looked at the file again. When another program
wrote the file in between, the version could come from the old text and an extension from the new one. Now the questions are asked of a
snapshot, which is made once, right after the file was read. It shares the settings that were read (patch 114) and copies nothing.

Every repository is opened, or refused, as before.

Tests: `cargo test -p sgd_core --test native_open --test native_unreadable_settings --test native_config_generated` hold that the
answers are the same. They pass without this change too.

```diff
diff --git a/libgit2/src/libgit2/repository.c b/libgit2/src/libgit2/repository.c
index a991d51c..37fbe31f 100644
--- a/libgit2/src/libgit2/repository.c
+++ b/libgit2/src/libgit2/repository.c
@@ -1035,7 +1035,7 @@ static int read_repository_format(git_repository *repo)
 {
 	int error;
 	git_str config_path = GIT_STR_INIT;
-	git_config *config = NULL;
+	git_config *file = NULL, *config = NULL;
 	int version = 0;
 
 	if ((error = git_repository__item_path(&config_path, repo,
@@ -1052,10 +1052,14 @@ static int read_repository_format(git_repository *repo)
 	 * between reading the format and evaluating the conditionals. This is
 	 * for example the case with "onbranch" conditions.
 	 */
-	error = git_config_open_ondisk(&config, config_path.ptr);
+	error = git_config_open_ondisk(&file, config_path.ptr);
 	if (error < 0 && error != GIT_ENOTFOUND)
 		goto out;
 
+	/* Simple Git Desktop: README.md, patch 117. One state of the file. */
+	if (file && (error = git_config_snapshot(&config, file)) < 0)
+		goto out;
+
 	if (config &&
 	    (error = check_repositoryformatversion(&version, config)) < 0)
 		goto out;
@@ -1075,6 +1079,7 @@ static int read_repository_format(git_repository *repo)
 out:
 	git_str_dispose(&config_path);
 	git_config_free(config);
+	git_config_free(file);
 
 	return error;
 }
```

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
