# F5 and F6: network between repository formats

Design only, for Route B (libgit2 2.0.0, git2 0.22.0). Nothing of this is built. Lane "formats-net", 2026-12-22, closed early
because the work moved to another machine: open points are marked **open**. Paths are relative to the repository; `network_*.rs`
and `state.rs` are in `crates/sgd_core/src`, `winhttp.c` and the other C files in `third_party/libgit2-sys/libgit2/src/libgit2`.
Read on main `17b313e5` and on `nogit/formats-b` `067cfa04`. Git's answers: Git 2.56.1, asked in disposable
repositories. "Read" means from the source only; "probed" means run.

Not repeated here: the write guard and the shared open function (F1-object-id.md, 4); the fetch as one batch, patch 9, and
the Windows path defect (F2F4-ref-store.md, 3.1 and 3.4).

## 0. The answer in one page

1. **libgit2 2.0 already refuses a fetch or push between SHA-1 and SHA-256, before any object moves.** F5 adds Git's
   words, the empty remote and the clone. The server's reference storage never shows on the wire, so files against
   reftable needs no check.
2. **The check runs on the connection that is really open**, inside the two helpers that open one. It never compares
   addresses, so a wrong order of `insteadOf` and `pushInsteadOf` cannot make it look at another server.
3. **Clone needs no second connection.** After libgit2's refusal the connection is still open and nothing was asked:
   set the stage's format, ask again. It needs one small patch.
4. **An empty remote of the other format:** Git's fetch succeeds and does nothing. We do the same (1.2).
5. **The proxy fix is a commit of its own, before F5** (section 7). The cause in the handover cannot happen, but on Windows a
   worse one does: with a `socks5://` proxy WinHTTP never contacts the proxy and turns to the target itself.
6. Size: F5 without the reference part about 2.5 days, F6 about 2 days, the proxy commit half a day. Estimates, not measured.

## 1. Git's answers (probed)

### 1.1 The other side has the other object format, and has references

| Command | Lines | Exit | Left behind |
| --- | --- | --- | --- |
| `fetch`, SHA-1 here | `fatal: mismatched algorithms: client sha1; server sha256` | 128 | FETCH_HEAD emptied, no reference changed |
| `fetch`, SHA-256 here | `fatal: mismatched algorithms: client sha256; server sha1` | 128 | the same |
| `fetch`, `protocol.version=0` | `fatal: Server does not support this repository's object format`, `fatal: the remote end hung up unexpectedly` | 128 | the same |
| `pull --ff-only` | the `mismatched algorithms` line | **1** | the same |
| `push` (also delete, `--atomic`, `--dry-run`, `--force-with-lease`) | `fatal: the receiving end does not support this repository's hash algorithm`, `fatal: the remote end hung up unexpectedly` | 128 | nothing |
| `ls-remote` | the list, ids in the server's length | 0 | nothing |
| `clone` | succeeds in the server's format, whatever `init.defaultObjectFormat` or `GIT_DEFAULT_HASH` says | 0 | |

We use the protocol 2 line for a fetch: it is Git's default and names both formats. libgit2 speaks protocol 0; that is no
reason to show the older line.

**Hook order.** Git runs `pre-push` before it notices the difference; a hook that refuses gives exit 1 and
`error: failed to push some refs to '<url>'`. libgit2 refuses first, so our hook does not run. **Difference to declare:** the
push fails either way, and a hook is not started for a push that cannot happen.

### 1.2 The other side is empty and has the other format

| Command | Git | We |
| --- | --- | --- |
| `fetch <remote>` (also `--atomic`) | exit 0, no output, FETCH_HEAD emptied | the same |
| `fetch <url>` without a refspec | `fatal: couldn't find remote ref HEAD`, 128 | not reached: the engine fetches named remotes |
| `pull --ff-only` | `Your configuration specifies to merge with the ref 'refs/heads/main'`, `from the remote, but no such ref was fetched.`, exit 1 | the same; the engine has this text for an empty remote of its own format |
| `push` | refused as in 1.1, 128 | the same |
| `clone` | `warning: You appear to have cloned an empty repository.`; the server's format, 0 | the same |

libgit2 alone would refuse the fetch, because it compares formats before it looks at the references. So we look at the list
(3.1). The person learns of the difference at the first push, as with Git.

### 1.3 Reference storage of a clone

It comes from `GIT_DEFAULT_REF_FORMAT`, then `init.defaultRefFormat`, never from the server. Probed: all four combinations
of server format and local `reftable` setting give the server's object format with a reftable store, for empty servers too.

## 2. What libgit2 2.0 refuses by itself (read)

`git_remote__ensure_oid_type` (`remote.c` 1047) compares the format the server announced with the repository's: "the remote uses
sha256 object ids, but the repository uses sha1". It is called in `git_fetch_negotiate` (`fetch.c` 175), after connecting
and before the wanted references are chosen, and in `git_push_finish` (`push.c` 533), before the references are compared, the
hook callback runs or a pack is built. 1.9.8 has the same calls. So every connection the engine opens is covered:
the fetch, the second one for missing tags, and the push address. A server that announces no format counts as SHA-1, as in
Git. What is missing is only the wording, the empty remote and the clone.

## 3. The check

### 3.1 Fetch: in `download` (`network_native.rs`, about 812)

All fetch connections go through this helper. When `remote.download` fails, libgit2 returns without closing the
connection (`remote.c` 1342-1369), so the facts can still be asked:

```rust
enum Downloaded { Done, OtherFormat { server: Format, empty: bool } }

if remote.connected() && Format::from_git2(remote.object_format()?)? != self.format {
    return Ok(Downloaded::OtherFormat { server, empty: remote.list()?.is_empty() });
}
```

- **Read these before anything closes the connection.** On a closed one `object_format()` answers SHA-1 without an error.
- `empty`: go on as after an empty list. Otherwise the line of 1.1, exit 128, or 1 when the caller is a pull.
- No text of libgit2 is matched, and a successful fetch pays nothing: the code runs only after an error.
- The first download's error is kept when the formats are equal, so no other failure can be hidden by this.

The second connection, for missing tags, can reach another server behind the same name. It uses the same helper and
gets the same refusal; the references of the first one are then not written, as with any failure there.

### 3.2 Push: in `map_error`

`git_remote_push` always closes the connection (`remote.c` 3096), so the format cannot be asked afterwards. Here we match
libgit2's sentence ("object ids, but the repository uses") and give Git's two lines, exit 128. The text is in our vendored
copy, and a test on each direction fails if an update changes it. The alternative, connecting first with a new git2 function,
is more code for the same answer.

**The server really contacted.** `push` resolves the address once (`remote_addresses(.., true)`) and connects to that one;
the format comes from that connection. Core's fix of the `pushInsteadOf` order therefore needs no change here. **Rule for
F5: no check of a format before a connection, and none that uses the fetch address for a push.** Tests in 9.3.

### 3.3 "Test connection" (`check_heads`, about 701)

It downloads a reference that does not exist, so on Route B it meets the refusal, where Git's `ls-remote` succeeds.
**Proposal:** report the refusal, with the fetch line. The button is there to say whether the remote will work,
and it will not. For an empty server of the other format it reports success, like the fetch. This is a difference to declare.

### 3.4 Local paths

- Fetch from a path or `file://`: libgit2 opens the source itself (`transports/local.c`), so the Windows path defect (F2F4,
  3.4 A) applies to the **source** too: a reftable source under a path with a non-ASCII letter looks empty, and a fetch
  with pruning would then delete every remote-tracking branch. Patch 11 must be in before reftable opens.
- Push to a path: libgit2 writes the target's references itself, not through patch 9, so defects B to D apply to the
  target. **Proposal:** `check_local_push_target` (`network_policy.rs` 437) refuses a reftable target by name until those are
  fixed in libgit2's own write path. The shared function of F1, 4.1 is being written by the network lane
  (`other_repository.rs`, not committed when this was written) and already refuses such a target; F5 has to keep that part for reftable when the
  formats open.

## 4. Clone in the server's format

### 4.1 `clone_by_fetch` (about 1424)

Today the stage is made as SHA-1 and files, then filled by one fetch. New order, still one connection:

1. Make the stage as today (SHA-1, files) and start the download.
2. `OtherFormat`: **on the same `Remote`**, set the stage's format and download again. libgit2 sees an open connection and
   only replaces the options (`connect_or_reset_options`, `remote.c` 1270). Nothing was asked of the server before.
   This applies to an empty server too, unlike in a fetch.
3. The rest as today: references, HEAD, checkout, rename.

- **Patch (git2 and libgit2-sys):** expose `git_repository__set_objectformat` (`repository.c` 2022) as
  `Repository::set_object_format`. libgit2's own clone calls it at the same place (`clone.c` 446-456). It writes
  `core.repositoryformatversion=1` and `extensions.objectformat` and drops the open index, object store and reference
  store. It refuses a repository that is not empty.
- `link.new_connection()` must not run before the second download: it resets the sign-in state of a connection that is
  still the same one.
- The engine keeps its format in three places: `State`'s map (filled by `Git::open` of the stage), its own field, and any
  repository opened a second time. All three are set again at step 2. **The map entry must also go when the stage folder is
  renamed**, or the write guard reads the format of a folder that no longer exists.
- Why not ask first and make the stage afterwards: a remote needs a repository to download into, so that costs a
  second connection, for SSH a whole second sign-in.

### 4.2 A reftable stage

A reftable table has the object format in its header, and libgit2 writes the first table when the repository is made. So the
store must come **after** the format is known. The engine's clone writes references only after the download, so:

1. Steps 1 and 2 above with a files stage. The download itself writes no reference.
2. Turn the stage into reftable: `extensions.refstorage`, the two stub files Git leaves (`HEAD` with
   `ref: refs/heads/.invalid`, `refs/heads` as a file), and `reftable/`.
3. HEAD, all references and their logs in one table through patch 9.

This is formats-ref's part ("clone, remote HEAD" in F2F4, 7). F5 gives it the format and the moment. Until F4 is in,
a clone ignores `init.defaultRefFormat` as today and makes a files store: a valid repository, but a difference from Git.

### 4.3 Submodule clones (`clone_to_stage`, about 1578)

libgit2's `RepoBuilder` already takes the server's format. A submodule must have its superproject's format, so
compare after the clone and refuse with Git's line `error: cannot add a submodule of a different hash algorithm` (F1, 4.1), and
remove the stage. That line is `git add`'s; what `submodule add` prints in full is **not probed**.

## 5. Push

- Everything that compares or prints ids in `push_negotiation` uses `Oid`, so it works for both lengths once parsing goes
  through `Format`. To check: the pre-push hook's line for a new branch must have **64** zeros in a SHA-256 repository.
- A lease value the person's side stored as text is parsed with `Format::parse`, not `Oid::from_str`.
- After a push the remote-tracking reference is one edit through `RefStore`.

## 6. FETCH_HEAD

- It is always a plain file in the worktree's own Git folder, for reftable too. `write_fetch_head_entries` stays.
- Ids are printed from `Oid`, so 40 or 64 digits come by themselves. `merge_heads` (about 285) must parse with
  `Format::parse`: a line with the other length is an error, never skipped.
- **On a refused or failed fetch Git leaves the file empty; we leave the old one.** The next pull reads what its own
  fetch wrote, so nothing wrong is merged, but another program that reads FETCH_HEAD sees old ids. **Proposal:** empty it before
  the connection opens, as Git does. It changes SHA-1 repositories too, so it is a commit of its own with a twin
  (unreachable server: Git also leaves 0 bytes, probed).

## 7. The proxy: a commit of its own, before F5

**The rule:** when a proxy is configured and we cannot use it, nothing is sent. Going direct shows the address, and perhaps a
sign-in, to a network the person wanted to avoid. No tagged version contains the built-in network engine, so no release is
affected.

### 7.1 The cause is not the one in the handover

`ProxyOptions::url` fails only for a NUL character. A configuration value cannot hold one: it is a C string before it
reaches us. So `let _ = options.url(..)` (`network_conn.rs` about 878 on `nogit/formats-b`) is wrong but unreachable. `%00` passes and
libgit2 refuses it as an invalid address. These are the ways to a direct connection:

**1. Windows: WinHTTP ignores a proxy it does not understand.** Asked from WinHTTP directly (Windows 11), with a proxy
listening on 127.0.0.1 and `WINHTTP_OPTION_PROXY` set on the request as libgit2 does:

| Proxy value (as libgit2 passes it on) | Setting it | Connections at the proxy | Then |
| --- | --- | --- | --- |
| `http://127.0.0.1:P` (control) | accepted | 1 | answered by the proxy |
| `socks5://`, `socks5h://`, `socks4://`, `socks://`, `ftp://` | accepted | **0** | looks up the target's own name (error 12007) |
| `http://a=b:P`, `http=127.0.0.1:P` | **rejected**, error 87 | **0** | the same |

- `socks5://` is a usual Git setting: Git (curl) supports it. `http=host:port` is a form Windows itself uses for its proxy
  setting, so people copy it; Git refuses it (`Unsupported proxy syntax in ..`). The longer form `http=..;https=..` is refused by
  libgit2's address parser, but with words about the remote: `invalid url: malformed hostname`.
- For the second group libgit2 gives no error (read): in `winhttp_stream_connect` (`winhttp.c` 486-556 in 2.0) `error` holds the
  positive length of the converted string when `WinHttpSetOption` fails, `goto on_error` does not change it, and the callers
  only test for `< 0`. The request then has no proxy, and the code that turns off redirects and the automatic Windows
  sign-in is skipped as well. The failures of `WinHttpAddRequestHeaders` further down have the same mistake.

**2. Every system: `remote.<name>.proxy` that is not valid UTF-8.** `get_string(..).ok()` (`network_native.rs` 479, 719, 889)
turns the error into "not set", so `http.proxy`, the environment or a direct connection is used.

**The engine itself** (`crates/sgd_core/tests/formats_proxy_probe.rs`, libgit2 1.9.8, Windows, fetch over `http://`; Git 2.56.1
beside it). The proxy is a closed port. "At `127.0.0.1`" is a real server, where WinHTTP uses no proxy at all, so only a refusal is
meaningful there; "at `127.1`" WinHTTP does use a proxy, so its error tells what it tried.

| Value | Ours at `127.0.0.1` | Ours at `127.1` | Git |
| --- | --- | --- | --- |
| `http://127.0.0.1:1` (control) | fetched | "connection could not be established": the proxy was tried | fails at the proxy |
| `socks5://`, `socks5h://` | fetched | **"server name could not be resolved": the target was tried** | goes to the proxy |
| `ftp://` | fetched | **the target was tried** | `unsupported proxy scheme 'ftp'` |
| `http://a=b:1`, `http=127.0.0.1:1` | fetched | **the target was tried** | `Unsupported proxy syntax`, `Bad hostname` |
| `remote.origin.proxy` not UTF-8 | fetched | name not resolved: the target by 2., but a proxy name would give the same words | refused |
| `http://a b:1`, `http://a;b:1` | fetched | name not resolved: target or proxy, **open** | `Unsupported proxy syntax` |
| `http://127.0.0.1:99999` | fetched | connection failed, the target was not tried | refused |
| `http=..;https=..`, port `x`, `[::1`, `:1`, `http://` | refused, wording about the remote | the same | refused, but `http://` goes direct |
| `%00` in the host | refused, wording about the remote | the same | refused |

All 21 values ran for `remote.origin.proxy`; for `http.proxy` the first 12, with the same results, then the run was stopped.

### 7.2 The fix

1. `network_policy.rs`: one function reads `remote.<name>.proxy`: not set, or a value, or a **refusal naming the setting** when it cannot
   be read. The three call sites use it.
2. `Link::proxy()` returns `Result`; a value git2 does not take is the same refusal. It protects against a future change, not
   against a case we know.
3. `winhttp.c`: before the option is set, refuse a scheme other than `http` and `https`, and a host with `=`, `;` or a space (the last
   two because WinHTTP reads them as separators in a list). Set `error = -1`
   when `WinHttpSetOption` or a `WinHttpAddRequestHeaders` fails. The check belongs here because only here the value that is really used is
   known, whether it came from `remote.<name>.proxy`, `http.<url>.proxy`, `http.proxy` or the environment. It goes to both libgit2 trees
   (1.9.8 on main, 2.0 on Route B), with a line in the list of patches.
4. `map_error`: these errors become `refused("proxy", ..)`. Text: "The proxy {address} can't be used: Simple Git Desktop supports http and
   https proxies. Nothing was sent." The address without its user name and password. The message for control
   characters (`control_characters_in`) must name the proxy when the proxy is meant; today it says "The address of {remote}".

macOS and Linux use libgit2's own client, which connects to the proxy's host and port whatever the scheme says (`http.c` 305,
`httpclient.c` 981). A SOCKS proxy fails there but is not passed by (read). The scheme check goes there too, for the words.

**Difference to declare:** Git works through a SOCKS proxy; we refuse by name. Supporting SOCKS would be a feature of its own.

### 7.3 The twin

In `native_transport.rs`, with a server on 127.0.0.1 that would answer a direct request:

- For each value of the table, each of the four places a proxy can be set, and fetch, push, clone and "Test connection": the error names the
  proxy, and **the server's log and the proxy's log have no new line**. An unreadable value likewise.
- Before the fix the server's log does have the request (seen in the probe), so the test fails without it.
- The committed probe is the start of this twin: turn its printing into assertions, move it into `native_transport.rs`, delete it.
- **Trap: WinHTTP never uses a proxy for `127.0.0.1` or `localhost`.** So "it went direct" proves nothing there, and a dead but valid
  proxy succeeds too. For the refusal that is no problem, because nothing at all may arrive. For the control (a valid proxy is used)
  take `git.example.test`, which only `proxy_server.py` knows, as the existing tests do. The host form `127.1` also goes through a
  valid proxy (probed) and needs no name server.
- Git's part: it refuses `ftp://` and the `=` forms too. With `socks5://` to a closed port it fails at the proxy.

### 7.4 Not verified here

- A finished direct request to a host other than loopback. Seen was that the proxy got no connection and the target's name was
  looked up locally; a server on a public address would be needed for the rest.
- `https://` targets, `http.proxy` for values 13 to 21, the environment variables, push and clone, libgit2 2.0, and other versions of
  Windows. macOS and Linux: read only.

## 8. macOS certificates: what to review

On main HTTPS on macOS is SecureTransport. libgit2 2.0 uses OpenSSL and asks the system through SecTrust
(`streams/openssl.c` 385-488). All of this is read, nothing was run on a Mac. To check on Route B, on CI's `macos-15`:

1. A certificate from an authority in the login or system keychain is accepted; the same one unknown is refused.
2. **Nobody may set OpenSSL certificate locations in the process.** One call makes libgit2 stop asking the system, for the whole
   process (`custom_cert_locations`). git2's `openssl-probe` is not built for macOS; the engine makes no such call today. Add
   a source test that finds `set_ssl_cert_file` and `set_ssl_cert_dir`.
3. `SSL_CERT_FILE` and `SSL_CERT_DIR`: OpenSSL reads them for its default paths, and a chain it accepts is not shown to the
   system (`chain_trusted`). SecureTransport ignored them. Decide whether that is acceptable; Git with OpenSSL does the same.
4. A static OpenSSL has a built-in default folder from the build machine. Check that it does not exist or is not writable by
   others on a user's Mac: whoever can write there can add an authority.
5. Wrong host name, expired, self-signed, incomplete chain, revoked: refused, with our certificate dialog and the right
   fingerprint. An IP address as host.
6. Our own trusted certificates: `CertificateOk` still overrules; another certificate on a later request of the same
   operation is still refused (`CertificateChanged`). The WinHTTP patch for this has no macOS counterpart to rely on.
7. `http.sslCAInfo` and `http.sslCAPath` stay refused by name (`check_remote`). With OpenSSL they become possible, but
   see 2: they would apply to every repository in the process.
8. HTTPS through a proxy: the proxy's own certificate and the server's are both checked.
9. Update the texts that name SecureTransport: `docs/RUST.md` 474, `network_conn.rs`, `network_native.rs`, `network_policy.rs`,
   `Cargo.toml` 118.

The transport tests are `#![cfg(windows)]`, so CI runs none of this today. Items 1 and 5 need a small macOS test that adds a
test authority to a **temporary** keychain on the CI runner only, never on a person's Mac.

## 9. Tests, all on one machine

### 9.1 Servers

The four server kinds come from the shared harness: `formats::init(kind, path, &["--bare"])`, and `formats::make(kind, name)`
for the client. Its fixture already has a remote `origin` at `../origin.git`; the test creates that folder.

| Transport | Server | Kinds |
| --- | --- | --- |
| Path, `file://` | none | all four; the push to reftable is the refusal of 3.4 |
| HTTP, HTTPS | `http_backend_server.py` with the installed Git's `http-backend` (2.46.2) | all four; reftable needs Git 2.45 |
| SSH | `ssh_server.py` (paramiko) with a test key and a temporary known_hosts | all four |
| `git://` | `git daemon --listen=127.0.0.1` where Git has it (Linux); MinGit has not, there a 60-line bridge | all four |

- Everything listens on 127.0.0.1 with a port the system gives. A host name is only used through `proxy_server.py`, which maps
  `git.example.test` itself, so no name is looked up. No credential helper, agent, keychain or real known_hosts.
- MinGit 2.56.1 has no `http-backend` in our tools; the server is therefore 2.46.2 and the oracle client 2.56.1.
- `native_transport.rs` is `#![cfg(windows)]` today, so CI's Linux and macOS jobs run none of it. Put the format tests in a file of their
  own without that line, beginning with local path, `file://` and HTTP.

### 9.2 The 16 pairs

Four client kinds against four server kinds. For each: clone, fetch (new, moved, deleted branch, tag), push (new, fast-forward,
refused, delete), then the same with Git in a twin.

- **8 pairs with the same object format** succeed. Compare references, FETCH_HEAD, reflogs, `git fsck`, `git refs verify`.
- **8 pairs with different ones:** clone succeeds in the server's format; fetch, pull and push give the lines and exit
  codes of 1.1, and the server's log has **no** `git-upload-pack` or `git-receive-pack` POST after the first request.
  `formats::snapshot` before and after is equal, FETCH_HEAD apart.
- The full matrix runs on local paths. HTTP runs all 16 once; SSH and `git://` run two pairs each: the check does not depend on the
  transport.

### 9.3 Single tests

1. Empty server of the other format: every row of 1.2.
2. **Push address:** fetch from a SHA-1 server and push to a SHA-256 one, and the reverse, by `pushurl`, by `pushInsteadOf`, and by both
   `insteadOf` and `pushInsteadOf` on one address. The refusal must follow the server whose log has the request.
3. A server that announces no `object-format` (the HTTP server removes it from the answer): SHA-1 works, SHA-256 is refused.
4. The second connection for tags reaches a server of the other format: refused, no reference written.
5. Clone of SHA-256 over HTTP and SSH: **one** connection in the log, one sign-in; extra headers (`http.extraHeader`) and the
   proxy on every request, also those after step 2 of 4.1.
6. Clone cancelled between the two downloads: the target folder does not exist.
7. The pre-push hook's input in SHA-256, new branch and moved branch, against Git's.

### 9.4 Speed cells (at night, run by the coordinator)

- SHA-1 fetch, push and clone: candidate against its parent. Expected no difference, since the new code runs after an error.
- SHA-256 clone, fetch and push against Git, ratio at most 1.00, over a local path and HTTP.
- Fetch of 1,000 references into reftable: formats-ref's cell.

## 10. F6

1. **Initialize:** `GIT_DEFAULT_HASH`, then `init.defaultObjectFormat`; `GIT_DEFAULT_REF_FORMAT`, then `init.defaultRefFormat`.
   Today `init_with` always makes SHA-1 and files. An unknown value must be an error, as in Git; Git's exact text is **not
   probed**. SHA-256 only after S2, reftable only after F4: a new repository we cannot write to is no use.
2. **Clone** uses only the reference setting (1.3).
3. **Worktrees** share the common folder's format; nothing to choose. The twin is `worktree add` on all four kinds, with
   reftable's separate store per worktree (F2F4).
4. **Submodules:** the superproject and the submodule may differ in reference storage, not in object format. Tests: files in
   reftable and the reverse; an embedded repository of the other object format (F1, 4.1).
5. **`includeIf "onbranch:"` on reftable:** Git takes the branch from the store. If libgit2 or our configuration reader reads the `HEAD`
   file, it sees `.invalid` and drops the include silently, and with it perhaps an identity or a proxy. **Not checked yet;
   do it before reftable opens for reading**, since it concerns F2.

## 11. Steps, files, decisions

Each line is one commit.

| Step | Files | Owner |
| --- | --- | --- |
| P. Proxy, before F5 (section 7) | `network_conn.rs`, `network_policy.rs`, `network_native.rs`, `winhttp.c`, tests | core; the libgit2 line with formats-ref |
| 1. FETCH_HEAD emptied first (6) | `network_native.rs`, twin | core or this lane |
| 2. Fetch refusal and the empty remote (3.1, 3.3) | `network_native.rs`, tests | this lane |
| 3. Push refusal (3.2), hook input (5) | `network_conn.rs`, tests | this lane |
| 4. Patch and clone (4.1) | `third_party`, `network_native.rs`, `state.rs` | this lane, after F1's map exists |
| 5. The matrix (9.2) and the `git://` server | tests | this lane |
| 6. Submodule clones (4.3) | `submodule_clone.rs` | the submodule lane |
| 7. Reftable stage (4.2) | formats-ref's files | formats-ref, after patch 9 |
| 8. F6, items 1 to 5 | `init.rs`, `network_native.rs`, configuration | one lane, after F4 |

Order: P now; 1 at any time; 2 to 5 after F1's writes; 7 after F4. The patch needs a number that formats-ref has not taken (they use
9 to 12).

**Decisions for the coordinator**

1. Fetch from an empty remote of the other format: succeed quietly as Git does (proposed), or refuse.
2. "Test connection" reports the refusal although `ls-remote` succeeds (proposed).
3. The pre-push hook does not run before a push between formats (proposed: accept and declare).
4. Local push into a reftable repository: refuse until libgit2's own writes are fixed (proposed).
5. Clone ignores `init.defaultRefFormat` until F4 (proposed: accept and declare).
6. Who owns step P; it touches files of two lanes.

**Not verified**

- Nothing here was built or run on libgit2 2.0. That the second download works on the open connection (4.1) is read from the source;
  it is the first thing to try in step 4, over HTTP and SSH.
- macOS and Linux: nothing was run.
- "Second connection for tags", "Test connection" and the empty remote on Route B: from the source only.
- That Git 2.46.2's `http-backend` serves a reftable repository to our client; its release notes say 2.45 reads them.
- The git probes used local transport only. The lines for HTTP and SSH may have an extra line from the remote helper; the
  tests of 9.2 compare with Git and will show it.
