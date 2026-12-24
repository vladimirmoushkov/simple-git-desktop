# Which `http.<url>.<key>` counts for an address

Behaviour sheet for an independent author. From runs of Git 2.56.1 and `git help config` (the section `http.<url>.*`); nothing here
is from Git's source. Asked with `git config --get-urlmatch http.proxy <address>`, and for fifteen pairs also with a real `git ls-remote`
through a recording proxy: both chose the same. Twin: `native_url_settings.rs`, every printable sign and 1,000 combinations put
together by chance included. All runs were repeated on 2026-12-23 with the full path of a Git that says `git version 2.56.1`: the
first ones had asked 2.34.1, which allows no `_` in a host. That was the only difference between the two.

**Where it is asked.** One function, `fitting(settings: Vec<Setting>, url: &str) -> Vec<Setting>` in
`crates/sgd_core/src/network_policy/url_settings.rs`, called in `proxy.rs` for `http.proxy` and in `network_policy.rs` for every other
`http.<key>`. It gets all settings of one key in the order of the configuration; `Setting::middle` holds the bytes between the
quotes, or `None` for `http.<key>`. It gives back those that count for `url`, unchanged and in the same order (section 4); a
caller that wants one value takes the last. It never fails. The unit test `an_address_pattern_fits_as_git_fits_it` in that file
asks the function itself. `url` is the address after `insteadOf`, and may have a user and a password.

`E` is `https://ex.test`. "Yes" means that the setting counts for the address.

## 1. What is compared

| Part | Rule | Runs |
| --- | --- | --- |
| scheme | any letters, else equal | `HTTPS://EX.test` for `E/a`: yes. `http://ex.test` for `E/a`: no |
| user | none in the setting: any address. One in the setting: the address must have the same one, capitals count | (an empty name before the `@` is a name, too) `https://bob@ex.test` for `E`: no; for `https://BOB@ex.test`: no |
| password | never compared, on either side, but a broken `%` in it makes the whole address none (section 3) | `https://bob:x@ex.test` for `https://bob:y@ex.test`: yes |
| host | letters, digits, `-`, `_`, the dots and `[ ] :`; capitals don't count; part by part between the dots; `*` is exactly one whole part, in any place | `https://*.ex.test` for `https://a.ex.test`: yes; for `E` and `https://b.a.ex.test`: no. `https://*` for `https://localhost`: yes. `https://e*.test`, `https://*x.test`: never |
| port | equal, where the scheme's own one may be left out; zeros in front don't count; `:` alone is none | `E:0443`, `E:`, `E:443` for `E`: yes. `E` for `E:8080`: no. A `*` in the host does not stand for a port |
| path | the setting's path is the address's, or whole folders at its start; capitals count; one `/` at the end does not | `E/a` and `E/a/` for `E/a`, `E/a/`, `E/a/b`: yes; for `E/ab`: no; `E/a` for `E/a.git`: no |
| query, fragment | part of the last piece of the path, and an address may have both; `E?q` is `E/?q` | `E` for `E/a#f`, `E#f` and `E?q`: yes. `E/a` for `E/a?q=1` and `E/a#f`: no. `E/a?q=1` for itself and for `E/a?q=1/b`: yes; for `E/a?q=1&r`: no. `/../` behind the `?` stays |

Only `http` and `https` have a port of their own here: `ssh://ex.test:22` is not `ssh://ex.test`, and `git://` and `ftp://` are alike.

## 2. Spellings of one address

These hold for the setting and for the address alike.

- `%` and two digits, in the user's name and the path: the same as the sign written plainly (`%61` is `a`, `%7e` is `~`, `%20` a
  blank, `%C3%A9` is `é`), for every sign but these: `! $ & ' ( ) * + , : ; = @ [ ]` and `/ ? # %`. For those the two are different:
  `a%2fb` is not `a/b`, `%40` not `@`. Small and capital digits are the same (`%2f`, `%2F`). (Asked for each printable sign.)
- `.` and `..` in the path mean what they mean in a path, also when written as `%2e`: `E/a/../b` is `E/b`, `E/a/..` is `E/`.
- `//` stays: `E//a` is not `E/a`. Of several slashes at the end of a setting only one says nothing: `E/a//` fits `E/a/`
  and `E/a//b`, not `E/a` or `E/a/b`; in the same way `E//` fits `E`, not `E/a`.
- A `.` or `..` at the very end leaves no slash of its own: `E/x//.` is `E/x/`, `E/x/..` is `E/`.
- Behind the first `?` or `#` a slash separates as everywhere, but `.` and `..` mean nothing there.
- In the host, `%` is not allowed; `[::1]` is compared as text (`[0::1]` is another one).

## 3. What is no address

`..` above the top, `%` without two digits (in the password, too), a port of 0 or above 65535 or with letters, any other sign in
the host (`!`, a blank, `%`, a second `@`, a byte above 127), no `://`, no host (except `file:///`), a blank at the front, a
scheme that begins with a digit; in an address also `*` in the host.

- A setting that is none is passed over without a word.
- For an address that is none, no `http.<url>.*` counts, and `http.<key>` still does: with a real connection too. (Only
  `--get-urlmatch` ends with an error.)

## 4. Which of several counts

A setting is left out when one that stands before it is closer. So for a key with one value the closest counts, wherever it stands,
and of equally close ones the last; for a key with many values (`http.extraHeader`) all that are not left out count, in their order:
the general one before `http.<E>` counts beside it, but not when it stands behind (`native_http_settings.rs`,
`a_server_receives_the_extra_headers_git_sends`). Closer is

1. the longer host, counted in characters as the setting has it, `*` as one: `https://longname.*.com` before `https://*.b.com`, and
   `https://*.b.com` is as close as `https://a.b.com`. It goes before a longer path: `https://ex.test` before `https://*.test/a`;
2. the longer path; spellings of one path (section 2) are equally long, and a `/` at the end does not count:
   `E/%61` and `E/a` are equal, so are `E/x/../a` and `E/a`;
3. the one with a user. A longer path goes before it: `E/a` before `https://bob@ex.test`.

The port does not count (`E:443` and `E` are equal), nor does the length of a password. `http.<key>` is behind every `http.<url>.<key>`
that fits.

## 5. A dot at the end of the host

One dot at the end is not compared, on either side, also behind a `*`; `ex.test..` is another host. For the length in section 4 the dot
counts: `https://ex.test.` goes before `https://ex.test`.

The twin and the generated test beside the function ask more than 4,000 questions, and the engine answers all of them as Git does.
