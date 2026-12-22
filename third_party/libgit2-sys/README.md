# libgit2-sys, patched

This folder is the published crate **libgit2-sys 0.19.0+2.0.0** (libgit2 2.0.0) with changes to libgit2 in fifteen files
(`sysdir.c`, `transports/winhttp.c`, `transports/http.c`, `util/net.c`, `config.c`, `config_file.c`, `transports/credential.c`, `transports/ssh_libssh2.c`, `include/git2/credential.h`, `attr.c`, `diff_generate.c`, `repository.c`,
`deps/reftable/reftable-system.h`, `deps/reftable/stack.c`, `refdb_reftable.c`) and one declaration in the crate's `lib.rs`; the list below says which change does what. It replaces the crates.io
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

(Number 9 is kept for the batch function.)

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
  list with names in it leaves out are deleted.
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

### 13. refdb_reftable.c (tables without their list, and HEAD's handle)

**State: compiled on Windows, its tests have not run yet.**

- **Tables without their list.** When `tables.list` is gone or has no bytes, but the folder has tables, the store was still taken
  for a new one (patch 11 refuses only a list with something in it, or a list that disappears while a handle has its tables).
  The next write then made a list without them. `refdb_reftable_stack_check` now refuses it. A folder with neither is a new
  store, as before: libgit2 makes repositories that way.
- **HEAD's handle.** In a main worktree the handle for HEAD is taken from the shared store's place, but was put back in the
  worktree's, where nothing looks for it. Each look at HEAD opened the store again, and the first handle stayed open until
  the repository was closed. Then it deleted the tables that the list did not name any more.

Test: `cargo test -p sgd_core --test native_reftable_library` (`tables_whose_list`, `a_list_that_is_lost`, `a_second_look`).

```diff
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

## Licence

libgit2 is GPL-2.0 with a linking exception (`libgit2/COPYING`); its reftable library (`libgit2/deps/reftable`, taken from
Git) is BSD-3-Clause, "Copyright (c) 2020, Google LLC" (`libgit2/deps/reftable/LICENSE`), changed here in two files (patch 11); the crate's own files are MIT OR Apache-2.0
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
