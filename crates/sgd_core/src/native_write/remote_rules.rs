//! The fetch rules of the remotes as Git applies them to a branch, whatever bytes a remote's name has: a remote that
//! libgit2 cannot open by its name still counts where a branch must belong to one remote only.

use crate::config_value::{Choose, settings};
use anyhow::Result;

/// A remote and the reference its rules map another one to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub remote: Vec<u8>,
    pub reference: Vec<u8>,
}

impl Mapped {
    /// The remote's name, or a refusal that shows it: a branch cannot be made to follow it.
    pub fn remote_name(&self, operation: &str) -> Result<String> {
        as_text(&self.remote, "remote", operation)
    }

    /// The other reference's name, or a refusal that shows it.
    pub fn reference_name(&self, operation: &str) -> Result<String> {
        as_text(&self.reference, "reference", operation)
    }
}

fn as_text(name: &[u8], what: &str, operation: &str) -> Result<String> {
    String::from_utf8(name.to_vec()).map_err(|_| {
        let name = name.escape_ascii();
        crate::process::unsupported_error(
            operation,
            format!(
                "the name of the {what} '{name}', which the branch would follow, is not UTF-8 text; nothing was changed"
            ),
        )
    })
}

/// For each remote (in the order of the configuration) that maps the remote's branch `source` anywhere: where to.
pub(crate) fn tracking_refs_of(config: &git2::Config, source: &str, operation: &str) -> Result<Vec<Mapped>> {
    mapped(config, operation, |from, to| other_side(from, to, source.as_bytes()))
}

/// For each remote whose rules write the tracking reference `tracking`: the remote's branch it is.
pub(crate) fn sources_of(config: &git2::Config, tracking: &str, operation: &str) -> Result<Vec<Mapped>> {
    mapped(config, operation, |from, to| other_side(to, from, tracking.as_bytes()))
}

/// The first rule of each remote that `side` has an answer for.
fn mapped(
    config: &git2::Config,
    operation: &str,
    side: impl Fn(&[u8], &[u8]) -> Option<Vec<u8>>,
) -> Result<Vec<Mapped>> {
    let mut found: Vec<Mapped> = Vec::new();
    for rule in settings(config, "remote", "fetch").unsupported(operation)? {
        let Some(remote) = &rule.middle else { continue };
        if found.iter().any(|mapped| mapped.remote == *remote) {
            continue;
        }
        let rule = rule.bytes().unsupported(operation)?;
        let rule = rule.strip_prefix(b"+").unwrap_or(rule);
        let Some(colon) = rule.iter().position(|byte| *byte == b':') else { continue };
        if let Some(reference) = side(&rule[..colon], &rule[colon + 1..]) {
            found.push(Mapped { remote: remote.clone(), reference });
        }
    }
    Ok(found)
}

/// `name` as the pattern `from` (with one `*`, or none) has it, written with the pattern `to`.
fn other_side(from: &[u8], to: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    let star = |pattern: &[u8]| pattern.iter().position(|byte| *byte == b'*');
    let Some(at) = star(from) else { return (from == name && !to.is_empty()).then(|| to.to_vec()) };
    let middle = name.strip_prefix(&from[..at])?.strip_suffix(&from[at + 1..])?;
    let to_at = star(to)?;
    Some([&to[..to_at], middle, &to[to_at + 1..]].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_maps_a_name_both_ways() {
        let (from, to) = (b"refs/heads/*".as_slice(), b"refs/remotes/o/*".as_slice());
        assert_eq!(other_side(from, to, b"refs/heads/a/b").unwrap(), b"refs/remotes/o/a/b");
        assert_eq!(other_side(to, from, b"refs/remotes/o/a/b").unwrap(), b"refs/heads/a/b");
        assert_eq!(other_side(to, from, b"refs/remotes/other/a"), None);
        assert_eq!(other_side(b"refs/heads/x-*-y", b"r/*", b"refs/heads/x-1-y").unwrap(), b"r/1");
        assert_eq!(other_side(b"refs/heads/aba*ba", b"r/*", b"refs/heads/aba"), None);
        assert_eq!(other_side(b"refs/heads/m", b"r/m", b"refs/heads/m").unwrap(), b"r/m");
        assert_eq!(other_side(b"refs/heads/m", b"", b"refs/heads/m"), None);
    }
}
