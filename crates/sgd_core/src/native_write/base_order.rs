//! Which of several merge bases of one second Git takes first. The order shows in the result of a merge (the text of a
//! recursive merge base, its conflicts), and `git merge-base --all` prints it. What decides was found by comparing a rule
//! with Git's answers for generated histories, which is what the twin
//! `merge_bases_of_generated_histories_come_in_gits_order` still does:
//!
//! - the two tips are visited first, then their ancestors: the newest one that is waiting, and of one date the one that has
//!   waited longest;
//! - a visited commit makes its parents wait, in their order, unless they wait already or have nothing to learn from it;
//! - a merge base counts from the visit at which both tips are known to lead to it.

use super::merge_compute::Tip;
use anyhow::Result;
use git2::{Oid, Repository};
use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

/// The dates Git and libgit2 read alike in every commit on the way (0 is what both make of a missing one).
const COMPARABLE: std::ops::Range<i64> = 0..1 << 34;

/// The name of a commit is a hash already: a part of it will do, and a long history is looked up a lot.
#[derive(Default)]
struct PartOfTheName(u64);

impl Hasher for PartOfTheName {
    fn write(&mut self, bytes: &[u8]) {
        let part = bytes.first_chunk().map_or(bytes.len() as u64, |part| u64::from_le_bytes(*part));
        self.0 = self.0.rotate_left(5) ^ part;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

struct Commit {
    date: i64,
    parents: Vec<Tip>,
    /// Its name, when it is one of the merge bases that are to be put in order.
    base: Option<Oid>,
    /// Whether the first and the second of the two commits asked about lead here.
    led_to_by: [bool; 2],
    is_waiting: bool,
}

/// The history as far as it was visited.
struct Visits<'r> {
    repo: &'r Repository,
    bases: &'r [Oid],
    commits: Vec<Commit>,
    places: HashMap<Tip, usize, BuildHasherDefault<PartOfTheName>>,
    /// The date, the number of the arrival, and the place in `commits`; the next one is the greatest.
    waiting: BinaryHeap<(i64, Reverse<usize>, usize)>,
    arrivals: usize,
}

impl Visits<'_> {
    /// False when the commit has a date that Git may read in another way.
    fn arrive(&mut self, tip: &Tip, led_to_by: [bool; 2]) -> Result<bool> {
        let place = match self.places.entry(tip.clone()) {
            Entry::Occupied(place) => *place.get(),
            Entry::Vacant(place) => {
                let commit = read(self.repo, self.bases, tip)?;
                if !COMPARABLE.contains(&commit.date) {
                    return Ok(false);
                }
                self.commits.push(commit);
                *place.insert(self.commits.len() - 1)
            }
        };
        let commit = &mut self.commits[place];
        let known = commit.led_to_by;
        commit.led_to_by = [known[0] || led_to_by[0], known[1] || led_to_by[1]];
        if commit.led_to_by != known && !commit.is_waiting {
            commit.is_waiting = true;
            self.arrivals += 1;
            self.waiting.push((commit.date, Reverse(self.arrivals), place));
        }
        Ok(true)
    }
}

fn read(repo: &Repository, bases: &[Oid], tip: &Tip) -> Result<Commit> {
    let (date, parents, base) = match tip {
        Tip::Commit(id) => {
            let commit = repo.find_commit(*id)?;
            let parents = commit.parent_ids().map(Tip::Commit).collect();
            (commit.time().seconds(), parents, bases.contains(id).then_some(*id))
        }
        Tip::Merged(parents) => (0, parents.0.clone(), None),
    };
    Ok(Commit { date, parents, base, led_to_by: [false; 2], is_waiting: false })
}

/// `bases`, which are the merge bases of the two `tips`, with the oldest first, as a merge takes them. None when Git's
/// order is not known.
pub(super) fn oldest_first(repo: &Repository, tips: [&Tip; 2], bases: &[Oid]) -> Result<Option<Vec<Oid>>> {
    let mut visits = Visits {
        repo,
        bases,
        commits: Vec::new(),
        places: HashMap::default(),
        waiting: BinaryHeap::new(),
        arrivals: 0,
    };
    if !visits.arrive(tips[0], [true, false])? || !visits.arrive(tips[1], [false, true])? {
        return Ok(None);
    }
    let mut found: Vec<(i64, Oid)> = Vec::with_capacity(bases.len());
    while found.len() < bases.len() {
        let Some((date, _, place)) = visits.waiting.pop() else { return Ok(None) };
        let commit = &mut visits.commits[place];
        commit.is_waiting = false;
        let led_to_by = commit.led_to_by;
        // What lies behind a merge base is no merge base and leads to none, so nobody has to go there.
        if let Some(id) = commit.base
            && led_to_by == [true, true]
        {
            found.push((date, id));
            continue;
        }
        let parents = std::mem::take(&mut commit.parents);
        for parent in &parents {
            if !visits.arrive(parent, led_to_by)? {
                return Ok(None);
            }
        }
        // (it is visited again when the other tip turns out to lead here too)
        visits.commits[place].parents = parents;
    }
    // (Git sorts what it found with the newest first, and a merge begins at the other end)
    found.reverse();
    found.sort_by_key(|(date, _)| *date);
    Ok(Some(found.into_iter().map(|(_, id)| id).collect()))
}
