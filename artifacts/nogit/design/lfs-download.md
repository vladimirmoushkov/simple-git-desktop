# Git LFS, step 3: the download

For the reader before the code. (D) is from the published git-lfs API documents (`docs/api/batch.md`, `basic-transfers.md`, `authentication.md`, `server-discovery.md`), (R) was run: git-lfs 3.8.1 (the newest release, October 2026) and 3.0.2 against a
local test server with faults; both did the same in every case, so one result stands for both, (S) is read in our own source, (P) is a plan that nothing has shown yet. Nothing of step 3 is built. The rules of `lfs.md` (sections 5 and 6) hold; this note makes them exact.

## 1. When it runs

One function, `lfs::fetch::bring(git, repo, pointers, remote, reading, progress)`, puts missing objects into the store. It changes no working file, index or reference.

| Operation | Place of the call | When an object can't be had |
|---|---|---|
| switch, new branch, merge, fast-forward, pick, abort, stash apply, taking a side, submodule checkout | **before any lock and before the first change**, from the list of changes; the proof under the lock then finds the objects, and never uses the network | refused with the files named; nothing changed (Git with git-lfs stops halfway with 128, R) |
| pull | after the fetch, before the branch moves | the same; the text says that the remote's commits were fetched and that files and branch are unchanged |
| clone | after the checkout, which leaves pointers; then each file that still holds exactly its pointer gets its content through the proof and the writer | the clone **succeeds**, the files stay pointers, a notice names them, also when a sign-in is missing (question 1). Git with git-lfs: "Clone succeeded, but checkout failed", 128, and an index that calls every file deleted (R) |

- Which objects: those of the pointers that will be written, as the smudge decides (step 2), whose object is not in the store or an alternate, or is there damaged. Each id once; the same id with two sizes is refused.
- `GIT_LFS_SKIP_SMUDGE` and `--skip` in the filter: no request at all. `lfs.skipdownloaderrors`: after a failed download the pointer is written, as git-lfs does. `lfs.fetchinclude/exclude`: refused by name until step 5.
- Free space is checked first: the missing objects in the store **and** the files written from them. The message names both numbers.

## 2. Requests, in this order

1. **Address** (R, `git lfs env`): `lfs.url`, else `remote.<name>.lfsurl`, else the remote's address + `.git/info/lfs`. For each of the first two the person's configuration counts before `.lfsconfig`; so `lfs.url` of `.lfsconfig` counts
   before the person's `remote.<name>.lfsurl`. `insteadOf` applies to all. SSH and `git://` become https without the port. `.lfsconfig` is read from the commit that is about to be checked out, because the objects are that commit's.
   A remote without a path is refused: git-lfs makes `https://h.example.git/info/lfs` of `https://h.example`, which is another server (R).
   **`.lfsconfig` is a stranger's text.** No file it includes is read. Does it lead from an encrypted remote (https, SSH) to http, it is refused by name. Does it lead to another server, the first sign-in there names the server and says that the
   repository asks for it; a sign-in saved for that server is used only after a 401 of that very origin. `file:` and `ssh:` addresses from it are refused.
2. **Checks before a connection:** `check_protocol_allowed`, `check_remote`, `proxy_for`, each for the LFS address, not the remote's (section 4).
3. **Batch:** `POST <address>/objects/batch` with `Accept` and `Content-Type: application/vnd.git-lfs+json`; body `operation: download`, `transfers: ["basic"]`, `ref: {name}` (the full name of the branch; git-lfs sends it, R),
   `objects` (at most 100), `hash_algo: sha256`. git-lfs asks for 140 objects in 2 requests (R). The next batch is asked for as soon as fewer than 8 files are waiting to begin, so one slow file holds
   up nothing but its own place. (With git-lfs one slow file of 270 held up the 269 others for its 8 s, R.) To be measured before it is fixed: 1,000 small files and 5 large ones; our median must be at most git-lfs's.
4. **For each object:** `GET <href>` with the headers the answer gives. No request body, `Accept-Encoding: identity`.
5. A link that has run out (`expires_in` before `expires_at`, D) before its GET: a new batch for what is left, as git-lfs does (R). At most 3 rounds.

**What the answer must say.** Only ids we asked for count, others are ignored. Where git-lfs waits for ever or hides a missing object, we differ on purpose:

| Answer | git-lfs (R) | Ours |
|---|---|---|
| an object is left out | waits for ever | "the server did not answer for <file>" |
| an object without `actions` and without `error` | exit 0, the object is missing | an error of that object |
| `size` differs from the pointer | ignored | ignored: the pointer's size counts, and the content is checked |
| `error` of one object (404, 410, 422, 500) | the others are downloaded, exit 2 | the others are downloaded and stay in the store; the file is named |
| `transfer: tus` though not offered | uses basic | refused by name |
| HTML or anything but the LFS type | error | error: "answered with something that is not Git LFS" (a portal, a proxy page) |

## 3. Signing in

- The same as our HTTPS transport (S: `network_conn.rs`, `network_auth.rs`): the first request goes without a sign-in; after a 401 come `candidates(address, user name in the address)`: this session's, then the saved ones, at most
  `MAXIMUM_HTTP_TRIES` (2). `note_sent`, `confirm_sent` after a 200, `mark_rejected` after a refusal. None left: the typed `NeedsSignIn`, which the dialogs know already, **with nothing changed**; the operation is tried again after it.
- A sign-in belongs to scheme, host and port of the LFS address. When that is another host than the remote's, the dialog names it, and the remote's sign-in is never offered.
- An own `Authorization` in `http.extraHeader` is sent alone, as in our transport. Extra headers go to the **origin of the LFS address only**. git-lfs sends them to an object's address on the same host (R).
- 403 is no reason for a new sign-in: "you have no right to read". A server that offers only NTLM or Negotiate: refused by name.
- **Object addresses:** only the headers of the answer go there. Is the address on the LFS origin, the answer has no `Authorization` and does not say `authenticated`, the sign-in that worked is sent as well. A 401 there is an error of
  that object. git-lfs repeats this request without an end (over 11,000 in 20 s, R).
- `git-lfs-authenticate` (remotes with SSH) comes with step 4. Until then see question 2.
- **Never in a text:** errors, notices, traces and progress name the file, the host and the status, and nothing else of an address. git-lfs prints the whole `href` with its token (R). Our error type for HTTP has no field for an address or a
  header, and `ureq`'s own error texts are not passed on. At log level Debug `ureq` hides path, query and header values (S); at Trace it shows them, so a test fails if the app ever sets Trace. The server's `message` is shown at most 1 KB long,
  without control characters, and not at all if it contains a secret we sent or a query of an `href`.

## 4. Proxy, certificates, `http.<url>.*`

- All through `check_remote` and `proxy_for`, asked **again for every origin** (LFS address, each host of an `href`, each redirect). What they refuse stays refused with their text: `sslVerify=false`, client certificates, `sslCAInfo`, `sslCAPath`, SOCKS.
  `ureq` never looks for a proxy itself: it is given one or told "none".
- One `ureq::Agent` per origin and operation. Certificates by the system's verifier. One the person trusted by fingerprint counts here as well, for exactly its host and port; that needs our own connector for TLS (P), because `ureq` has no
  place for a verifier. If it can't be had, such a server is refused by name, and nothing is trusted silently.
- **Redirects** are followed by us, not by `ureq`: at most 3, never from https to http. On another origin the `Authorization`, the extra headers and the headers of the answer are dropped (git-lfs drops `Authorization` only, R).
  git-lfs follows a redirect of an object to itself without an end (54,215 requests in 20 s, R). `DirectWithoutRedirect` of the proxy rule means none.
- A `href` may name any http(s) host, as with git-lfs. It is untrusted: never http when the LFS address is https, and what it answers goes only into the hash, never into a message.

## 5. One object, from the socket to the store

1. The part file is `lfs/incomplete/sgd-<id>.part`, held open under an exclusive lock. Another process has it: a file with a random name, without resuming. (In `lfs/tmp` git-lfs deleted a foreign file that was 3 days old, in
   `lfs/incomplete` it did not, R. It resumes only its own `<id>.part`, which it makes after an error; what an interruption leaves is started again, R.)
2. **Resume:** a part shorter than the pointer's size is read and hashed first; then `Range: bytes=<n>-<size-1>`. Taken up only on `206` with a `Content-Range` that begins at n and has the right total; on `200` from the start
   (git-lfs too, R); on `416` or anything else the part goes and it starts again, once.
3. `Content-Length`, where there is one, must be what is missing: otherwise an error before the first byte. More bytes than the pointer says end the transfer at once (git-lfs writes them all and then complains, R).
4. Pieces of 1 MB: write, hash, count, ask Cancel.
5. **The end:** size and SHA-256 agree → flush the file → rename into `lfs/objects/aa/bb/<id>` → flush the folders. It is the path that `Store::keep` has now, so nothing else can put an object into the store. A wrong hash: the part is
   removed, because no resuming can mend it, and the file is named. Another program stored the object meanwhile: theirs is checked and kept, ours removed.
6. The working file is written only from the store, and the smudge hashes it again there (step 2).

**Several side by side:** up to 8 (git-lfs's highest number at once in the runs was 8), fewer with `lfs.concurrenttransfers` from the person's configuration, not from `.lfsconfig`. Memory: about 1 MB each.

**Which store.** `lfs/` in the common Git folder: all linked worktrees share one, part files included, and two of them that want the same object meet at the lock of point 1. A submodule has its own, in its own Git folder
(`.git/modules/<name>/lfs`), and its own `.lfsconfig` and remote. `lfs.storage` set: refused by name before any request, as in step 2, so that no object ever lands in a store git-lfs does not look into. Objects lent by an alternate count as there and are
not fetched; what is fetched goes into our own store.

## 6. When something fails

| What | Then |
|---|---|
| connection lost, 408, 5xx of an object | up to 3 tries, each with a new batch (git-lfs: 9 requests per object, R), resuming |
| 429 | waits for `Retry-After`, at most 60 s, Cancel works; longer: an error that says how long. git-lfs waits (R) |
| batch answers 502, 503, 504 | up to 3 tries (allowed by D; git-lfs gives up at once, R) |
| batch 401, 403, 404, 413, 422, 501, 507, 509, other | an error in our words with the server's `message` beneath; 413: half as many objects, once |
| **silence** | the engine's own limits (30 s to connect, 120 s without a byte, `set_network_timeouts`), for each read. A silent server is not asked a second time. A slow server that sends something is never cut off. git-lfs ends a silent request after 30 s and asks again: 3 requests in 75 s, then the run was stopped (R) |
| one object fails for good | the others are finished and kept. The error names up to 3 files, how many more, and how many arrived; the next try asks only for what is missing |
| disk full while writing | all transfers stop; our part files are removed, because they are what fills the disk |

**Cancel.** Asked at every piece, and by a small thread that ends the sockets of the operation (`Agent::shutdown`, S), so a silent server does not hold it. Looking up a name and connecting are not reached by that (S): the operation returns
and leaves the waiting to its thread, which ends with the 30 s limit and may touch nothing. Finished objects stay in the store, part files stay for resuming; nothing else was changed, and the text says so.

**Left-over part files:** a finished object removes its part; parts older than 7 days go at the next download, only names of ours, only when no process holds them.

## 7. Code

`lfs/endpoint.rs` (address, `.lfsconfig`), `lfs/batch.rs` (body and answer, no network), `lfs/http.rs` (trait `Http` with one method, `send`; the `ureq` one; origins, redirects, sign-in), `lfs/fetch.rs` (order, side by side, tries), `lfs/part.rs` (part file).
Tests give an `Http` or a server on 127.0.0.1; without either, the tests' `Git` refuses every other host, so that no test reaches a real network. Seams: one call before the proof, one in `network_pull.rs`, one after the clone's checkout.
No new package: `ureq` 3.6.0 and `rustls` 0.23.48 are locked already; `rustls-platform-verifier` 0.7.1 too, if the connector needs it by name.

## 8. Tests

Twins with git-lfs: request bodies, address from each setting, store tree, files after switch, pull and clone. A Rust server with every fault of sections 2, 5 and 6, each asked: **is the store free of anything wrong, are files, index and
references as before, does it end?** Two servers for origins: every request is recorded, and no secret may be at the wrong one. A search for the secrets in every error, notice and log line of the whole suite. Kill at each failpoint
of section 5. `git` and `git-lfs` first in PATH that record and fail. Not testable here: Windows, macOS, real servers, a company's proxy.

## 9. Decided (coordinator, 2026-12-24)

1. A clone whose large files could not be downloaded **succeeds**, with a notice of its own type and the button "Download LFS files" (the function is made here, the button by the app's lane).
   **After a restart** the app finds it again without reading every file (P): a file that is still a pointer has in the index the size of the pointer, under 1,024 bytes, and its blob is one. So only entries with `filter=lfs` and a size below that limit are
   looked at, blobs only, no working file. A clean status proves the rest. The function gives the number of files and the first names, together with the status that is read anyway.
2. SSH remotes before `git-lfs-authenticate`: the https address with that host's sign-in. The dialog says that it is for large files and names the host.
3. The extra headers and the headers of the answer are dropped on another origin.
4. All tests that a secret goes nowhere but to its place are in one file, `tests/native_lfs_secrets.rs`.
