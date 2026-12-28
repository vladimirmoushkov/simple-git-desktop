//! The fetch rules of the remotes as Git applies them to a branch, whatever bytes a remote's name has: a remote that
//! libgit2 cannot open by its name still counts where a branch must belong to one remote only.
//!
//! What was run to know it: `artifacts/nogit/design/negative-rules-behaviour.md` (the ids n02, u3 … are its lines and those of
//! `auto-setup-merge-behaviour.md`). A [`Table`] keeps what the settings say and answers one question at a time, because the
//! same negative rule means another thing for a branch that is looked for, for a reference and for a prune.

use crate::config_value::{Choose, Read, Setting, Unusable, Why, all, settings, shown, shown_address};
use crate::object_id::Format;
use crate::process::git_error;
use anyhow::Result;
use git2::Repository;
use std::collections::HashMap;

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

/// Where a name leads by the rules of one remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    At(Vec<u8>),
    /// A negative rule takes the name out.
    Withheld,
    Nothing,
}

/// A value of `remote.<name>.fetch` or `.push` that is no rule. Git stops wherever it reads the remotes, whichever it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoRule(String);

impl NoRule {
    fn of(text: &[u8]) -> NoRule {
        // (an address can have been pasted here: never its password, and nothing that moves a cursor)
        let text = String::from_utf8_lossy(text);
        let shown = crate::config_value::without_sign_in(&text);
        NoRule(
            shown.chars().flat_map(|c| if c.is_control() { c.escape_default().collect() } else { vec![c] }).collect(),
        )
    }
}

impl std::fmt::Display for NoRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid refspec '{}'", self.0)
    }
}

impl From<NoRule> for anyhow::Error {
    fn from(bad: NoRule) -> anyhow::Error {
        git_error(format!("fatal: {bad}"), 128)
    }
}

struct Rule {
    from: Vec<u8>,
    /// None: what is fetched is stored nowhere, and a later rule may say where. Empty (`refs/heads/side:`): nowhere, and that
    /// is the answer.
    to: Option<Vec<u8>>,
}

impl Rule {
    fn is_pattern(&self) -> bool {
        self.from.contains(&b'*')
    }

    /// The remote's branch that this rule writes to `place`.
    fn writes(&self, place: &[u8]) -> Option<Vec<u8>> {
        match self.to.as_deref()? {
            to if self.is_pattern() => other_side(to, &self.from, place),
            to => (to == place && !place.is_empty()).then(|| self.from.clone()),
        }
    }
}

/// `@` alone is HEAD.
fn unabridged(name: &[u8]) -> &[u8] {
    if name == b"@" { b"HEAD" } else { name }
}

/// What a negative rule names, if it is one.
fn negative(text: &[u8], ids: Format) -> Option<std::result::Result<&[u8], NoRule>> {
    let name = text.strip_prefix(b"^")?;
    let is_id = name.len() == ids.zero_hex().len() && name.iter().all(u8::is_ascii_hexdigit);
    Some(if is_id || !is_a_side(name) { Err(NoRule::of(text)) } else { Ok(unabridged(name)) })
}

/// Whether `text` can be a value of `remote.<name>.push`. What is pushed may be any expression (`HEAD~1:refs/heads/x`) when it
/// is said where to.
fn check_push(text: &[u8], ids: Format) -> std::result::Result<(), NoRule> {
    if let Some(name) = negative(text, ids) {
        return name.map(drop);
    }
    let rest = text.strip_prefix(b"+").unwrap_or(text);
    let stars = |name: &[u8]| name.contains(&b'*');
    let fits = match rest.iter().rposition(|byte| *byte == b':') {
        _ if rest == b":" => true,
        Some(at) => {
            let (from, to) = (&rest[..at], &rest[at + 1..]);
            is_a_side(to) && to != b"@" && stars(from) == stars(to) && (!stars(from) || is_a_side(from))
        }
        None => is_a_side(rest),
    };
    if fits { Ok(()) } else { Err(NoRule::of(text)) }
}

/// Whether every fetch and push rule of every remote is one. Git reads them all before it looks at what one branch follows, and
/// stops at the first that is none, also for a branch that follows nothing.
pub(crate) fn check_all(config: &git2::Config, ids: Format) -> std::result::Result<(), Unclear> {
    for (key, what) in [("fetch", "fetch"), ("push", "push")] {
        for value in settings(config, "remote", key)? {
            let Some(remote) = value.middle.as_deref() else { continue };
            let text = value.bytes()?;
            let checked = if key == "push" { check_push(text, ids) } else { Table::read([text], ids).map(drop) };
            checked.map_err(|rule| {
                let remote = shown_address(&String::from_utf8_lossy(remote)).escape_debug().to_string();
                Unclear::Rule { remote, what, rule }
            })?;
        }
    }
    Ok(())
}

/// The fetch rules of one remote. It is made once and only asked afterwards. The sheet `negative-rules-behaviour` says what a
/// negative rule takes out, and that depends on what is asked (`tests/native_tracking_behaviour.rs`).
#[derive(Default)]
pub(crate) struct Table {
    rules: Vec<Rule>,
    withheld: Vec<Vec<u8>>,
}

impl Table {
    pub fn read<'a>(texts: impl IntoIterator<Item = &'a [u8]>, ids: Format) -> std::result::Result<Table, NoRule> {
        let mut table = Table::default();
        for text in texts {
            let bad = || NoRule::of(text);
            if let Some(name) = negative(text, ids) {
                table.withheld.push(name?.to_vec());
                continue;
            }
            let text = text.strip_prefix(b"+").unwrap_or(text);
            let colon = text.iter().rposition(|byte| *byte == b':');
            let (from, to) = colon.map_or((text, None), |at| (&text[..at], Some(&text[at + 1..])));
            let side = |name: &[u8]| name.is_empty() || is_a_side(name);
            let stars = |name: &[u8]| name.contains(&b'*');
            if !side(from) || !to.is_none_or(side) || to == Some(b"@") || stars(from) != to.is_some_and(stars) {
                return Err(bad());
            }
            table.rules.push(Rule { from: unabridged(from).to_vec(), to: to.map(<[u8]>::to_vec) });
        }
        Ok(table)
    }

    fn withholds(&self, name: &[u8]) -> bool {
        self.withheld.iter().any(|pattern| other_side(pattern, pattern, name).is_some())
    }

    /// Whether a negative rule holds its hand over `name`: a prune leaves the reference, and it's no copy of anything. It does
    /// where a pattern writes the reference from a branch that is taken out (n02), and where a rule names it as a branch to
    /// fetch and it's taken out itself, so a local branch under its server's name stays (s1). What a rule writes under
    /// another name isn't covered: a prune deletes it (n09).
    pub fn keeps(&self, name: &[u8]) -> bool {
        if self.withholds(name) && self.rules.iter().any(|rule| rule.from == name) {
            return true;
        }
        let patterns = self.rules.iter().filter(|rule| rule.is_pattern());
        patterns.filter_map(|rule| rule.writes(name)).any(|source| self.withholds(&source))
    }

    /// The reference the remote's branch `source` is stored in. A negative rule counts where another rule names the branch
    /// (n09), and where the branch's own name is one that a pattern writes, as in a mirror (n14): both are what `keeps` says.
    /// Beside any other pattern the old reference is still found (n02).
    pub fn stored(&self, source: &[u8]) -> Found {
        if self.keeps(source) {
            return Found::Withheld;
        }
        let place = self.rules.iter().find_map(|rule| match rule.to.as_deref()? {
            to if rule.is_pattern() => other_side(&rule.from, to, source),
            to => (rule.from == source).then(|| to.to_vec()),
        });
        place.filter(|place| !place.is_empty()).map_or(Found::Nothing, Found::At)
    }

    /// The remote's branch the reference `place` is a copy of: by the first rule that writes it (u3).
    pub fn source(&self, place: &[u8]) -> Found {
        if self.keeps(place) {
            return Found::Withheld;
        }
        let source = self.rules.iter().find_map(|rule| rule.writes(place));
        source.map_or(Found::Nothing, Found::At)
    }
}

/// Whether one side of a rule can be this: a name as `git check-ref-format --allow-onelevel --refspec-pattern` takes it, which
/// needn't begin with `refs/`, with one `*` at most.
fn is_a_side(name: &[u8]) -> bool {
    let odd = |byte: &u8| *byte <= b' ' || *byte == 0x7f || b"~^:?[\\".contains(byte);
    let has = |two: &[u8]| name.windows(2).any(|pair| pair == two);
    let part = |part: &[u8]| !part.is_empty() && !part.starts_with(b".") && !part.ends_with(b".lock");
    !name.iter().any(odd)
        && !has(b"..")
        && !has(b"@{")
        && !name.ends_with(b".")
        && name.iter().filter(|byte| **byte == b'*').count() <= 1
        && name.split(|byte| *byte == b'/').all(part)
}

/// Asks the rules of every remote, in the order of the configuration, and gives the ones that have an answer.
fn ask(config: &git2::Config, ids: Format, operation: &str, question: impl Fn(&Table) -> Found) -> Result<Vec<Mapped>> {
    check_all(config, ids)?;
    let values = settings(config, "remote", "fetch").unsupported(operation)?;
    let mut remotes: Vec<(&[u8], Vec<&[u8]>)> = Vec::new();
    for value in &values {
        let Some(name) = value.middle.as_deref() else { continue };
        let text = value.bytes().unsupported(operation)?;
        match remotes.iter_mut().find(|(known, _)| *known == name) {
            Some((_, texts)) => texts.push(text),
            None => remotes.push((name, vec![text])),
        }
    }
    let mut found = Vec::new();
    for (name, texts) in remotes {
        if let Found::At(reference) = question(&Table::read(texts, ids)?) {
            found.push(Mapped { remote: name.to_vec(), reference });
        }
    }
    Ok(found)
}

/// For each remote (in the order of the configuration) that stores its branch `source` anywhere: where.
pub(crate) fn tracking_refs_of(
    config: &git2::Config,
    ids: Format,
    source: &str,
    operation: &str,
) -> Result<Vec<Mapped>> {
    ask(config, ids, operation, |table| table.stored(source.as_bytes()))
}

/// For each remote whose rules write the reference `place`: the remote's branch it is.
pub(crate) fn sources_of(config: &git2::Config, ids: Format, place: &str, operation: &str) -> Result<Vec<Mapped>> {
    ask(config, ids, operation, |table| table.source(place.as_bytes()))
}

/// Why it can't be said what a branch follows.
#[derive(Debug, Clone)]
pub(crate) enum Unclear {
    /// A rule of this remote is none; `what` is `fetch` or `push`.
    Rule {
        remote: String,
        what: &'static str,
        rule: NoRule,
    },
    Setting(Unusable),
}

impl Unclear {
    /// What a person is told who sees a checkout without its upstream. None where the settings cannot be read at all.
    pub fn shown(&self) -> Option<String> {
        match self {
            Unclear::Rule { remote, what, rule } => {
                Some(format!("the remote {remote} has an invalid {what} setting ({rule})"))
            }
            Unclear::Setting(Unusable { setting, why: Why::NoValue }) => {
                Some(format!("the setting {setting} has no value"))
            }
            Unclear::Setting(Unusable { setting, why: Why::NotText }) => {
                Some(format!("the value of the setting {setting} is not UTF-8 text"))
            }
            Unclear::Setting(_) => None,
        }
    }
}

impl From<Unusable> for Unclear {
    fn from(setting: Unusable) -> Unclear {
        Unclear::Setting(setting)
    }
}

impl std::fmt::Display for Unclear {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unclear::Rule { remote, what, rule } => write!(f, "fatal: {rule} (a {what} rule of the remote '{remote}')"),
            Unclear::Setting(setting) => setting.fmt(f),
        }
    }
}

impl From<Unclear> for anyhow::Error {
    fn from(why: Unclear) -> anyhow::Error {
        git_error(why.to_string(), 128)
    }
}

/// What the local branches follow. The rules of a remote are read once, for all branches that follow it.
pub(crate) struct Upstreams<'c> {
    repo: &'c Repository,
    config: &'c git2::Config,
    /// Whether every rule of every remote is one.
    sound: std::result::Result<(), Unclear>,
    ids: Format,
    /// The settings of all branches, when all are going to be asked about: `remote`, and `merge`.
    known: Option<[Vec<Setting>; 2]>,
    tables: HashMap<Vec<u8>, std::result::Result<Table, Unclear>>,
}

impl<'c> Upstreams<'c> {
    /// For a question or two.
    pub fn of_one(repo: &'c Repository, config: &'c git2::Config, ids: Format) -> Upstreams<'c> {
        Upstreams { repo, config, sound: check_all(config, ids), ids, known: None, tables: HashMap::new() }
    }

    /// For the list of branches.
    pub fn of_all(
        repo: &'c Repository,
        config: &'c git2::Config,
        ids: Format,
    ) -> std::result::Result<Upstreams<'c>, Unclear> {
        // (stable: the values of one branch stay in the order Git reads them)
        let sorted = |key| {
            settings(config, "branch", key).map(|mut found| {
                found.sort_by(|a, b| a.middle.cmp(&b.middle));
                found
            })
        };
        let known = Some([sorted("remote")?, sorted("merge")?]);
        Ok(Upstreams { known, ..Upstreams::of_one(repo, config, ids) })
    }

    fn values(&self, branch: &str, which: usize) -> std::result::Result<Vec<Setting>, Unclear> {
        let Some(known) = &self.known else {
            return Ok(all(self.config, &format!("branch.{branch}.{}", ["remote", "merge"][which]))?);
        };
        let name = |setting: &Setting| setting.middle.as_deref().unwrap_or_default().cmp(branch.as_bytes());
        let from = known[which].partition_point(|setting| name(setting).is_lt());
        Ok(known[which][from..].iter().take_while(|setting| name(setting).is_eq()).cloned().collect())
    }

    /// The reference `<branch>@{upstream}` stands for, whether or not it is there: by the last `remote` and the first `merge`.
    /// None where Git has none: nothing is followed, there is no such remote, or no rule stores what is followed.
    pub fn of(&mut self, branch: &str) -> std::result::Result<Option<String>, Unclear> {
        self.sound.clone()?;
        let (remotes, merges) = (self.values(branch, 0)?, self.values(branch, 1)?);
        let (Some(remote), Some(merge)) = (remotes.last(), merges.first()) else { return Ok(None) };
        let (name, merge) = (remote.bytes()?, merge.text()?);
        if name == b"." {
            return Ok(Some(self.here(merge)));
        }
        if name.is_empty() {
            return Ok(None);
        }
        let remote = remote.text()?;
        if !self.tables.contains_key(name) {
            self.tables.insert(name.to_vec(), read_table(self.config, self.ids, remote));
        }
        match &self.tables[name] {
            Err(unclear) => Err(unclear.clone()),
            Ok(table) => match table.stored(merge.as_bytes()) {
                Found::At(reference) => String::from_utf8(reference).map(Some).map_err(|_| {
                    let setting = format!("remote.{remote}.fetch");
                    Unusable { setting: shown(setting.as_bytes()), why: Why::NotText }.into()
                }),
                Found::Withheld | Found::Nothing => Ok(None),
            },
        }
    }
}

impl Upstreams<'_> {
    /// The reference of this repository a `merge` stands for, which may be short (`main`). One that is not there, or that could
    /// be two, stays as it is written, and is gone.
    fn here(&self, merge: &str) -> String {
        let merge = if merge == "@" { "HEAD" } else { merge };
        let places = ["", "refs/", "refs/tags/", "refs/heads/", "refs/remotes/"];
        let mut names: Vec<String> = places.iter().map(|place| format!("{place}{merge}")).collect();
        names.push(format!("refs/remotes/{merge}/HEAD"));
        let mut found = names.iter().filter_map(|name| self.repo.find_reference(name).ok()?.resolve().ok());
        match (found.next(), found.next()) {
            (Some(one), None) => one.name().map_or_else(|_| merge.to_string(), String::from),
            _ => merge.to_string(),
        }
    }
}

fn read_table(config: &git2::Config, ids: Format, remote: &str) -> std::result::Result<Table, Unclear> {
    let rules = all(config, &format!("remote.{remote}.fetch"))?;
    let texts = rules.iter().map(Setting::bytes).collect::<Read<Vec<&[u8]>>>()?;
    let remote = shown_address(remote).escape_debug().to_string();
    let named = |rule| Unclear::Rule { remote, what: "fetch", rule };
    Table::read(texts, ids).map_err(named)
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

    /// Each line was run with Git 2.56.1 (`git rev-parse main@{upstream}` with that value beside a rule in order).
    #[test]
    fn what_is_no_rule() {
        let read = |text: &str| Table::read([text.as_bytes()], Format::Sha1).map(|_| ());
        let id = "1".repeat(40);
        for rule in ["^HEAD", "^@", "^-x", "^side", "^*", "^+", "^+refs/heads/a", "+", ":", "", ":refs/remotes/two/x"] {
            assert_eq!(read(rule), Ok(()), "{rule}");
        }
        for rule in [&format!("^{}", &id[1..]), &format!("^{}*", &id[1..]), &format!("^{}", "1".repeat(64)), &id] {
            assert_eq!(read(rule), Ok(()), "{rule}");
        }
        let odd = ["a*b*", "side:", ":", "a..b", "a b", "side.lock", "refs/heads/", "/x", "^a", "~x", "", &id];
        for rule in odd.map(|name| format!("^{name}")).iter().chain(&["A".repeat(40)].map(|id| format!("^{id}"))) {
            assert!(read(rule).is_err(), "{rule}");
        }
        for rule in ["refs/heads/*", "refs/heads/*:x", "a*b*:c*d*", "refs/heads/a b:refs/x", "a/*:b/a..b*"] {
            assert!(read(rule).is_err(), "{rule}");
        }
    }

    #[test]
    fn what_is_no_rule_is_shown_without_a_password() {
        let shown = NoRule::of(b"^https://me:secret@host/a\x1b[1m\n").to_string();
        assert!(!shown.contains("secret") && !shown.contains(char::is_control) && shown.contains("host/a"), "{shown}");
    }

    /// Lines that no twin has, run with Git 2.56.1.
    #[test]
    fn a_negative_rule_beside_other_patterns() {
        let table = |rules: &[&str]| Table::read(rules.iter().map(|rule| rule.as_bytes()), Format::Sha1).unwrap();
        let (all, side, place) = ("+refs/heads/*:refs/remotes/two/*", b"refs/heads/side", b"refs/remotes/two/side");
        let at = |name: &[u8]| Found::At(name.to_vec());
        for (rules, stored, source) in [
            (vec!["+refs/heads/s*:refs/heads/s*", all, "^refs/heads/side"], Found::Withheld, Found::Withheld),
            (vec!["+refs/heads/a/*:refs/heads/*", all, "^refs/heads/a/side"], Found::Withheld, at(side)),
            (vec!["+refs/heads/a/*:refs/heads/*", all, "^refs/heads/side"], at(place), Found::Withheld),
            (vec!["+refs/heads/other:refs/heads/side", all, "^refs/heads/other"], at(place), at(side)),
            (vec![all, "+refs/heads/other:refs/remotes/two/side", "^refs/heads/other"], at(place), at(side)),
            (vec!["+refs/heads/a/*:refs/remotes/two/*", all, "^refs/heads/a/side"], at(place), Found::Withheld),
            (vec!["refs/heads/side", all], at(place), at(side)),
        ] {
            assert_eq!((table(&rules).stored(side), table(&rules).source(place)), (stored, source), "{rules:?}");
        }
    }
}
