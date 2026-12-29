//! Which deleted and which created files are one renamed file, as `git diff -M` and `git status` pair them.
//!
//! When many files are alike there is no single right answer, and the lists of the app must name the pairs Git names. So
//! the order in which Git gives files away is followed here, ties included (`tests/native_rename_scores.rs` compares it
//! with the real program):
//!
//! 1. the same content, an equal file name first;
//! 2. a file name that is left once on either side, when the two files are three quarters alike;
//! 3. the best of all other pairs, unless there are more of them than `diff.renameLimit` allows.
//!
//! The last step is the costly one: a thousand files on either side are a million pairs. The pairs are not compared one
//! by one. The deleted files are turned into a register, "which files have this piece, and how much of it", and one walk
//! over a created file's pieces adds up what it shares with all of them. Files with nothing in common cost nothing.

use crate::native_diff_drivers::ContentRule;
use crate::native_patch::similarity::{
    ByClass, Content, MAX_SCORE, MINIMUM_SCORE, Stock, for_each_piece, score_of_shared, sizes_allow_a_rename,
};
use crate::process::Decline;
use git2::Oid;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

/// A deleted or a created file.
pub(crate) struct Candidate {
    pub path: String,
    pub id: Oid,
    pub mode: u32,
}

/// What the pairing asks about the files. Every answer may be an error, which ends the work: that is also how a caller
/// stops it.
pub(crate) trait Files {
    /// The size of a blob. Asked before its content: a file that is too small or too large for every file on the other
    /// side is not read, however large it is.
    fn size(&self, id: Oid) -> Result<u64, Decline>;

    /// Shows a blob's bytes to `look`, once.
    fn show(&self, id: Oid, look: &mut dyn FnMut(&[u8])) -> Result<(), Decline>;

    /// What the attributes of `path` say about its content. Asked only for a file that is compared and has a CRLF: for
    /// any other the answer would change nothing.
    fn content_rule(&self, path: &str) -> Result<ContentRule, Decline>;
}

/// The files at `source` and `target` of the two lists are one renamed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pair {
    pub source: usize,
    pub target: usize,
    pub score: u64,
}

/// What two files need that only their name brought together (75 %).
const NAMESAKE_SCORE: u64 = (MINIMUM_SCORE + MAX_SCORE) / 2;

/// Among more copies of one content than this, Git does not look for an equal name any further (the twin
/// `more_than_a_hundred_copies`).
const NAMES_LOOKED_AT: usize = 100;

/// How many deleted files stay in the running for one created file.
const RUNNERS: usize = 4;

/// The limit that Git takes a limit of 0 for.
const NO_LIMIT: usize = 32_767;

/// Git's own limit for a status, 1,000 files a side, has to be answered. Beyond four times that, which only a person's
/// own `diff.renameLimit` allows, a status would take several seconds each time it is read.
const MOST_PAIRS: usize = 4_000_000;

/// The register is made for as many deleted files at a time as have this many entries together (some 80 MB at most, far
/// more than ordinary files need). Every further part of the deleted files reads the created ones again.
const REGISTER_ENTRIES: usize = 4_000_000;

/// The renames among the deleted files `sources` and the created files `targets` (both in the order of their paths, which
/// decides between equals), in the order of the targets.
///
/// Nothing is asked of `files` unless content has to be compared, and only one file's content is in memory at a time.
pub(crate) fn pair_renames(
    sources: &[Candidate],
    targets: &[Candidate],
    limit: usize,
    files: &dyn Files,
) -> Result<Vec<Pair>, Decline> {
    pair_renames_within(REGISTER_ENTRIES, sources, targets, limit, files)
}

fn pair_renames_within(
    register_entries: usize,
    sources: &[Candidate],
    targets: &[Candidate],
    limit: usize,
    files: &dyn Files,
) -> Result<Vec<Pair>, Decline> {
    let mut matching =
        Matching { sources, targets, source_taken: vec![false; sources.len()], found: vec![None; targets.len()] };
    matching.same_content();
    matching.same_name(files)?;
    matching.best_of_the_rest(limit, register_entries, files)?;
    Ok(matching.found.into_iter().flatten().collect())
}

/// A file of the commit before, which a file that a commit adds may be the rename or a copy of.
pub(crate) struct Origin {
    pub file: Candidate,
    /// The commit deletes it: the new file is a rename of it and not a copy.
    pub gone: bool,
    /// The commit changes or deletes it. Only these are compared when there are more files than `diff.renameLimit` allows.
    pub changed: bool,
    /// Its file name is that of the new file.
    pub namesake: bool,
}

/// The file that `git log --follow` takes for the origin of the one new file `target`, as a place in `origins` (all files of
/// the commit before, in the order of their paths). Found by running it; `tests/native_file_history.rs` holds it against
/// the program:
///
/// - With the same content, of the first hundred: one that is deleted or has the same file name counts for more, both
///   for most; among equals the first.
/// - Else, a text only, and only when not more files are changed than `diff.renameLimit` squared (the unchanged ones join
///   when all together are not more): of the four most alike (an equal file name before an equal score), the best deleted
///   one that is half alike, else the best one that is.
pub(crate) fn find_source(
    origins: &[Origin],
    target: &Candidate,
    limit: usize,
    files: &dyn Files,
) -> Result<Option<usize>, Decline> {
    let rank = |origin: &Origin| u8::from(origin.gone) + u8::from(origin.namesake);
    let same =
        origins.iter().enumerate().filter(|(_, o)| o.file.id == target.id && kind(o.file.mode) == kind(target.mode));
    let mut exact: Option<(usize, u8)> = None;
    for (place, origin) in same.take(NAMES_LOOKED_AT) {
        if exact.is_none_or(|(_, best)| rank(origin) > best) {
            exact = Some((place, rank(origin)));
        }
    }
    if let Some((place, _)) = exact {
        return Ok(Some(place));
    }
    let limit = if limit == 0 { NO_LIMIT } else { limit };
    let most = limit.saturating_mul(limit);
    if !has_text(target) || origins.iter().filter(|origin| origin.changed).count() > most {
        return Ok(None);
    }
    let all = origins.len() <= most;
    let compared = || origins.iter().enumerate().filter(move |(_, origin)| all || origin.changed);
    if compared().filter(|(_, origin)| has_text(&origin.file)).count() > MOST_PAIRS {
        return Err(Decline::new("there are too many files to look for the one that was renamed or copied"));
    }
    let size = files.size(target.id)?;
    let mut tally = Tally::default();
    let new: ByClass = read(files, target, |content| {
        let classes = tally.count(content);
        let mut table = ByClass::with_room_for(classes.len());
        for &(class, bytes) in classes {
            table.add(class, bytes);
        }
        table
    })?;
    let mut contest = Contest::default();
    for (place, origin) in compared() {
        let mut score = 0;
        if has_text(&origin.file) && size > 0 {
            let old_size = files.size(origin.file.id)?;
            if sizes_allow_a_rename(old_size, size) {
                let shared = read(files, &origin.file, |content| {
                    let shared =
                        |&(class, bytes): &(u32, u32)| new.get(class).map_or(0, |has| u64::from(has.min(bytes)));
                    tally.count(content).iter().map(shared).sum::<u64>()
                })?;
                score = score_of_shared(shared, old_size, size);
            }
        }
        contest.enter(Runner { source: place, score, namesake: origin.namesake });
    }
    let mut runners: Vec<Runner> =
        contest.places.into_iter().flatten().filter(|runner| runner.score >= MINIMUM_SCORE).collect();
    // (the sort is stable: equals keep the order of their places)
    runners.sort_by_key(|runner| std::cmp::Reverse(runner.rank()));
    let gone = runners.iter().find(|runner| origins[runner.source].gone);
    Ok(gone.or(runners.first()).map(|runner| runner.source))
}

/// Shows the content of `file`, with the rule for it, to `look`.
fn read<R>(files: &dyn Files, file: &Candidate, look: impl FnOnce(Content) -> R) -> Result<R, Decline> {
    let refusal = RefCell::new(None);
    let rule = || {
        files.content_rule(&file.path).unwrap_or_else(|error| {
            *refusal.borrow_mut() = Some(error);
            ContentRule::Look
        })
    };
    let (mut look, mut seen) = (Some(look), None);
    files.show(file.id, &mut |bytes| seen = look.take().map(|look| look(Content { bytes, rule: &rule })))?;
    match (refusal.into_inner(), seen) {
        (None, Some(seen)) => Ok(seen),
        (Some(error), _) => Err(error),
        (None, None) => Err(Decline::new("a file to compare for renames was not read")),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// File, link or submodule: the executable bit makes no other kind.
fn kind(mode: u32) -> u32 {
    mode & 0o170000
}

/// Links and submodules are renamed only with the same content.
fn has_text(file: &Candidate) -> bool {
    kind(file.mode) == 0o100000
}

/// The files with one name on one side.
#[derive(Clone, Copy, Default)]
enum Named {
    #[default]
    Nobody,
    Only(usize),
    Several,
}

impl Named {
    fn add(&mut self, file: usize) {
        *self = match self {
            Named::Nobody => Named::Only(file),
            _ => Named::Several,
        };
    }
}

struct Matching<'a> {
    sources: &'a [Candidate],
    targets: &'a [Candidate],
    source_taken: Vec<bool>,
    /// The pair of every target that has one.
    found: Vec<Option<Pair>>,
}

impl<'a> Matching<'a> {
    fn pair(&mut self, source: usize, target: usize, score: u64) {
        self.source_taken[source] = true;
        self.found[target] = Some(Pair { source, target, score });
    }

    fn free_sources(&self) -> Vec<usize> {
        (0..self.sources.len()).filter(|&source| !self.source_taken[source]).collect()
    }

    fn free_targets(&self) -> Vec<usize> {
        (0..self.targets.len()).filter(|&target| self.found[target].is_none()).collect()
    }

    fn same_content(&mut self) {
        let mut copies: HashMap<(Oid, u32), VecDeque<usize>> = HashMap::with_capacity(self.sources.len());
        for (source, file) in self.sources.iter().enumerate() {
            copies.entry((file.id, kind(file.mode))).or_default().push_back(source);
        }
        let targets = self.targets;
        for (target, file) in targets.iter().enumerate() {
            let Some(free) = copies.get_mut(&(file.id, kind(file.mode))) else { continue };
            let name = file_name(&file.path);
            let namesake =
                free.iter().take(NAMES_LOOKED_AT).position(|&source| file_name(&self.sources[source].path) == name);
            if let Some(source) = free.remove(namesake.unwrap_or(0)) {
                self.pair(source, target, MAX_SCORE);
            }
        }
    }

    fn same_name(&mut self, files: &dyn Files) -> Result<(), Decline> {
        let mut names: HashMap<&str, (Named, Named)> = HashMap::new();
        for source in self.free_sources() {
            names.entry(file_name(&self.sources[source].path)).or_default().0.add(source);
        }
        let targets = self.targets;
        let free = self.free_targets();
        for &target in &free {
            // (a name that no source has is of no interest)
            if let Some((_, named)) = names.get_mut(file_name(&targets[target].path)) {
                named.add(target);
            }
        }
        for target in free {
            let Some((Named::Only(source), Named::Only(_))) = names.get(file_name(&targets[target].path)) else {
                continue;
            };
            let (old, new) = (&self.sources[*source], &targets[target]);
            if has_text(old) && has_text(new) && sizes_allow_a_rename(files.size(old.id)?, files.size(new.id)?) {
                let stock = read(files, old, Stock::of)?;
                let score = read(files, new, |new| stock.score(new))?;
                if score >= NAMESAKE_SCORE {
                    self.pair(*source, target, score);
                }
            }
        }
        Ok(())
    }

    fn best_of_the_rest(&mut self, limit: usize, register_entries: usize, files: &dyn Files) -> Result<(), Decline> {
        let (sources, targets) = (self.free_sources(), self.free_targets());
        // Links and submodules count for the limit, though they are not compared.
        let limit = if limit == 0 { NO_LIMIT } else { limit };
        if sources.len().saturating_mul(targets.len()) > limit.saturating_mul(limit) {
            return Ok(());
        }
        let sized = |list: &'a [Candidate], of: Vec<usize>| -> Result<Vec<Sized<'a>>, Decline> {
            let size = |file: &Candidate| if has_text(file) { files.size(file.id).map(Some) } else { Ok(None) };
            of.into_iter()
                .map(|file| Ok(Sized { file, name: file_name(&list[file].path), size: size(&list[file])? }))
                .collect()
        };
        let texts = |list: &[Candidate], of: &[usize]| of.iter().filter(|&&file| has_text(&list[file])).count();
        match texts(self.sources, &sources).saturating_mul(texts(self.targets, &targets)) {
            0 => return Ok(()),
            1..=MOST_PAIRS => {}
            _ => return Err(Decline::new("there are too many deleted and created files to compare each with each")),
        }
        let (sources, mut targets) = (sized(self.sources, sources)?, sized(self.targets, targets)?);
        targets.retain(|target| target.size.is_some());
        let (source_sizes, target_sizes) = (Sizes::of(&sources), Sizes::of(&targets));

        let mut contests: Vec<Contest> = targets.iter().map(|_| Contest::default()).collect();
        let mut tally = Tally::default();
        let mut waiting = sources.as_slice();
        while !waiting.is_empty() {
            let register =
                Register::of_the_first(&mut waiting, register_entries, self.sources, &target_sizes, &mut tally, files)?;
            let mut shared = vec![0_u64; register.files.len()];
            for (contest, target) in contests.iter_mut().zip(&targets) {
                let new = &self.targets[target.file];
                if source_sizes.allow(target.size) {
                    read(files, new, |content| register.add_shared(tally.count(content), &mut shared))?;
                }
                for (source, shared) in register.files.iter().zip(&mut shared) {
                    let shared = std::mem::take(shared);
                    let score = match (source.size, target.size) {
                        (Some(old), Some(new)) if sizes_allow_a_rename(old, new) => score_of_shared(shared, old, new),
                        _ => 0,
                    };
                    let namesake = source.name == target.name;
                    contest.enter(Runner { source: source.file, score, namesake });
                }
            }
        }

        // The best pair of all is given away first. Equals keep the order of the targets, and for one target the order of
        // its places (the sort is stable).
        let mut pairs: Vec<(usize, Runner)> = targets
            .iter()
            .zip(contests)
            .flat_map(|(target, contest)| contest.places.into_iter().flatten().map(|runner| (target.file, runner)))
            .filter(|(_, runner)| runner.score >= MINIMUM_SCORE)
            .collect();
        pairs.sort_by_key(|(_, runner)| std::cmp::Reverse(runner.rank()));
        for (target, runner) in pairs {
            if self.found[target].is_none() && !self.source_taken[runner.source] {
                self.pair(runner.source, target, runner.score);
            }
        }
        Ok(())
    }
}

/// A deleted file that a created one may have been.
#[derive(Clone, Copy)]
struct Runner {
    source: usize,
    score: u64,
    namesake: bool,
}

impl Runner {
    /// The name decides between equal scores.
    fn rank(&self) -> (u64, bool) {
        (self.score, self.namesake)
    }
}

/// The deleted files that are still in the running for one created file.
///
/// Which of several equals are remembered, and in which order they are asked later, shows in Git's answer once there are
/// more than [`RUNNERS`]: a better file takes the place of the first of the worst. Links, submodules and files below the
/// minimum hold places too until a better one comes, and an equal name helps them as well (the twins
/// `several_candidates_with_the_same_score` and `links_submodules_and_modes_among_the_files`).
#[derive(Default)]
struct Contest {
    places: [Option<Runner>; RUNNERS],
}

impl Contest {
    fn enter(&mut self, runner: Runner) {
        // (an empty place, None, is below every runner; of equals `min_by_key` gives the first)
        let worst = self.places.iter_mut().min_by_key(|place| place.as_ref().map(Runner::rank));
        if let Some(place) = worst
            && place.as_ref().map(Runner::rank) < Some(runner.rank())
        {
            *place = Some(runner);
        }
    }
}

/// Adds up one file's pieces by class; one for all files, so that its room is used again.
#[derive(Default)]
struct Tally {
    bytes: ByClass,
    /// The classes of the last file, each with its bytes.
    classes: Vec<(u32, u32)>,
}

impl Tally {
    fn count(&mut self, content: Content) -> &[(u32, u32)] {
        self.bytes.make_ready_for(content.bytes.len());
        for_each_piece(content, |class, weight| self.bytes.add(class, weight));
        self.classes.clear();
        self.classes.extend(self.bytes.iter());
        &self.classes
    }
}

/// A file's place in its list, its name without the folder, and its size; None for what is never compared by content.
#[derive(Clone, Copy)]
struct Sized<'a> {
    file: usize,
    name: &'a str,
    size: Option<u64>,
}

/// The sizes of one side, to see whether a file of the other side has to be read at all.
struct Sizes(Vec<u64>);

impl Sizes {
    fn of(files: &[Sized]) -> Sizes {
        let mut sizes: Vec<u64> = files.iter().filter_map(|file| file.size).collect();
        sizes.sort_unstable();
        Sizes(sizes)
    }

    /// Whether any file of this side is near enough in size to one of `size`.
    fn allow(&self, size: Option<u64>) -> bool {
        // (what fits is one stretch of sizes, from half to twice: its first one is looked at)
        size.is_some_and(|size| {
            let from = self.0.partition_point(|other| *other < size.div_ceil(2));
            self.0.get(from).is_some_and(|other| sizes_allow_a_rename(size, *other))
        })
    }
}

/// For every class of pieces, the deleted files that have some of it.
struct Register<'a> {
    files: Vec<Sized<'a>>,
    /// The classes there are, numbered from 0.
    classes: ByClass,
    /// Where the entries of the class with a number begin; those of the last class end at the last start.
    starts: Vec<u32>,
    /// A place in `files`, and the bytes that file has of the class.
    entries: Vec<(u32, u32)>,
}

impl<'a> Register<'a> {
    /// Takes files off the front of `waiting` until the register is full.
    fn of_the_first(
        waiting: &mut &[Sized<'a>],
        most_entries: usize,
        sources: &[Candidate],
        target_sizes: &Sizes,
        tally: &mut Tally,
        files: &dyn Files,
    ) -> Result<Register<'a>, Decline> {
        let mut taken: Vec<Sized> = Vec::new();
        let mut unsorted: Vec<(u32, u32, u32)> = Vec::new();
        while let Some((&source, rest)) = waiting.split_first() {
            if unsorted.len() >= most_entries {
                break;
            }
            *waiting = rest;
            if target_sizes.allow(source.size) {
                let place = taken.len() as u32;
                read(files, &sources[source.file], |content| {
                    unsorted.extend(tally.count(content).iter().map(|&(class, bytes)| (class, place, bytes)));
                })?;
            }
            taken.push(source);
        }
        // The entries are put in the order of their classes by counting: first how many each class has, then each entry
        // into the next free place of its class.
        let mut classes = ByClass::with_room_for(unsorted.len());
        let mut starts = vec![0_u32];
        for (class, ..) in &mut unsorted {
            // (0 is a class that is new, so the numbers are kept one higher)
            let number = classes.entry(*class);
            if *number == 0 {
                *number = starts.len() as u32;
                starts.push(0);
            }
            *class = *number - 1;
            starts[*class as usize + 1] += 1;
        }
        for class in 1..starts.len() {
            starts[class] += starts[class - 1];
        }
        let mut next = starts.clone();
        let mut entries = vec![(0, 0); unsorted.len()];
        for (class, file, bytes) in unsorted {
            let place = &mut next[class as usize];
            entries[*place as usize] = (file, bytes);
            *place += 1;
        }
        Ok(Register { files: taken, classes, starts, entries })
    }

    /// Adds to `shared` what each file of the register has in common with the file whose classes are given.
    fn add_shared(&self, classes: &[(u32, u32)], shared: &mut [u64]) {
        for &(class, bytes) in classes {
            let Some(number) = self.classes.get(class) else { continue };
            let class = number as usize - 1;
            for &(file, has) in &self.entries[self.starts[class] as usize..self.starts[class + 1] as usize] {
                shared[file as usize] += u64::from(has.min(bytes));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn id(number: usize) -> Oid {
        crate::object_id::Format::Sha1.parse(&format!("{number:040x}")).unwrap()
    }

    fn files(folder: &str, contents: std::ops::Range<usize>) -> Vec<Candidate> {
        contents.map(|n| Candidate { path: format!("{folder}/{n}"), id: id(n), mode: 0o100644 }).collect()
    }

    /// Files whose content is `content` of their number; counts what is asked.
    struct Asked<F> {
        content: F,
        reads: Cell<usize>,
        rules: RefCell<Vec<String>>,
        most_reads: usize,
    }

    fn asked<F: Fn(usize) -> Vec<u8>>(content: F) -> Asked<F> {
        Asked { content, reads: Cell::new(0), rules: RefCell::default(), most_reads: usize::MAX }
    }

    fn number(id: Oid) -> usize {
        usize::from_str_radix(&id.to_string(), 16).unwrap()
    }

    impl<F: Fn(usize) -> Vec<u8>> Files for Asked<F> {
        fn size(&self, id: Oid) -> Result<u64, Decline> {
            Ok((self.content)(number(id)).len() as u64)
        }

        fn show(&self, id: Oid, look: &mut dyn FnMut(&[u8])) -> Result<(), Decline> {
            self.reads.set(self.reads.get() + 1);
            if self.reads.get() > self.most_reads {
                return Err(Decline::new("stopped"));
            }
            look(&(self.content)(number(id)));
            Ok(())
        }

        fn content_rule(&self, path: &str) -> Result<ContentRule, Decline> {
            self.rules.borrow_mut().push(path.to_string());
            if path.contains("refused") { Err(Decline::new("no rule")) } else { Ok(ContentRule::Look) }
        }
    }

    #[test]
    fn an_error_ends_the_work() {
        let mut stopped = asked(|_| b"text\n".to_vec());
        stopped.most_reads = 2;
        assert!(pair_renames(&files("a", 0..9), &files("b", 100..109), 0, &stopped).is_err());
        assert_eq!(stopped.reads.get(), 3);
        let no_rule = asked(|_| b"text\r\n".to_vec());
        assert!(pair_renames(&files("a", 0..1), &files("refused", 100..101), 0, &no_rule).is_err());
    }

    /// However many parts the deleted files are compared in, the answer is the same.
    #[test]
    fn the_size_of_the_register_does_not_show() {
        let files_ = asked(|number| {
            let family = number % 5;
            let line = |line: usize| format!("{} {line}\n", if line % 9 == number % 7 { number } else { family });
            (0..30).flat_map(|n| line(n).into_bytes()).collect()
        });
        let (sources, targets) = (files("a", 0..40), files("b", 100..140));
        let answers = [1, 70, 500, REGISTER_ENTRIES]
            .map(|entries| pair_renames_within(entries, &sources, &targets, 0, &files_).unwrap());
        assert!(answers[0].len() > 20, "{} pairs", answers[0].len());
        assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");
    }

    #[test]
    fn nothing_is_asked_when_ids_or_the_limit_decide() {
        let none = asked(|_| panic!("asked for a file"));
        let pairs = pair_renames(&files("a", 0..9), &files("b", 5..14), 1, &none).unwrap();
        let expected: Vec<_> = (5..9).map(|n| Pair { source: n, target: n - 5, score: MAX_SCORE }).collect();
        assert_eq!(pairs, expected);
        assert!(pair_renames(&[], &files("b", 0..3), 0, &none).unwrap().is_empty());
        assert!(pair_renames(&files("a", 0..2_001), &files("b", 5_000..7_000), 9_999, &none).is_err());
    }

    /// Attributes only for compared files with a CRLF; no content of a file that no other is near in size.
    #[test]
    fn no_more_is_asked_than_the_answer_needs() {
        let lines = |count: usize, end: &str| format!("a line{end}").repeat(count).into_bytes();
        let contents = asked(|number| match number {
            0 | 100 => lines(20 + number / 100, "\r\n"),
            1 | 101 => lines(60 + number / 100, "\n"),
            2 => lines(100_000, "\r\n"),
            _ => lines(4_000, "\r\n"),
        });
        let (mut sources, mut targets) = (files("a", 0..4), files("b", 100..103));
        sources[3].id = id(7);
        targets[2].id = id(7);
        let pairs = pair_renames(&sources, &targets, 0, &contents).unwrap();
        let found: Vec<_> = pairs.iter().map(|pair| (pair.source, pair.target)).collect();
        assert_eq!(found, [(0, 0), (1, 1), (3, 2)]);
        assert_eq!(*contents.rules.borrow(), ["a/0", "b/100"]);
        assert_eq!(contents.reads.get(), 4);
    }
}
