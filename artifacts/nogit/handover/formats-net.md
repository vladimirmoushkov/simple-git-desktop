# Handover: lane "formats-net" (F5 and F6, network between repository formats)

Closed 2026-12-22 because the work moves to a Linux machine. Paths are relative to the repository.

## Goal

The built-in engine must fetch, push and clone for all four repository kinds (references in files or in a reftable; SHA-1 or
SHA-256), with Git's result and Git's words, and with no Git process. This lane had two tasks: the shared test harness for the four
kinds, and the design for F5 and F6. **No product code was changed.**

## Branch and commits

`nogit/formats-net`, from `nogit/main` `17b313e5` (libgit2 1.9.8). Not merged, not rebased.

| Commit | What |
| --- | --- |
| `31e8af1f` | The harness: `crates/sgd_core/tests/common/formats.rs`, `crates/sgd_core/tests/formats_harness.rs` |
| the commit after it, "WIP: ..." | `crates/sgd_core/tests/formats_proxy_probe.rs`, a Windows-only, ignored probe |

## Done, with evidence

1. **Harness.** `formats::make(kind, name)` gives one history in any kind, `formats::init(kind, path, options)` an empty repository
   (`&["--bare"]` for a server), plus readers, `verify` and `snapshot`. Its remote `origin` is `../origin.git`; the test has to
   make that folder. `formats_harness`: 4 passed on libgit2 1.9.8, 4 passed on libgit2 2.0.0 (sources of `nogit/formats-b`
   `067cfa04`), both on Windows with Git 2.56.1. rustfmt clean; clippy says nothing about the two files.
2. **Design note** `artifacts/nogit/design/F5-network-formats.md`. Git's answers in it were probed with Git 2.56.1 over local
   transport; what libgit2 does was read in its source. Each statement says which.
3. **Proxy finding** (section 7 there), measured on Windows with WinHTTP directly and with the engine: with `socks5://`, `ftp://` or a
   host with `=` in it, the proxy is never contacted and the target is tried directly. No tagged version contains this engine.

**Not run:** the harness on Linux and macOS, the full suites, anything of F5 on libgit2 2.0.

## Unfinished, file by file

| File | State |
| --- | --- |
| `crates/sgd_core/tests/formats_proxy_probe.rs` | Prints, asserts nothing. Ran once and was stopped: `remote.origin.proxy` with all 21 values, `http.proxy` with 12 completed. The `#[ignore]` line and the header comment were added afterwards and not compiled. Compiled only against 1.9.8. Delete it when the twin exists. |
| `network_policy.rs`, `network_conn.rs`, `network_native.rs`, `winhttp.c` | Proxy fix designed (7.2), not started |
| `network_native.rs`, `network_conn.rs` | Refusal between formats and clone designed (3, 4), not started |
| `artifacts/nogit/design/F5-network-formats.md` | Complete, except the points marked **open** and the lists "Not verified" |

## Next steps, in order

1. On Linux, run `cargo test -p sgd_core --profile dev-opt --locked --test formats_harness` with
   `SIMPLE_GIT_DESKTOP_TEST_GIT` set to a Git 2.56 or later. Git older than 2.45 has no reftable. This is the harness's first run
   there. Then let the coordinator merge `31e8af1f`; the other format lanes use it. Leave the probe commit out of the merge.
2. **The proxy commit, before F5** (7.2 and 7.3), on `nogit/main`:
   a. one function in `network_policy.rs` reads `remote.<name>.proxy`; an unreadable value is a named refusal. It replaces the three
      `.ok()` in `network_native.rs`. This part and its test run on Linux: a value that is not UTF-8, a server that would answer, and no
      request in its log;
   b. `Link::proxy()` returns a `Result`;
   c. `winhttp.c`: refuse other schemes than http and https and a host with `=`, `;` or a space, and set `error = -1` where
      `WinHttpSetOption` and `WinHttpAddRequestHeaders` fail. In both libgit2 trees. `third_party` belongs to formats-ref: ask the
      coordinator first;
   d. `map_error` names the proxy, without its user name and password.
   Part c needs Windows to compile and to prove. Commit a, b and d first if no Windows machine is at hand, and say so.
3. FETCH_HEAD emptied before the connection opens, as Git does (section 6): its own commit with a twin.
4. After F1's writes are in, on Route B: the refusal of fetch (3.1), of push (3.2), the clone with its git2 patch (4.1), the matrix (9.2).
   Try first whether the second `download` works on the open connection; the clone design depends on it, and it was only read.
5. Reftable clone stage (4.2) after patch 9 (F4). F6 (section 10) last; its point 5 (`includeIf "onbranch:"`) already before
   reftable opens for reading.

## Decisions waiting for the coordinator

The list in section 11 of the note, six points. The first two matter most: a fetch from an empty server of the other format succeeds
quietly as in Git, and "Test connection" reports the refusal although `git ls-remote` succeeds.

## Traps

- **The handover's proxy cause is wrong.** `ProxyOptions::url` fails only for a NUL, which no configuration value can hold.
- **WinHTTP uses no proxy for `127.0.0.1` and `localhost`.** A test there proves a refusal, never the use of a proxy. For that use
  `git.example.test` through `proxy_server.py`; `127.1` also goes through a proxy.
- `Remote::object_format()` answers SHA-1 without an error once the connection is closed. After a failed `download` it is still open,
  after a failed `push` it is closed.
- Compare formats on the connection, never by address: `pushurl`, `insteadOf` and `pushInsteadOf` may lead elsewhere. Core was
  fixing the order of the last two in `remote_addresses`.
- `git fast-import` on Windows refuses a path with a tab unless `core.protectNTFS=false`; the harness sets it for the import only.
- The harness builds each kind once per test binary and copies it. Starting Git per step made it several times slower on a busy
  Windows machine.
- A push into a local reftable repository goes through libgit2's own reference writes, not through patch 9: refuse it.
- `pull` between formats exits 1, `fetch` 128.

## What needs Windows

- The WinHTTP part of the proxy commit and its twin; `formats_proxy_probe.rs`.
- `native_transport.rs`, `native_g2.rs` and `native_recheck.rs`: all `#![cfg(windows)]`. On Linux they build empty. New format tests go
  in a file without that line; on Linux `git daemon --listen=127.0.0.1` and `git http-backend` are at hand.
- The non-ASCII path defect of reftable (F2F4-ref-store.md, 3.4 A).
- macOS certificates (section 8) need CI's `macos-15`.

## Read first

1. `artifacts/nogit/design/F5-network-formats.md`
2. `artifacts/nogit/design/F1-object-id.md`, section 4 (write guard, shared open function)
3. `artifacts/nogit/design/F2F4-ref-store.md`, sections 3.1, 3.4 and 7
4. `artifacts/nogit/design/formats-sha256-reftable.md`, sections 0 and 3, and `artifacts/nogit/handover/formats.md`
5. `docs/RUST.md`
