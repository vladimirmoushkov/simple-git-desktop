//! What a value of `core.fsync` asks for. Each part of a repository knows the names it goes by in Git's documentation
//! (its own and those of the groups it belongs to), and a value is asked about one part at a time. What Git does with
//! values the documentation leaves open is in artifacts/nogit/design/abort-and-flush-behaviour.md, and the twin
//! `generated_values_of_core_fsync_mean_what_they_mean_to_git` asks Git itself.

/// The parts Git tells apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    LooseObject,
    Pack,
    PackMetadata,
    CommitGraph,
    Index,
    Reference,
}

impl Part {
    pub(super) const ALL: [Part; 6] =
        [Part::LooseObject, Part::Pack, Part::PackMetadata, Part::CommitGraph, Part::Index, Part::Reference];

    /// Its own name first, then the groups.
    fn names(self) -> &'static [&'static str] {
        match self {
            Part::LooseObject => &["loose-object", "objects", "committed", "added", "all"],
            Part::Pack => &["pack", "objects", "committed", "added", "all"],
            Part::PackMetadata => &["pack-metadata", "derived-metadata", "all"],
            Part::CommitGraph => &["commit-graph", "derived-metadata", "all"],
            Part::Index => &["index", "added", "all"],
            Part::Reference => &["reference", "committed", "added", "all"],
        }
    }

    /// Whether Git flushes it for somebody who set nothing. (Git for Windows adds the loose objects.)
    fn is_flushed_unasked(self) -> bool {
        match self {
            Part::LooseObject => cfg!(windows),
            Part::Pack | Part::PackMetadata | Part::CommitGraph => true,
            Part::Index | Part::Reference => false,
        }
    }

    /// Git takes a shortened name for every name that begins with it, so `pack` is `pack-metadata` as well.
    fn is_meant_by(self, word: &str) -> bool {
        self.names().iter().any(|name| name.starts_with(word))
    }
}

/// A value, taken apart.
pub(super) struct Wishes<'v> {
    wanted: Vec<&'v str>,
    unwanted: Vec<&'v str>,
    keeps_the_defaults: bool,
}

impl<'v> Wishes<'v> {
    pub(super) fn of(value: &'v str) -> Wishes<'v> {
        // A blank belongs to the word when it stands behind it: `index ,pack` names no index.
        let words = || value.split(',').map(|word| word.trim_start_matches([' ', '\t', '\n', '\r']));
        // Git gives up at a minus without a name, and keeps what it had until then.
        let (readable, is_whole) = match words().position(|word| word == "-") {
            Some(end) => (end, false),
            None => (usize::MAX, true),
        };
        let words = || words().take(readable).filter(|word| !word.is_empty());
        Wishes {
            wanted: words().filter(|word| !word.starts_with('-')).collect(),
            unwanted: words().filter_map(|word| word.strip_prefix('-')).collect(),
            // `none` is a word only at the very end; with anything behind it, a comma too, Git does not know it.
            keeps_the_defaults: !(is_whole && value.rsplit(',').next().is_some_and(is_none)),
        }
    }

    /// The own names of everything included.
    pub(super) fn names(&self) -> Vec<&'static str> {
        Part::ALL
            .into_iter()
            .filter(|part| self.include(*part))
            .filter_map(|part| part.names().first().copied())
            .collect()
    }

    /// What is asked for stays asked for, wherever the value also takes it away.
    pub(super) fn include(&self, part: Part) -> bool {
        let is_among = |words: &[&str]| words.iter().any(|word| part.is_meant_by(word));
        is_among(&self.wanted) || (self.keeps_the_defaults && part.is_flushed_unasked() && !is_among(&self.unwanted))
    }
}

fn is_none(word: &str) -> bool {
    word.trim_start_matches([' ', '\t', '\n', '\r']) == "none"
}
