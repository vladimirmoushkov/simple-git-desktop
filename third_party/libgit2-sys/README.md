# libgit2-sys, patched

This folder is the published crate **libgit2-sys 0.19.0+2.0.0** (libgit2 2.0.0) with changes to libgit2 in thirty-two files
(`sysdir.c`, `transports/winhttp.c`, `transports/http.c`, `transports/httpclient.c`, `transports/httpclient.h`, `stream.h`, `streams/openssl.c`, `util/net.c`, `config.c`, `config_file.c`, `transports/credential.c`, `transports/ssh_libssh2.c`, `include/git2/credential.h`, `attr.c`, `diff_generate.c`, `repository.c`, `index.c`,
`deps/reftable/reftable-system.h`, `deps/reftable/reftable-stack.h`, `deps/reftable/stack.c`, `deps/reftable/system.c`, `refdb.c`, `refdb.h`, `refdb_fs.c`, `transaction.c`, `refdb_reftable.c`,
`include/git2/sys/refdb_backend.h`, `merge_file.c`, `include/git2/merge.h`, `revwalk.c`, `util/win32/posix_w32.c`, `streams/socket.c`) and declarations in the crate's `lib.rs` (patches 5, 9 and 16); the list below says which change does what. It replaces the crates.io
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
  connection was closed, although it cannot know whether the server took it. The price is one more connection for each push.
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

## Licence

libgit2 is GPL-2.0 with a linking exception (`libgit2/COPYING`); its reftable library (`libgit2/deps/reftable`, taken from
Git) is BSD-3-Clause, "Copyright (c) 2020, Google LLC" (`libgit2/deps/reftable/LICENSE`), changed here in four files (patches 9, 11, 13, 18 and 20); the crate's own files are MIT OR Apache-2.0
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
