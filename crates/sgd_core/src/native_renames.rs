//! Git's rename detection (`-M`) for a list of deleted and a list of created files: diffcore-rename.c's order of
//! preference, which is what `git status` and `git diff-tree -M` print.
//!
//! 1. Exact renames: a created file pairs with a deleted file of the same content (`find_exact_renames`). Among several
//!    it takes the first unused one with the same file name, else the first unused one.
//! 2. File names: a name that is unique among the remaining deleted files and among the remaining created ones pairs them
//!    when they are at least 75 % alike (`find_basename_matches`), whatever else would score better.
//! 3. The best score: every remaining created file keeps its four best candidates (by score, then by file name), and
//!    the pairs are taken from the best score down (`find_renames`), unless there are too many candidates
//!    (`too_many_rename_candidates`: `diff.renameLimit`, 1000 unless a command says otherwise).
//!
//! (With 1,100 candidates Git 2.46 pairs nothing but the exact copies and the file-name matches: measured.)
//!
//! "Alike enough" is a score of 50 % (`native_similarity`). Only regular files are scored; links and submodules are
//! renamed by identity alone. Both lists are in Git's order, by path.

use crate::native_patch::similarity::{MAX_SCORE, MINIMUM_SCORE, span_hashes};
use crate::process::Decline;
use git2::Oid;
use std::collections::HashMap;

/// A deleted or a created file.
pub(crate) struct Candidate {
    pub path: String,
    pub id: Oid,
    pub mode: u32,
}

/// A rename: the deleted file `source` became the created file `target` (indexes into the lists given).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pair {
    pub source: usize,
    pub target: usize,
    pub score: u64,
}

/// Most pairs the content comparison is done for; above it the answer is not given (Git would take as long).
const PAIR_BUDGET: u64 = 400_000;
/// diffcore-rename.c `NUM_CANDIDATE_PER_DST`.
const CANDIDATES: usize = 4;

fn regular(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755)
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What the score of a file needs, read once: its size and its hashed lines.
struct Content {
    size: u64,
    spans: Vec<(u32, u32)>,
}

struct Contents<'a> {
    read: &'a mut dyn FnMut(Oid) -> Option<Vec<u8>>,
    loaded: HashMap<Oid, std::rc::Rc<Content>>,
}

impl Contents<'_> {
    fn of(&mut self, id: Oid) -> Result<std::rc::Rc<Content>, Decline> {
        if let Some(found) = self.loaded.get(&id) {
            return Ok(found.clone());
        }
        let bytes = (self.read)(id).ok_or_else(|| Decline::new("a file to compare for renames cannot be read"))?;
        let binary = bytes[..bytes.len().min(8000)].contains(&0);
        let content = std::rc::Rc::new(Content { size: bytes.len() as u64, spans: span_hashes(&bytes, !binary) });
        self.loaded.insert(id, content.clone());
        Ok(content)
    }

    /// `estimate_similarity` of two regular files: the score out of `MAX_SCORE` (0 where Git does not even try).
    fn score(&mut self, source: &Candidate, target: &Candidate) -> Result<u64, Decline> {
        if !regular(source.mode) || !regular(target.mode) {
            return Ok(0);
        }
        let (one, two) = (self.of(source.id)?, self.of(target.id)?);
        let max_size = one.size.max(two.size);
        let delta_size = max_size - one.size.min(two.size);
        if max_size * (MAX_SCORE - MINIMUM_SCORE) < delta_size * MAX_SCORE || two.size == 0 {
            return Ok(0);
        }
        let (mut copied, mut i, mut j) = (0u64, 0, 0);
        while i < one.spans.len() && j < two.spans.len() {
            let (a, b) = (one.spans[i], two.spans[j]);
            match a.0.cmp(&b.0) {
                std::cmp::Ordering::Equal => {
                    copied += a.1.min(b.1) as u64;
                    i += 1;
                    j += 1;
                }
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
            }
        }
        Ok(copied * MAX_SCORE / max_size)
    }
}

#[derive(Clone, Copy)]
struct Scored {
    score: i64,
    name_score: i64,
    /// -1: an unused slot.
    target: i64,
    source: usize,
}

/// diffcore-rename.c `score_compare`: negative when `a` is the better pair.
fn compare(a: &Scored, b: &Scored) -> i64 {
    if a.target < 0 {
        return i64::from(b.target >= 0);
    }
    if b.target < 0 {
        return -1;
    }
    if a.score == b.score {
        return b.name_score - a.name_score;
    }
    b.score - a.score
}

/// diffcore-rename.c `record_if_better`.
fn record_if_better(slots: &mut [Scored; CANDIDATES], new: Scored) {
    let mut worst = 0;
    for i in 1..CANDIDATES {
        if compare(&slots[i], &slots[worst]) > 0 {
            worst = i;
        }
    }
    if compare(&slots[worst], &new) > 0 {
        slots[worst] = new;
    }
}

type Taken<'a> = (&'a mut Vec<bool>, &'a mut Vec<bool>, &'a mut Vec<Pair>);

fn take(taken: &mut Taken<'_>, source: usize, target: usize, score: u64) {
    taken.0[source] = true;
    taken.1[target] = true;
    taken.2.push(Pair { source, target, score });
}

/// The renames among `sources` (deleted) and `targets` (created), as Git pairs them. `limit` is `diff.renameLimit`;
/// `read` gives the content of a blob. Declines when a file cannot be read or the comparison would be too large.
pub(crate) fn pair_renames(
    sources: &[Candidate],
    targets: &[Candidate],
    limit: usize,
    read: &mut dyn FnMut(Oid) -> Option<Vec<u8>>,
) -> Result<Vec<Pair>, Decline> {
    let mut pairs: Vec<Pair> = Vec::new();
    if sources.is_empty() || targets.is_empty() {
        return Ok(pairs);
    }
    let mut source_used = vec![false; sources.len()];
    let mut target_done = vec![false; targets.len()];

    // 1. Exact renames.
    let mut by_id: HashMap<Oid, Vec<usize>> = HashMap::new();
    for (index, source) in sources.iter().enumerate() {
        by_id.entry(source.id).or_default().push(index);
    }
    for (target_index, target) in targets.iter().enumerate() {
        let Some(candidates) = by_id.get(&target.id) else { continue };
        let mut best: Option<(usize, u32)> = None;
        for &source_index in candidates {
            let source = &sources[source_index];
            // Links and submodules are renamed only when the modes are the same too.
            if !(regular(source.mode) && regular(target.mode)) && source.mode != target.mode {
                continue;
            }
            if source_used[source_index] {
                continue;
            }
            let score = 1 + u32::from(name_of(&source.path) == name_of(&target.path));
            if best.is_none_or(|(_, best_score)| score > best_score) {
                best = Some((source_index, score));
                if score == 2 {
                    break;
                }
            }
        }
        if let Some((source_index, _)) = best {
            take(&mut (&mut source_used, &mut target_done, &mut pairs), source_index, target_index, MAX_SCORE);
        }
    }
    let remaining_sources = |used: &[bool]| used.iter().filter(|u| !**u).count();
    let remaining_targets = |done: &[bool]| done.iter().filter(|u| !**u).count();
    if remaining_sources(&source_used) == 0 || remaining_targets(&target_done) == 0 {
        return Ok(pairs);
    }

    let mut contents = Contents { read, loaded: HashMap::new() };

    // 2. File names: a name that is unique among the remaining deleted files and among the remaining created ones
    //    pairs them when they are alike enough, even if another file would score better (`find_basename_matches`).
    //    "Alike enough" here is halfway between the minimum score and a perfect one: 75 %, measured against Git 2.46.
    let basename_minimum = MINIMUM_SCORE + (MAX_SCORE - MINIMUM_SCORE) / 2;
    let unique = |names: Vec<(usize, &str)>| -> HashMap<String, Option<usize>> {
        let mut seen: HashMap<String, Option<usize>> = HashMap::new();
        for (index, name) in names {
            seen.entry(name.to_string()).and_modify(|slot| *slot = None).or_insert(Some(index));
        }
        seen
    };
    let source_names = unique(
        sources.iter().enumerate().filter(|(i, _)| !source_used[*i]).map(|(i, c)| (i, name_of(&c.path))).collect(),
    );
    let target_names = unique(
        targets.iter().enumerate().filter(|(i, _)| !target_done[*i]).map(|(i, c)| (i, name_of(&c.path))).collect(),
    );
    for (source_index, source) in sources.iter().enumerate() {
        if source_used[source_index] {
            continue;
        }
        let name = name_of(&source.path);
        let (Some(Some(only_source)), Some(Some(target_index))) = (source_names.get(name), target_names.get(name))
        else {
            continue;
        };
        if *only_source != source_index || target_done[*target_index] {
            continue;
        }
        let score = contents.score(source, &targets[*target_index])?;
        if score >= basename_minimum {
            take(&mut (&mut source_used, &mut target_done, &mut pairs), source_index, *target_index, score);
        }
    }

    // 3. The best scores, if there are not too many candidates.
    let (left_targets, left_sources) = (remaining_targets(&target_done), remaining_sources(&source_used));
    if left_targets == 0 || left_sources == 0 {
        return Ok(pairs);
    }
    let limit = if limit == 0 { 32_767 } else { limit };
    if !((left_targets <= limit || left_sources <= limit)
        && (left_targets as u64) * (left_sources as u64) <= (limit as u64) * (limit as u64))
    {
        return Ok(pairs);
    }
    if (left_targets as u64) * (left_sources as u64) > PAIR_BUDGET {
        return Err(Decline::new("too many deleted and created files to look for renames among"));
    }
    let unused = Scored { score: 0, name_score: 0, target: -1, source: 0 };
    let mut matrix: Vec<Scored> = Vec::with_capacity(left_targets * CANDIDATES);
    for (target_index, target) in targets.iter().enumerate() {
        if target_done[target_index] {
            continue;
        }
        let mut slots = [unused; CANDIDATES];
        for (source_index, source) in sources.iter().enumerate() {
            if source_used[source_index] {
                continue;
            }
            let score = contents.score(source, target)? as i64;
            let name_score = i64::from(name_of(&source.path) == name_of(&target.path));
            record_if_better(
                &mut slots,
                Scored { score, name_score, target: target_index as i64, source: source_index },
            );
        }
        matrix.extend_from_slice(&slots);
    }
    matrix.sort_by(|a, b| compare(a, b).cmp(&0));
    for entry in matrix {
        if entry.target < 0 || entry.score < MINIMUM_SCORE as i64 {
            break;
        }
        let target = entry.target as usize;
        if target_done[target] || source_used[entry.source] {
            continue;
        }
        take(&mut (&mut source_used, &mut target_done, &mut pairs), entry.source, target, entry.score as u64);
    }
    Ok(pairs)
}
