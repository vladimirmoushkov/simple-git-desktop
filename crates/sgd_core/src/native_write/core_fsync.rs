//! What a value of `core.fsync` asks for. Each part of a repository knows the names it goes by in Git's documentation
//! (its own and those of the groups it belongs to), and a value is asked about one part at a time. What Git does with
//! values the documentation leaves open is in artifacts/nogit/design/abort-and-flush-behaviour.md, and the twin
//! `generated_values_of_core_fsync_mean_what_they_mean_to_git` asks Git itself.

/// Git for Windows has the older setting `core.fsyncObjectFiles` on for somebody who did not set it ("now sets
/// `core.fsyncObjectFiles = true` by default", its release notes, 2.14.2). It is added to whatever `core.fsync` says.
pub(super) const LOOSE_OBJECTS_UNASKED: bool = cfg!(windows);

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
    /// `core.fsyncObjectFiles`.
    loose_objects: bool,
}

impl<'v> Wishes<'v> {
    /// `value` of `core.fsync`, beside what `core.fsyncObjectFiles` says.
    pub(super) fn of(value: &'v str, loose_objects: bool) -> Wishes<'v> {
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
            loose_objects,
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
        (part == Part::LooseObject && self.loose_objects)
            || is_among(&self.wanted)
            || (self.keeps_the_defaults && part.is_flushed_unasked() && !is_among(&self.unwanted))
    }
}

fn is_none(word: &str) -> bool {
    word.trim_start_matches([' ', '\t', '\n', '\r']) == "none"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Git for Windows 2.56.1.windows.2 flushed with these values: the loose objects every time.
    #[test]
    fn git_for_windows_flushes_loose_objects_whatever_core_fsync_says() {
        let seen: &[(&str, &[&str])] = &[
            ("-loose-object", &["loose-object", "pack", "pack-metadata", "commit-graph"]),
            ("pack,none", &["loose-object", "pack", "pack-metadata"]),
            ("pack-metadata,none", &["loose-object", "pack-metadata"]),
            ("commit-graph,none", &["loose-object", "commit-graph"]),
            ("index,none", &["loose-object", "index"]),
            ("-objects", &["loose-object", "pack-metadata", "commit-graph"]),
            ("reference,none", &["loose-object", "reference"]),
            ("derived-metadata,none", &["loose-object", "pack-metadata", "commit-graph"]),
            ("-committed", &["loose-object", "pack-metadata", "commit-graph"]),
            ("-added", &["loose-object", "pack-metadata", "commit-graph"]),
            ("-all", &["loose-object"]),
            (",none", &["loose-object"]),
            ("index,none,none", &["loose-object", "index"]),
            ("index,-none,none", &["loose-object", "index"]),
            ("index,\nnone", &["loose-object", "index"]),
            ("index\n,none", &["loose-object"]),
            ("index,\rnone", &["loose-object", "index"]),
            ("\tnone", &["loose-object"]),
            ("commit-,none", &["loose-object", "commit-graph"]),
            ("index\u{a0},none", &["loose-object"]),
            ("derived-metadata,-pack-metadata,pack-metadata,-all", &["loose-object", "pack-metadata", "commit-graph"]),
            ("\treference,none", &["loose-object", "reference"]),
            (" ,-pack-metadata,-objects,NONE,none", &["loose-object"]),
            (" none,pack, pack,none", &["loose-object", "pack", "pack-metadata"]),
            ("none,none", &["loose-object"]),
            ("index,index,-pack-metadata,none", &["loose-object", "index"]),
            ("-all,referen,-reference", &["loose-object", "reference"]),
            ("commit-graph,-committed,none", &["loose-object", "commit-graph"]),
            ("-objects,\ncommit-graph", &["loose-object", "pack-metadata", "commit-graph"]),
            ("none", &["loose-object"]),
            (" index,-added,index", &["loose-object", "pack-metadata", "commit-graph", "index"]),
            ("-objects, index,NONE", &["loose-object", "pack-metadata", "commit-graph", "index"]),
            ("- ,-pack,commit-graph,none", &["loose-object", "commit-graph"]),
            ("-index,pack-metadata,pack-metadata,none", &["loose-object", "pack-metadata"]),
            ("-loose-object,none", &["loose-object"]),
            ("-index,reference,none", &["loose-object", "reference"]),
            ("\nreference, pack-metadata,none", &["loose-object", "pack-metadata", "reference"]),
            ("commit-graph,-committed", &["loose-object", "pack-metadata", "commit-graph"]),
            ("-added,commit-graph,-pack,-added,\tcommit-graph", &["loose-object", "commit-graph"]),
            ("--index,-committed,NONE", &["loose-object", "pack-metadata", "commit-graph"]),
            ("-pack,-index,- ,-derived-metadata,none", &["loose-object"]),
            (" derived-metadata,none", &["loose-object", "pack-metadata", "commit-graph"]),
            (
                "-all,-derived-metadata,-objects,\nderived-metadata,--index,none",
                &["loose-object", "pack-metadata", "commit-graph"],
            ),
            ("--index,none,derived-metadata,-committed,bogus", &["loose-object", "pack-metadata", "commit-graph"]),
        ];
        for (value, parts) in seen {
            assert_eq!(Wishes::of(value, true).names(), *parts, "{value:?}");
        }
        assert_eq!(Wishes::of("index,none", false).names(), ["index"]);
    }
}
