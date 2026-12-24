//! The address of a submodule that `.gitmodules` gives relative to the superproject's remote (`../lib.git`).
//!
//! The address says how many folders to go up and what follows. The remote has a list of places above it, and the count
//! picks one of them: nothing is cut off step by step, so no step has to remember what the one before it met.
//! What Git does: `artifacts/nogit/design/behaviour-submodule-url.md` and `tests/native_sheet_submodule_url.rs`.

use crate::process::git_error;
use crate::submodule_config::{
    is_absolute_path, is_dir_sep, starts_with_dot_dot_slash, starts_with_dot_slash, url_is_local_not_ssh,
};
use anyhow::Result;

/// The address that `address` stands for beside `remote`. `up` leads from the submodule's folder to the superproject's:
/// a remote that is itself a relative path is seen from there.
pub(crate) fn resolved(remote: &str, address: &str, up: Option<&str>) -> Result<String> {
    let (folders, rest) = folders_and_rest(address);
    let remote = without_last_separator(remote);
    let is_relative = url_is_local_not_ssh(remote) && !is_absolute_path(remote);
    let Some(place) = place_above(remote, is_relative, folders) else {
        let left = if starts_with_dot_dot_slash(remote) { ".." } else { "." };
        return Err(git_error(format!("fatal: cannot strip one component off url '{left}'"), 128));
    };
    let up = up.filter(|_| is_relative).unwrap_or_default();
    Ok([up, &place, without_last_separator(rest)].concat())
}

/// How many folders the front of `address` goes up, and what comes behind it. Later `..` stay as they are.
fn folders_and_rest(address: &str) -> (usize, &str) {
    let mut folders = 0;
    let mut rest = address;
    loop {
        if starts_with_dot_dot_slash(rest) {
            folders += 1;
            rest = &rest[3..];
        } else if starts_with_dot_slash(rest) {
            rest = &rest[2..];
        } else {
            return (folders, rest);
        }
    }
}

/// The place `folders` above `remote`, with the separator it ends with. For `h:a/b` they are `h:a/b/`, `h:a/`, `h:` and
/// then `.:`, which is what Git goes on with. The two slashes of `https://` count like any other.
fn place_above(remote: &str, is_relative: bool, folders: usize) -> Option<String> {
    let shown = if is_relative && starts_with_dot_slash(remote) { &remote[2..] } else { remote };
    // A colon separates only in front of the first slash, where a path has none that counts.
    let host = if is_relative { "" } else { shown.split(is_dir_sep).next().unwrap_or_default() };
    let last = match host.contains(':') {
        true => Some(".:"),
        // Which folder a `..` is in is not known; any other path ends in the folder it is seen from.
        false => (!(is_relative && starts_with_dot_dot_slash(remote))).then_some(""),
    };
    let text = format!("{shown}/");
    text.char_indices()
        .rev()
        .filter(|(at, c)| is_dir_sep(*c) || (*c == ':' && *at < host.len()))
        .map(|(at, _)| &text[..=at])
        .chain(last)
        .nth(folders)
        .map(str::to_string)
}

fn without_last_separator(text: &str) -> &str {
    text.strip_suffix(is_dir_sep).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_above_a_remote_can_be_reached_and_none_beyond() {
        let places = |remote: &str| {
            let above = |folders| resolved(remote, &format!("./{}x", "../".repeat(folders)), Some("up/"));
            (0..).map_while(|folders| above(folders).ok()).collect::<Vec<_>>()
        };
        assert_eq!(places("https://h/a/"), ["https://h/a/x", "https://h/x", "https://x", "https:/x", "https:x", ".:x"]);
        assert_eq!(places("h:a/b"), ["h:a/b/x", "h:a/x", "h:x", ".:x"]);
        assert_eq!(places("/a"), ["/a/x", "/x", "x"]);
        assert_eq!(places("./a/c:d"), ["up/a/c:d/x", "up/a/x", "up/x"]);
        assert_eq!(places("../../a"), ["up/../../a/x", "up/../../x", "up/../x"]);
        assert_eq!(places("./../a"), ["up/../a/x", "up/../x", "up/x"]);
        assert_eq!(places(".."), ["up/../x", "up/x"]);
    }

    #[test]
    fn text_beyond_ascii_is_never_cut_inside_a_letter() {
        assert_eq!(resolved("h:\u{e4}/\u{df}", "../\u{fc}/", None).unwrap(), "h:\u{e4}/\u{fc}");
        assert_eq!(resolved("", "./", None).unwrap(), "/");
    }
}
