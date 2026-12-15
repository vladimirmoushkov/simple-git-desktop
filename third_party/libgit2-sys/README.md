# libgit2-sys, patched

This folder is the published crate **libgit2-sys 0.18.8+1.9.7** (libgit2 1.9.7) with two changes to libgit2. It replaces
the crates.io copy through `[patch.crates-io]` in the workspace `Cargo.toml`. It holds exactly the files of the published
crate (686 files, 9.8 MB), plus this README; the `.crate` file's SHA-256
(`7f7c568b25d7489bc3fb2988ed69ab111d2944d2f5fec3d5c987fe545ea97b50`) is the checksum `Cargo.lock` had before the patch.
`.gitattributes` marks the folder `-text`, so Git keeps the bytes as they are and the patch below stays an exact diff.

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

### 1. sysdir.c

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

### 2. transports/winhttp.c

Why: Windows uses WinHTTP for `http://` and `https://` (`GIT_WINHTTP`). Upstream applies a `Location` header only when it
starts with `https://`. A relative redirect (`Location: /team/repo.git/info/refs`, the common kind) or one to `http://`
replayed the same request until "too many redirects", while the OpenSSL and SecureTransport transports (`http.c`) apply
every kind through `git_net_url_apply_redirect`. The patch makes WinHTTP do what `http.c` does; a location with a host
reconnects, a path on the same host keeps the connection. Proof: `http_follows_a_relative_redirect_of_the_first_request`
in `crates/sgd_core/tests/native_transport.rs` (a fixture server that answers with a relative `Location`).

```diff
--- a/libgit2/src/libgit2/transports/winhttp.c
+++ b/libgit2/src/libgit2/transports/winhttp.c
@@ -1220,19 +1220,29 @@ replay:
 			/* Replay the request */
 			winhttp_stream_close(s);
 
-			if (!git__prefixcmp_icase(location8, prefix_https)) {
+			/*
+			 * Simple Git Desktop: apply every kind of Location through git_net_url_apply_redirect, as http.c
+			 * does (a path, https:// and http:// to the same or another host). Upstream applied only https://
+			 * locations, so a relative or http:// redirect replayed the same request until "too many redirects".
+			 * A location with a host reconnects; a path on the same host keeps the connection.
+			 */
+			{
 				bool follow = (t->owner->connect_opts.follow_redirects != GIT_REMOTE_REDIRECT_NONE);
+				bool same_host = (location8[0] == '/');
 
-				/* Upgrade to secure connection; disconnect and start over */
 				if (git_net_url_apply_redirect(&t->server.url, location8, follow, s->service_url) < 0) {
 					git__free(location8);
 					return -1;
 				}
 
-				winhttp_close_connection(t);
+				if (!same_host) {
+					winhttp_close_connection(t);
 
-				if (winhttp_connect(t) < 0)
-					return -1;
+					if (winhttp_connect(t) < 0) {
+						git__free(location8);
+						return -1;
+					}
+				}
 			}
 
 			git__free(location8);
```

## Licence

libgit2 is GPL-2.0 with a linking exception (`libgit2/COPYING`); the crate's own files are MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE`). A modified libgit2 stays under its licence, and this folder is its source. The licence
files are unchanged. `tools/gpui/licences.py` (`REVIEWED`) records the decision, and the generated
`licenses/THIRD-PARTY-LICENSES.txt` lists the crate as coming from this folder.

## Upgrading libgit2-sys

1. Find the new version (`cargo update -p libgit2-sys --precise <version>` with the `[patch]` line commented out
   resolves it; `git2` decides which versions are allowed). Unpack its `.crate` (from `~/.cargo/registry/cache`, or
   `cargo vendor` in a scratch folder) over this folder, delete files that no longer exist upstream, and keep this README.
2. Re-apply the patches (two diffs above): `git apply --directory=third_party/libgit2-sys --whitespace=nowarn` the diff above, or edit
   `libgit2/src/libgit2/sysdir.c` by hand: put the early `return 0;` (with its comment) after the declarations of
   `git_win32__find_system_dirs`. If libgit2 moved the function, the goal is the same: on Windows no lookup of
   `git.exe`, `git.cmd` or the registry key.
3. Update the versions and the SHA-256 above, `cargo metadata` to refresh `Cargo.lock`, and run
   `python tools/gpui/licences.py generate` (the bundle must match) and `python tools/gpui/licences.py check`.
4. `cargo test -p sgd_core --test libgit2_system_dirs` must pass (it fails when the lookup is back), and so must
   `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test -p sgd_core --test native_transport` (the redirect). Check again that
   libgit2 has no other look-up or start the app can reach: `git_process_start` is called only from
   `transports/ssh_exec.c`, which is compiled only with `GIT_SSH_EXEC` (this build defines `GIT_SSH` and
   `GIT_SSH_LIBSSH2`, never `GIT_SSH_EXEC`); `RegOpenKeyExW` is used only in `sysdir.c`; `git_fs_path_find_executable` only by the process code.
   `build.rs` of `libgit2-sys` runs `git submodule update` only when the vendored sources are missing.
