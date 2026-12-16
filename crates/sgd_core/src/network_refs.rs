//! Reference updates of the built-in fetch: which local references a fetch changes and why a change is refused
//! (`fetch.c` of Git: `get_ref_map`, `update_local_ref`, `prune_refs`), and the one atomic transaction that applies
//! them. libgit2 only downloads the objects; this is the part that decides what the references become.

use anyhow::Result;
use git2::{Oid, Repository, Signature};
use std::collections::HashSet;

/// One entry of a remote's reference advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteRef {
    pub name: String,
    pub oid: Oid,
    /// The branch a symbolic reference (HEAD) points at.
    pub symref_target: Option<String>,
    /// Whether the name was valid text. A name that is not UTF-8 is carried with replacement characters, to be shown;
    /// a reference of it cannot be written exactly, so a fetch leaves it out and says so.
    pub valid_text: bool,
}

/// `[+]src[:dst]` of a fetch refspec, with at most one `*` on each side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spec {
    pub force: bool,
    pub src: String,
    pub dst: Option<String>,
    /// `^src`: references that match are left out of the fetch (and of what prune removes).
    pub negative: bool,
}

impl Spec {
    pub fn parse(text: &str) -> Option<Spec> {
        if let Some(rest) = text.strip_prefix('^') {
            // a negative refspec has a source only, which may contain one `*`
            return (!rest.is_empty() && !rest.contains(':') && rest.matches('*').count() <= 1).then(|| Spec {
                force: false,
                src: rest.to_string(),
                dst: None,
                negative: true,
            });
        }
        let (force, rest) = match text.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (src, dst) = match rest.split_once(':') {
            Some((src, dst)) => (src, (!dst.is_empty()).then(|| dst.to_string())),
            None => (rest, None),
        };
        if src.is_empty() {
            return None;
        }
        let spec = Spec { force, src: src.to_string(), dst, negative: false };
        if spec.src.matches('*').count() > 1
            || spec.dst.as_ref().is_some_and(|dst| dst.matches('*').count() != spec.src.matches('*').count())
        {
            return None;
        }
        Some(spec)
    }

    /// Whether the reference `name` is one this refspec's source selects.
    pub fn selects(&self, name: &str) -> bool {
        self.capture(name).is_some()
    }

    pub fn is_glob(&self) -> bool {
        self.src.contains('*')
    }

    /// Whether this is a negative refspec that leaves `name` out.
    pub fn excludes(&self, name: &str) -> bool {
        self.negative && self.capture(name).is_some()
    }

    /// The part of `name` the `*` of the source stands for; `Some("")` for an exact match.
    fn capture<'n>(&self, name: &'n str) -> Option<&'n str> {
        match self.src.split_once('*') {
            None => (name == self.src).then_some(""),
            Some((prefix, suffix)) => {
                let middle = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
                (name.len() >= prefix.len() + suffix.len()).then_some(middle)
            }
        }
    }

    /// The local reference `name` (a remote reference) is stored in.
    pub fn local_name(&self, name: &str) -> Option<String> {
        let capture = self.capture(name)?;
        let dst = self.dst.as_ref()?;
        Some(dst.replacen('*', capture, 1))
    }

    /// The remote reference a local reference `local` is the copy of.
    pub fn remote_name(&self, local: &str) -> Option<String> {
        let dst = self.dst.as_ref()?;
        let capture = match dst.split_once('*') {
            None => (local == dst).then_some(""),
            Some((prefix, suffix)) => {
                let middle = local.strip_prefix(prefix)?.strip_suffix(suffix)?;
                (local.len() >= prefix.len() + suffix.len()).then_some(middle)
            }
        }?;
        Some(self.src.replacen('*', capture, 1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagMode {
    /// Tags that point into the history that is there after the fetch.
    Auto,
    All,
    No,
}

/// A local reference a fetch will set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Update {
    pub local: String,
    pub oid: Oid,
    pub force: bool,
    /// The remote reference it comes from.
    pub source: String,
}

/// A fetched object that is recorded in FETCH_HEAD, whether or not a local reference follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub source: String,
    pub oid: Oid,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub updates: Vec<Update>,
    pub fetched: Vec<Fetched>,
}

/// The advertisement without peeled entries (`refs/tags/x^{}`), which only say where a tag ends.
pub(crate) fn without_peeled(heads: &[RemoteRef]) -> Vec<&RemoteRef> {
    heads.iter().filter(|head| !head.name.ends_with("^{}")).collect()
}

/// The commit an annotated tag finally points at (its `^{}` entry), else the tag's own object.
pub(crate) fn peeled_oid(heads: &[RemoteRef], name: &str) -> Option<Oid> {
    let peeled = format!("{name}^{{}}");
    heads
        .iter()
        .find(|head| head.name == peeled)
        .or_else(|| heads.iter().find(|head| head.name == name))
        .map(|head| head.oid)
}

/// What the specs ask for, from the advertisement. `Err` names a reference the remote does not have (Git: "couldn't
/// find remote ref").
pub(crate) fn plan(specs: &[Spec], heads: &[RemoteRef], tags: TagMode) -> std::result::Result<Plan, String> {
    let visible = without_peeled(heads);
    let negatives: Vec<&Spec> = specs.iter().filter(|spec| spec.negative).collect();
    let left_out = |name: &str| negatives.iter().any(|spec| spec.excludes(name));
    let mut plan = Plan::default();
    let mut seen_local = HashSet::new();
    let mut seen_source = HashSet::new();
    let mut add_fetched = |plan: &mut Plan, head: &RemoteRef| {
        if seen_source.insert(head.name.clone()) {
            plan.fetched.push(Fetched { source: head.name.clone(), oid: head.oid });
        }
    };
    for spec in specs.iter().filter(|spec| !spec.negative) {
        let mut matched = false;
        for head in &visible {
            if spec.capture(&head.name).is_none() || left_out(&head.name) {
                continue;
            }
            matched = true;
            add_fetched(&mut plan, head);
            if let Some(local) = spec.local_name(&head.name)
                && seen_local.insert(local.clone())
            {
                plan.updates.push(Update { local, oid: head.oid, force: spec.force, source: head.name.clone() });
            }
        }
        if !matched && !spec.is_glob() {
            return Err(spec.src.clone());
        }
    }
    if tags == TagMode::All {
        for head in &visible {
            if head.name.starts_with("refs/tags/") && !left_out(&head.name) {
                add_fetched(&mut plan, head);
                if seen_local.insert(head.name.clone()) {
                    plan.updates.push(Update {
                        local: head.name.clone(),
                        oid: head.oid,
                        force: false,
                        source: head.name.clone(),
                    });
                }
            }
        }
    }
    Ok(plan)
}

/// Tags (`Auto` mode) the fetch also takes: a tag the repository does not have yet whose target is there after the
/// download. `exists` tells whether an object is in the repository, `has_ref` whether a reference is.
pub(crate) fn followed_tags(
    heads: &[RemoteRef],
    planned: &Plan,
    exists: &dyn Fn(Oid) -> bool,
    has_ref: &dyn Fn(&str) -> bool,
) -> Vec<Update> {
    let covered: HashSet<&str> = planned.updates.iter().map(|update| update.local.as_str()).collect();
    without_peeled(heads)
        .into_iter()
        .filter(|head| head.name.starts_with("refs/tags/"))
        .filter(|head| !covered.contains(head.name.as_str()) && !has_ref(&head.name))
        .filter(|head| peeled_oid(heads, &head.name).is_some_and(exists))
        .map(|head| Update { local: head.name.clone(), oid: head.oid, force: false, source: head.name.clone() })
        .collect()
}

/// The local references to delete (`--prune`): copies, by a refspec, of remote references the remote no longer has.
/// `locals` are the symbolic-free reference names of the repository.
pub(crate) fn stale(specs: &[Spec], heads: &[RemoteRef], locals: &[String]) -> Vec<String> {
    let advertised: HashSet<&str> = without_peeled(heads).into_iter().map(|head| head.name.as_str()).collect();
    let mut stale = Vec::new();
    let negatives: Vec<&Spec> = specs.iter().filter(|spec| spec.negative).collect();
    for spec in specs.iter().filter(|spec| spec.dst.is_some()) {
        for local in locals {
            if let Some(source) = spec.remote_name(local)
                && !advertised.contains(source.as_str())
                && !negatives.iter().any(|negative| negative.excludes(&source))
                && !stale.contains(local)
            {
                stale.push(local.clone());
            }
        }
    }
    stale
}

/// How one reference changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Unchanged,
    New,
    FastForward,
    Forced,
}

/// Why a reference cannot change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    NonFastForward,
    ClobbersTag,
}

pub(crate) fn classify(repo: &Repository, update: &Update, old: Option<Oid>) -> std::result::Result<Change, Refusal> {
    let Some(old) = old else { return Ok(Change::New) };
    if old == update.oid {
        return Ok(Change::Unchanged);
    }
    if update.local.starts_with("refs/tags/") {
        return if update.force { Ok(Change::Forced) } else { Err(Refusal::ClobbersTag) };
    }
    if repo.graph_descendant_of(update.oid, old).unwrap_or(false) {
        return Ok(Change::FastForward);
    }
    if update.force { Ok(Change::Forced) } else { Err(Refusal::NonFastForward) }
}

/// The reflog text Git writes for a fetch.
pub(crate) fn reflog_message(remote: &str, local: &str, change: Change) -> String {
    let what = match change {
        Change::FastForward => "fast-forward",
        Change::Forced => "forced-update",
        _ if local.starts_with("refs/tags/") => "storing tag",
        _ if local.starts_with("refs/heads/") || local.starts_with("refs/remotes/") => "storing head",
        _ => "storing ref",
    };
    format!("fetch {remote}: {what}")
}

/// What `apply` did.
pub(crate) struct Applied {
    pub changes: Vec<(String, Change)>,
    /// References that could not be kept on this system: a loose file of the same name in another capitalisation is in
    /// the way (`Main` beside `main`). They are named to the person, never dropped silently.
    pub unkept: Vec<String>,
}

/// Sets and deletes references: all of them, or none (but see `unkept`). References whose names are no file names here, or
/// that differ only in capitals from another one where the files do not, are written to `packed-refs` as Git's clone
/// writes them (see `network_packed`); the others go through one libgit2 transaction.
pub(crate) fn apply(repo: &Repository, remote: &str, updates: &[Update], deletes: &[String]) -> Result<Applied> {
    use crate::network_packed as packed;
    let common = repo.commondir().to_path_buf();
    let folds = packed::ignores_case(repo);
    // The names there are, by their folded form: what a new name could be confused with.
    let mut known: std::collections::HashMap<String, std::collections::HashSet<String>> = Default::default();
    if folds {
        let mut note = |name: &str| {
            known.entry(name.to_lowercase()).or_default().insert(name.to_string());
        };
        for update in updates {
            note(&update.local);
        }
        if let Ok(references) = repo.references() {
            for reference in references.flatten() {
                if let Ok(name) = reference.name() {
                    note(name);
                }
            }
        }
        let text = std::fs::read(common.join("packed-refs")).unwrap_or_default();
        for line in String::from_utf8_lossy(&text).lines() {
            if let Some((_, name)) = line.split_once(' ')
                && !line.starts_with(['#', '^'])
            {
                note(name);
            }
        }
    }
    let confusable = |name: &str| folds && known.get(&name.to_lowercase()).is_some_and(|names| names.len() > 1);
    let mut unkept: Vec<String> = Vec::new();
    let mut by_libgit2: Vec<&Update> = Vec::new();
    let mut by_file: Vec<&Update> = Vec::new();
    for update in updates {
        if packed::is_not_a_file_name(&update.local) {
            // no file can have this name (and `aux` would reach a device): no look at the file system
            by_file.push(update);
        } else if !confusable(&update.local) {
            by_libgit2.push(update);
        } else {
            match packed::loose_file(&common, &update.local) {
                // its own loose file: libgit2 writes it (and the other capitalisation goes to `packed-refs`)
                Some(true) => by_libgit2.push(update),
                // the file of another capitalisation answers for this name: it cannot be kept here
                Some(false) => unkept.push(update.local.clone()),
                None => by_file.push(update),
            }
        }
    }
    let (delete_by_file, delete_by_libgit2): (Vec<&String>, Vec<&String>) = deletes.iter().partition(|name| {
        packed::is_not_a_file_name(name) || (confusable(name) && packed::loose_file(&common, name) != Some(true))
    });
    let mut transaction = repo.transaction().map_err(lock_error)?;
    for name in &delete_by_libgit2 {
        transaction.lock_ref(name).map_err(lock_error)?;
    }
    for update in &by_libgit2 {
        transaction.lock_ref(&update.local).map_err(lock_error)?;
    }
    let signature = repo
        .signature()
        .or_else(|_| Signature::now("Simple Git Desktop", "noreply@localhost"))
        .map_err(|error| crate::process::git_error(format!("fatal: {}", error.message()), 128))?;
    // Decided under the locks: what each reference is now.
    let mut changes = Vec::new();
    let mut refused = Vec::new();
    let mut writes = Vec::new();
    for update in updates {
        if unkept.contains(&update.local) {
            continue;
        }
        let old = if by_file.contains(&update) {
            packed::read_packed(&common, &update.local)
        } else {
            repo.refname_to_id(&update.local).ok()
        };
        match classify(repo, update, old) {
            Ok(Change::Unchanged) => changes.push((update.local.clone(), Change::Unchanged)),
            Ok(change) => {
                writes.push((update, change));
                changes.push((update.local.clone(), change));
            }
            Err(reason) => refused.push((update, reason)),
        }
    }
    if !refused.is_empty() {
        let mut text = String::new();
        for (update, reason) in &refused {
            let why = match reason {
                Refusal::NonFastForward => "non-fast-forward",
                Refusal::ClobbersTag => "would clobber existing tag",
            };
            text.push_str(&format!(" ! [rejected]        {} -> {} ({why})\n", update.source, update.local));
        }
        text.push_str("error: some local refs could not be updated; try running\n 'git remote prune' to remove any old, conflicting branches");
        return Err(crate::process::git_error(text, 1));
    }
    for name in &delete_by_libgit2 {
        transaction.remove(name).map_err(lock_error)?;
    }
    let mut file_sets: Vec<(String, Oid)> = Vec::new();
    for (update, change) in &writes {
        if by_file.contains(update) {
            file_sets.push((update.local.clone(), update.oid));
            continue;
        }
        let message = reflog_message(remote, &update.local, *change);
        transaction.set_target(&update.local, update.oid, Some(&signature), &message).map_err(lock_error)?;
    }
    transaction.commit().map_err(lock_error)?;
    let file_removes: Vec<String> = delete_by_file.iter().map(|name| (*name).clone()).collect();
    packed::update(repo, &file_sets, &file_removes)?;
    for name in deletes {
        changes.push((name.clone(), Change::Forced));
    }
    Ok(Applied { changes, unkept })
}

fn lock_error(error: git2::Error) -> anyhow::Error {
    crate::process::git_error(
        format!(
            "error: cannot update the references: {}\nhint: a stale branch may be in the way; try pruning.",
            error.message()
        ),
        1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).unwrap()
    }

    fn head(name: &str, byte: u8) -> RemoteRef {
        RemoteRef { name: name.to_string(), oid: oid(byte), symref_target: None, valid_text: true }
    }

    fn specs(list: &[&str]) -> Vec<Spec> {
        list.iter().map(|text| Spec::parse(text).unwrap()).collect()
    }

    #[test]
    fn refspecs_map_names_both_ways() {
        let spec = Spec::parse("+refs/heads/*:refs/remotes/origin/*").unwrap();
        assert!(spec.force && spec.is_glob());
        assert_eq!(spec.local_name("refs/heads/feature/x").as_deref(), Some("refs/remotes/origin/feature/x"));
        assert_eq!(spec.local_name("refs/tags/v1"), None);
        assert_eq!(spec.remote_name("refs/remotes/origin/main").as_deref(), Some("refs/heads/main"));
        assert_eq!(spec.remote_name("refs/heads/main"), None);
        let exact = Spec::parse("refs/heads/main:refs/remotes/o/main").unwrap();
        assert!(!exact.force && !exact.is_glob());
        assert_eq!(exact.local_name("refs/heads/main").as_deref(), Some("refs/remotes/o/main"));
        assert_eq!(exact.local_name("refs/heads/other"), None);
        assert!(Spec::parse("refs/heads/*:refs/remotes/o/x").is_none());
        assert!(Spec::parse("").is_none());
        assert_eq!(Spec::parse("HEAD").unwrap().dst, None);
    }

    #[test]
    fn a_plan_lists_the_references_the_specs_match() {
        let heads = vec![
            head("HEAD", 1),
            head("refs/heads/main", 1),
            head("refs/heads/topic", 2),
            head("refs/tags/v1", 3),
            head("refs/tags/v1^{}", 4),
        ];
        let found = plan(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &heads, TagMode::Auto).unwrap();
        let names: Vec<&str> = found.updates.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/remotes/origin/main", "refs/remotes/origin/topic"]);
        assert!(found.updates.iter().all(|update| update.force));
        assert_eq!(found.fetched.len(), 2);
        let all = plan(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &heads, TagMode::All).unwrap();
        assert!(
            all.updates.iter().any(|update| update.local == "refs/tags/v1" && update.oid == oid(3) && !update.force)
        );
        assert_eq!(
            plan(&specs(&["refs/heads/missing:refs/remotes/o/missing"]), &heads, TagMode::No),
            Err("refs/heads/missing".to_string())
        );
        let head_only = plan(&specs(&["HEAD"]), &heads, TagMode::No).unwrap();
        assert!(head_only.updates.is_empty());
        assert_eq!(head_only.fetched, vec![Fetched { source: "HEAD".into(), oid: oid(1) }]);
    }

    #[test]
    fn a_negative_refspec_leaves_matching_references_out_of_the_plan_and_of_prune() {
        let heads = vec![head("refs/heads/main", 1), head("refs/heads/secret/x", 2), head("refs/tags/hidden", 3)];
        let list = specs(&["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/secret/*", "^refs/tags/hidden"]);
        assert!(
            list[1].negative && list[1].dst.is_none() && Spec::parse("^a:b").is_none() && Spec::parse("^").is_none()
        );
        let found = plan(&list, &heads, TagMode::All).unwrap();
        let names: Vec<&str> = found.updates.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/remotes/origin/main"]);
        assert_eq!(found.fetched.len(), 1);
        // a copy of an excluded reference that the remote no longer shows is not pruned (nor is any reference that matches)
        let locals: Vec<String> =
            ["refs/remotes/origin/secret/gone", "refs/remotes/origin/gone"].iter().map(|s| s.to_string()).collect();
        assert_eq!(stale(&list, &[head("refs/heads/main", 1)], &locals), ["refs/remotes/origin/gone"]);
    }

    #[test]
    fn tags_that_point_into_local_history_are_followed() {
        let heads = vec![
            head("refs/tags/v1", 3),
            head("refs/tags/v1^{}", 4),
            head("refs/tags/light", 5),
            head("refs/tags/far", 6),
        ];
        let nothing = Plan::default();
        let exists = |id: Oid| id == oid(4) || id == oid(5);
        let has_ref = |_: &str| false;
        let followed = followed_tags(&heads, &nothing, &exists, &has_ref);
        let names: Vec<&str> = followed.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/tags/v1", "refs/tags/light"]);
        // an existing tag is not touched
        let has_v1 = |name: &str| name == "refs/tags/v1";
        let again = followed_tags(&heads, &nothing, &exists, &has_v1);
        assert_eq!(again.len(), 1);
        assert_eq!(peeled_oid(&heads, "refs/tags/v1"), Some(oid(4)));
        assert_eq!(peeled_oid(&heads, "refs/tags/light"), Some(oid(5)));
    }

    #[test]
    fn prune_finds_copies_of_references_the_remote_dropped() {
        let heads = vec![head("refs/heads/main", 1)];
        let locals: Vec<String> =
            ["refs/remotes/origin/main", "refs/remotes/origin/gone", "refs/remotes/other/x", "refs/heads/local"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        let found = stale(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &heads, &locals);
        assert_eq!(found, ["refs/remotes/origin/gone"]);
    }

    #[test]
    fn reflog_messages_follow_git() {
        assert_eq!(reflog_message("origin", "refs/remotes/origin/x", Change::New), "fetch origin: storing head");
        assert_eq!(
            reflog_message("origin", "refs/remotes/origin/x", Change::FastForward),
            "fetch origin: fast-forward"
        );
        assert_eq!(reflog_message("origin", "refs/tags/v1", Change::New), "fetch origin: storing tag");
        assert_eq!(reflog_message("origin", "refs/remotes/origin/x", Change::Forced), "fetch origin: forced-update");
    }
}
