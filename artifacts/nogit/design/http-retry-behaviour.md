# A server that limits requests (429): `http.maxRetries`, `http.retryAfter`, `http.maxRetryTime`

What Git 2.56.1 does, from runs alone (each printed its version; Linux, plain http, a server that answers as planned). The twin is
`crates/sgd_core/tests/native_http_retries.rs`; the rules are in `network_retry.rs`.

## Which question is asked again

- Only the first question of a connection, the GET for the references, and only after 429. 500, 503 and every other status end the
  operation, with a `Retry-After` too. A POST (the transfer of a fetch, a clone or a push) is never sent again.
- Without `http.maxRetries` nothing is asked again.
- `http.maxRetries = N` means N questions in all. After the last one: `fatal: rate limited by '<url>/', please try again in N seconds`
  when the server named a time, else `... please try again later`; this comes before any look at how long the wait would be. So with 1
  nothing is asked again, and only the message is another one. Below 0: without an end, and without a pause.
- The count goes on over a 401 and over a redirect.
- A 429 of a proxy to CONNECT is not asked again. A proxy that answers a plain http GET itself counts as the server. 407 and 401
  with a `Retry-After`: no wait.

## How long the wait is

1. What the server names, when that is above 0. The header's value starts with a number (blanks and `+` before it are allowed, what
   follows does not count: `1.5`, `1s`, `1, 2` are 1), or it is a date: `Sun, 06 Nov 1994 08:49:37 GMT`, `Sunday, 06-Nov-94 ...`,
   `Sun Nov  6 08:49:37 1994`, with `+0100` in place of `GMT`, or without a zone. Of two headers the last one counts.
2. Else (no header, 0, below 0, a date that is past, unreadable, 20 digits or more) `http.retryAfter`, 0 when it is not set. Below 0
   the operation ends with the plain error for 429.

A wait longer than `http.maxRetryTime` (300 when it is not set; as long as that is allowed) is not begun, and the operation ends.
The limit is for one wait, not for all together. A wait of 0 is no wait.

## How the settings are read

- `http.<url>.<key>` counts for all three, as in `http-url-settings-behaviour.md`. The last value counts, but every one that fits is
  read: one that is no number ends the operation before anything is sent, also when a good one follows or the variable is set.
- A number is decimal, `0x...` or `0...`, with a sign and `k`, `m` or `g`, blanks only before it, and fits 32 bits:
  `fatal: bad numeric config value 'x' for 'http.maxretries': invalid unit`, or `out of range`. No value and an empty one are errors.
- `GIT_HTTP_MAX_RETRIES`, `GIT_HTTP_RETRY_AFTER` and `GIT_HTTP_MAX_RETRY_TIME` count before the settings. They are plain decimal
  numbers, blanks and a sign allowed before; only the lower 32 bits count. One that is no number (an empty one too) gives a warning, and
  the setting counts.

## Where the engine differs, on purpose

- From the fourth question on two of them are at least a second apart, unless `http.maxRetryTime` is 0. Git asked some thousand
  times a second with `http.maxRetries = -1`.
- The whole operation begins again, from the address in the configuration: a redirect is followed anew, where Git asks its target
  only. A `Retry-After` of the redirect itself does not count (Git remembers it for a 429 without one).
- When a fetch needs a second connection for tags and that one gets the 429, the fetch begins again.
- A header longer than 64 characters or with one that is not printable counts as none.
- The clone and the fetch of a submodule are not repeated: they are steps inside a longer write, whose lock would be held.
- On Windows a 429 behind a proxy for https is not repeated: it can't be told from the proxy's own.

## Newer Git

2.98.0 reads `http.maxRetries = 3` as three repeats, so four questions; waits 10 seconds where nobody names a time; repeats the
POST of a fetch or clone too (never that of a push); and has `http.retryStatusCodes` for other statuses, 503 for one.
