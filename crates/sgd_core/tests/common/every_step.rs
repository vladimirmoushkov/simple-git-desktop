//! One run of an operation for each of its steps (`set_failpoint`).
//!
//! The runs do not go by a number: when one of them has a step less than the one before, a number means another step, one is
//! left out, and nobody notices. A step is its name here, and how many of that name came before it. Each that any run had gets
//! its turn. What never comes again is said by its name, and fails the test unless it is one of those that come [`BY_CHANCE`].

use std::cell::RefCell;
use std::fmt::{Debug, Formatter, Result};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// How often a run is made again for a step that did not come.
const TRIES: usize = 10;

/// The kinds of steps that one run has and another has not, and why.
const BY_CHANCE: &[(&str, &str)] = &[
    (
        "open:",
        "a file that is as new as the index is read again, and the clock can decide which are (not after `settle`)",
    ),
    ("flush:batch", "objects that another test writes at that moment count too: one flush more than is needed"),
];

#[derive(Clone, PartialEq)]
pub struct Step {
    pub name: String,
    /// Those with this name that came before it.
    pub before: usize,
}

impl Debug for Step {
    fn fmt(&self, to: &mut Formatter) -> Result {
        write!(to, "{}", self.name)?;
        if self.before > 0 { write!(to, " ({} before it)", self.before) } else { Ok(()) }
    }
}

/// Without what is another one in each run: numbers of processes, and those that make a name a new one.
pub fn plain(name: &str) -> String {
    let is_hex = |c: char| c.is_ascii_hexdigit();
    let one = |part: &str| {
        // (`submodule_clone::short_name`)
        let numbers = part.strip_prefix(".s").and_then(|numbers| numbers.split_once('-'));
        if numbers.is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.chars().chain(b.chars()).all(is_hex)) {
            return ".s#".to_string();
        }
        let words = part.split_inclusive(|c: char| !c.is_ascii_alphanumeric());
        words
            .map(|word| {
                // (`tmp_pack_git2_0123456789abidx.lock`: the ending can follow at once)
                let digits = word.find(|c: char| !is_hex(c)).unwrap_or(word.len());
                let is_number = word[..digits].bytes().all(|byte| byte.is_ascii_digit())
                    && !word[digits..].starts_with(|c: char| c.is_ascii_alphanumeric());
                match digits > 5 || digits > 0 && is_number {
                    true => format!("#{}", &word[digits..]),
                    false => word.to_string(),
                }
            })
            .collect()
    };
    let parts: Vec<&str> = name.split('/').collect();
    let is_of_objects =
        |at: usize| at > 0 && parts[at - 1] == "objects" && parts[at].len() == 2 && parts[at].chars().all(is_hex);
    (0..parts.len())
        .map(|at| if is_of_objects(at) { "#".to_string() } else { one(parts[at]) })
        .collect::<Vec<_>>()
        .join("/")
}

/// Gives the files of the checkout `folder` one old time, which its index knows then. `is_young`: the index has that time too, so
/// it cannot tell whether a file was changed after it, and each is read again.
pub fn settle(folder: &Path, is_young: bool) {
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    each_file(folder, &mut |file| set_time(file, old));
    // (it answers with 1 where a file is changed)
    super::command().args(["update-index", "-q", "--refresh"]).current_dir(folder).output().unwrap();
    set_time(&folder.join(".git/index"), if is_young { old } else { old + Duration::from_secs(100) });
}

/// Gives each file of the copy `to` the time that it has in `from`.
pub fn same_times(from: &Path, to: &Path) {
    each_file(from, &mut |file| {
        let time = std::fs::metadata(file).unwrap().modified().unwrap();
        set_time(&to.join(file.strip_prefix(from).unwrap()), time);
    });
}

fn each_file(folder: &Path, act: &mut dyn FnMut(&Path)) {
    for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap()) {
        match entry.file_type().unwrap() {
            kind if kind.is_dir() => each_file(&entry.path(), act),
            kind if kind.is_file() => act(&entry.path()),
            _ => (),
        }
    }
}

/// (Git's objects are read-only: opened for reading, except on Windows, where the time of such a file stays as it is.)
fn set_time(file: &Path, time: SystemTime) {
    let opened = std::fs::File::options().read(true).write(cfg!(windows)).open(file);
    match opened.and_then(|opened| opened.set_modified(time)) {
        Err(error) if !cfg!(windows) => panic!("{}: {error}", file.display()),
        _ => (),
    }
}

/// The runs: the first one is a whole one, then there is one for each step.
#[derive(Default)]
pub struct EveryStep {
    /// In their order, and how many runs each had.
    known: Vec<(Step, usize)>,
    /// Those that a run was stopped at.
    pub had: Vec<Step>,
    last: Option<Run>,
    is_one_of_a_kind_enough: bool,
}

/// One run, and the step at which something happens to it.
#[derive(Clone)]
pub struct Run {
    at: Option<Step>,
    seen: Rc<RefCell<Vec<Step>>>,
}

impl EveryStep {
    /// One step of each kind is enough: `worktree:place:a.txt` is of the kind `worktree:place`.
    pub fn of_each_kind() -> EveryStep {
        EveryStep { is_one_of_a_kind_enough: true, ..EveryStep::default() }
    }
}

impl Run {
    fn new(at: Option<Step>) -> Run {
        Run { at, seen: Rc::default() }
    }

    /// Another run, for the same step.
    pub fn once_more(&self) -> Run {
        Run::new(self.at.clone())
    }

    /// The step for another process, which makes a run of it again ([`Run::of`]).
    pub fn text(&self) -> String {
        self.at.as_ref().map(|step| format!("{}*{}", step.before, step.name)).unwrap_or_default()
    }

    /// `text`: that of a run, or the name of a step, the first with this name; none for a whole run.
    pub fn of(text: &str) -> Run {
        let (before, name) = text.split_once('*').unwrap_or(("0", text));
        let step = Step { name: name.to_string(), before: before.parse().unwrap() };
        Run::new((!text.is_empty()).then_some(step))
    }

    /// For the hook, at each step: whether it is the one of this run.
    pub fn is_at(&self, name: &str) -> bool {
        // (what comes after it belongs to the stop)
        if self.reached().is_some() {
            return false;
        }
        let name = plain(name);
        let mut seen = self.seen.borrow_mut();
        let before = seen.iter().filter(|step| step.name == name).count();
        seen.push(Step { name, before });
        seen.last() == self.at.as_ref()
    }

    /// The step of this run, if it came.
    pub fn reached(&self) -> Option<Step> {
        self.seen.borrow().last().filter(|last| Some(*last) == self.at.as_ref()).cloned()
    }
}

impl Iterator for EveryStep {
    type Item = Run;

    /// (The run before it is over by then, whatever became of it.)
    fn next(&mut self) -> Option<Run> {
        let Some(last) = self.last.take() else {
            self.last = Some(Run::new(None));
            return self.last.clone();
        };
        for step in last.seen.borrow().iter() {
            if !self.known.iter().any(|(known, _)| known == step) {
                self.known.push((step.clone(), 0));
            }
        }
        self.had.extend(last.reached());
        let had = &self.had;
        let kind = |step: &Step| step.name.rsplit_once(':').map_or(step.name.clone(), |(kind, _)| kind.to_string());
        let is_had = |step: &Step| match self.is_one_of_a_kind_enough {
            true => had.iter().any(|had| kind(had) == kind(step)),
            false => had.contains(step),
        };
        let mut open: Vec<_> = self.known.iter_mut().filter(|(step, _)| !is_had(step)).collect();
        assert!(!open.is_empty() || !had.is_empty(), "an operation without steps");
        if let Some((step, runs)) = open.iter_mut().min_by_key(|(_, runs)| *runs).filter(|(_, runs)| *runs < TRIES) {
            *runs += 1;
            self.last = Some(Run::new(Some(step.clone())));
            return self.last.clone();
        }
        let is_by_chance = |step: &Step| BY_CHANCE.iter().any(|(kind, _)| step.name.starts_with(kind));
        let (by_chance, others): (Vec<_>, Vec<_>) = open.into_iter().partition(|(step, _)| is_by_chance(step));
        assert!(others.is_empty(), "never stopped at {others:?} (with the number of tries), only at {had:?}");
        if !by_chance.is_empty() {
            println!("NEVER STOPPED AT {by_chance:?} (with the number of tries)");
        }
        self.last = Some(last);
        None
    }
}
