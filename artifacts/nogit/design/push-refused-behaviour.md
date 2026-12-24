# A push that is refused by its own request: what Git does (2.56.1)

A server can be open for reading and ask for a sign-in only when objects are sent. The list of references then comes without a
question, and the 401 is the answer to the request with the push. This sheet says what `git push` does there. It is from runs of
Git 2.56.1 (Linux, http, 24 December 2026) against a server and a proxy made for it, which wrote down each request with its size,
its sign-in and its connection. "The pack is built" counts the starts of `pack-objects` in Git's own trace.

Not run: https, NTLM and Kerberos, Git on Windows or macOS.

## Two ways

| | what is sent |
| --- | --- |
| **small** (a push of 532 bytes) | the whole push in one request with its length |
| **large** (3 MB) | a request of 4 bytes first; when that was answered with 200, the push once, in chunks |

The pack was built once in every run, whatever the answers were.

## The cases, each with a small and a large push

| the push request is answered | small | large | end |
| --- | --- | --- | --- |
| 401; a helper has the sign-in | the push, 401; the same bytes with the sign-in | 4 bytes, 401; 4 bytes with the sign-in; the push | arrives, the helper is told to store it |
| 401; no sign-in anywhere | the push, 401 | 4 bytes, 401 | exit 1 |
| 401; the helper has a wrong one | the push twice, 401 twice | 4 bytes twice, 401 twice | exit 1, the helper is told to erase it |
| 401; the sign-in is in the address | as with a helper | as with a helper | arrives, the helper is told to store it |
| 401 always, also to the right sign-in | the push twice | 4 bytes twice | exit 1, the helper is told to erase it |
| 401 before the body is read, connection closed | the push again on a new connection | 4 bytes again on a new connection, then the push | arrives |
| 403 | the push once | 4 bytes once | exit 1, nobody is asked |
| 403 before the body is read, connection closed | the push once | 4 bytes once | exit 1, nobody is asked |
| 407; the sign-in is in the proxy's address | the push, 407; the push with it | 4 bytes, 407; 4 bytes with it; the push | arrives, the helper is told to store it |
| 407; only a helper has the sign-in | the push once | 4 bytes once | exit 1, the helper is not asked |
| 407; no sign-in | the push once | 4 bytes once | exit 1 |

So: one question per push, at most one repetition, and a large pack is never sent before the sign-in is settled. The first
request never carries the sign-in, also when it is in the address.

After most refusals Git prints "Everything up-to-date" below its error. That is wrong, and not copied.

## Where small ends: `http.postBuffer`

| `http.postBuffer` | what happened |
| --- | --- |
| not set (1 MiB) | 982,726 bytes went as one request, 982,825 as 4 bytes and chunks |
| 200000 | 134,468 as one request, 134,569 as 4 bytes and chunks |
| 1, 1000, 65535, 65536, 0 | always 4 bytes and chunks, also for a push of 530 bytes (tried with 1) |
| -1 | the same, with "warning: negative value for http.postBuffer; defaulting to 65520" |
| 5m, 5M | 3.1 MB as one request |
| 100m | 21 MB as one request, and all of it twice after the 401 |
| 3g | accepted (tried with a push of 530 bytes) |
| empty, `lots`, `1.5m` | exit 128 before anything is built or sent: "bad numeric config value" |

The step comes about 65,500 to 65,850 bytes below the value. From -1's warning, a value below 65,520 may count as 65,520; the runs
do not prove it, they only fit it.

## What the engine is to do

The same two ways, so that a refused push is told as refused and one that can be signed in arrives. Different on purpose: at most
16 MiB are kept in memory, whatever `http.postBuffer` says. The step comes at the value itself; a push just below it then goes out in one
request where Git sends two.
