//! Many commits of a pack at once, for a walk that needs a large part of a history: only the date and the parents of each.
//!
//! A pack keeps its commits next to each other, so a walk that asked for one will soon ask for its neighbours. The pack is
//! divided into stretches; the ones that are asked for next are read and unpacked by several threads. A commit is known by the
//! position of its name in the pack's index: four bytes instead of a name, and no search when a child names its parent again.
//!
//! Only what is plain is read here (index version 2, whole commits, the repository's own packs). Everything else (a commit
//! stored as a difference, loose, or in another repository's objects) is left to the caller, who reads it through libgit2; so is
//! all that does not look right (a pack that is cut off, an index of another pack, a commit that does not unpack), and libgit2
//! says what is wrong. What a file says never decides how much memory is taken: the size of the file does.
//!
//! Nothing is mapped into memory: a mapped file that another computer makes shorter (a network disk) ends the process. The
//! packs are open only as long as the walk; Git can delete an open one, on Windows too.
//! Formats: Git's documentation, gitformat-pack.

use crate::object_id::{Format, LONGEST_RAW};
use flate2::{Decompress, FlushDecompress, Status};
use git2::Oid;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The part of a pack that is read in one go.
const STRETCH: u64 = 128 * 1024;
/// A reference to `Batch::foreign` in place of a position.
pub(crate) const FOREIGN: u32 = 1 << 31;
const COMMIT: u8 = 1;

/// The date and the parents a commit's text names.
pub(crate) struct Header {
    pub(crate) date: u64,
    pub(crate) parents: Vec<Oid>,
}

/// One commit of a stretch. Parents are positions, or `FOREIGN` and an index into [`Batch::foreign`].
pub(crate) struct Found {
    pub(crate) position: u32,
    pub(crate) date: u64,
    /// `first..first + count` of [`Batch::parents`]
    pub(crate) first: u32,
    pub(crate) count: u32,
}

#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) commits: Vec<Found>,
    pub(crate) parents: Vec<u32>,
    pub(crate) foreign: Vec<Oid>,
    /// Commits whose text is not as long as the pack says: position, stated and real length.
    pub(crate) damaged: Vec<(u32, u64, u64)>,
    bytes: u64,
    /// (probe: the texts, when they are checked)
    pub(crate) texts: Vec<u8>,
}

/// How many commits were read out of packs here in this process (for tests).
pub(crate) static READ: AtomicUsize = AtomicUsize::new(0);

struct Pack {
    index: Vec<u8>,
    file: File,
    /// Where the objects end and the checksum begins.
    end: u64,
    first: u32,
    count: u32,
    /// The positions in the order of the pack: those of stretch `n` are `ordered[starts[n]..starts[n + 1]]`.
    ordered: Vec<u32>,
    starts: Vec<u32>,
    read: Vec<bool>,
    /// The stretch read last, and how many were read with it: neighbours are read ahead in growing numbers.
    last: usize,
    ahead: usize,
    bytes: u64,
    commits: u64,
}

pub(crate) struct Packs {
    packs: Vec<Pack>,
    total: u32,
    format: Format,
    name: usize,
    pub(crate) threads: usize,
    /// (probe: compute the hash of each commit and keep its text)
    pub(crate) checks: bool,
}

fn be32(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(unix)]
pub(crate) fn read_at(file: &File, buffer: &mut [u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, at)
}

#[cfg(windows)]
pub(crate) fn read_at(file: &File, mut buffer: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !buffer.is_empty() {
        let read = std::os::windows::fs::FileExt::seek_read(file, buffer, at)?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer = &mut buffer[read..];
        at += read as u64;
    }
    Ok(())
}

impl Pack {
    fn open(index: &Path, name: usize, first: u32) -> Option<Pack> {
        let file = File::open(index.with_extension("pack")).ok()?;
        let end = file.metadata().ok()?.len().checked_sub(name as u64)?;
        let index = std::fs::read(index).ok()?;
        if index.get(..8)? != b"\xfftOc\0\0\0\x02" {
            return None;
        }
        let count = be32(&index, 8 + 255 * 4);
        if (index.len() as u64) < 8 + 1024 + u64::from(count) * (name as u64 + 8) + 2 * name as u64 {
            return None;
        }
        // both files end with the pack's checksum: the index belongs to this pack, and the pack has its end
        let mut checksum = [0; LONGEST_RAW];
        read_at(&file, &mut checksum[..name], end).ok()?;
        if index[index.len() - 2 * name..index.len() - name] != checksum[..name] {
            return None;
        }
        let mut pack = Pack {
            index,
            file,
            end,
            first,
            count,
            ordered: Vec::new(),
            starts: Vec::new(),
            read: Vec::new(),
            last: usize::MAX,
            ahead: 1,
            bytes: 0,
            commits: 0,
        };
        // every object to its stretch: count, then place
        let stretches = usize::try_from(end / STRETCH + 1).ok()?;
        let mut starts = vec![0u32; stretches + 1];
        for local in 0..count {
            let stretch = (pack.offset(local, name)? / STRETCH) as usize;
            *starts.get_mut(stretch + 1)? += 1;
        }
        for n in 1..starts.len() {
            starts[n] += starts[n - 1];
        }
        let mut next = starts.clone();
        pack.ordered = vec![0; count as usize];
        for local in 0..count {
            let place = &mut next[(pack.offset(local, name)? / STRETCH) as usize];
            pack.ordered[*place as usize] = local;
            *place += 1;
        }
        pack.starts = starts;
        pack.read = vec![false; stretches];
        Some(pack)
    }

    /// Where the object at `local` begins in the pack.
    fn offset(&self, local: u32, name: usize) -> Option<u64> {
        let offsets = 8 + 1024 + self.count as usize * (name + 4);
        let short = be32(&self.index, offsets + local as usize * 4);
        if short >> 31 == 0 {
            return Some(u64::from(short));
        }
        let at = offsets + self.count as usize * 4 + (short & 0x7fff_ffff) as usize * 8;
        Some(u64::from_be_bytes(self.index.get(at..at + 8)?.try_into().ok()?))
    }

    fn name(&self, local: u32, name: usize) -> &[u8] {
        let at = 8 + 1024 + local as usize * name;
        &self.index[at..at + name]
    }

    fn find(&self, wanted: &[u8]) -> Option<u32> {
        let slot = usize::from(wanted[0]);
        let mut low = if slot == 0 { 0 } else { be32(&self.index, 8 + (slot - 1) * 4) };
        let mut high = be32(&self.index, 8 + slot * 4).min(self.count);
        while low < high {
            let middle = low + (high - low) / 2;
            match self.name(middle, wanted.len()).cmp(wanted) {
                std::cmp::Ordering::Equal => return Some(middle),
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }
}

/// What one thread needs again and again.
struct Tools {
    inflate: Decompress,
    input: Vec<u8>,
    text: Vec<u8>,
    entries: Vec<(u64, u32)>,
    parents: Vec<Oid>,
}

impl Packs {
    /// The packs in `objects`. None when none can be read here.
    pub(crate) fn open(objects: &Path, format: Format) -> Option<Packs> {
        let name = format.raw_len();
        let list = || -> Option<Vec<(u64, PathBuf)>> {
            let mut indexes: Vec<_> = std::fs::read_dir(objects.join("pack"))
                .ok()?
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ending| ending == "idx"))
                .filter_map(|entry| Some((entry.metadata().ok()?.len(), entry.path())))
                .collect();
            // most commits are in the largest: it is asked first
            indexes.sort_by(|a, b| b.cmp(a));
            Some(indexes)
        };
        let mut indexes = list()?;
        // Git repacks at any time: when one of them is gone, there is a new one
        if indexes.iter().any(|(_, index)| !index.with_extension("pack").exists()) {
            indexes = list()?;
        }
        let (mut packs, mut total) = (Vec::new(), 0u32);
        for (_, index) in indexes {
            let Some(pack) = Pack::open(&index, name, total) else { continue };
            total = total.checked_add(pack.count).filter(|total| *total < FOREIGN >> 1)?;
            packs.push(pack);
        }
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().clamp(1, 6));
        (total > 0).then_some(Packs { packs, total, format, name, threads, checks: false })
    }

    /// The number of positions.
    pub(crate) fn len(&self) -> usize {
        self.total as usize
    }

    pub(crate) fn find(&self, id: &Oid) -> Option<u32> {
        self.packs.iter().find_map(|pack| Some(pack.first + pack.find(id.as_bytes())?))
    }

    fn pack_of(&self, position: u32) -> usize {
        self.packs.partition_point(|pack| pack.first + pack.count <= position)
    }

    pub(crate) fn name(&self, position: u32) -> Option<Oid> {
        let pack = self.packs.get(self.pack_of(position))?;
        self.format.id_of(pack.name(position - pack.first, self.name)).ok()
    }

    /// The commits around `position`: its stretch, and with it the next ones in the direction of the walk. Empty when they were
    /// read before, or when so little of the pack is commits that single reads are cheaper.
    pub(crate) fn around(&mut self, position: u32) -> Vec<Batch> {
        let at = self.pack_of(position);
        let (name, threads) = (self.name, self.threads);
        let pack = &mut self.packs[at];
        let Some(offset) = pack.offset(position - pack.first, name) else { return Vec::new() };
        let stretch = (offset / STRETCH) as usize;
        if pack.read[stretch] || (pack.bytes > 64 << 20 && pack.bytes / (pack.commits + 1) > 4096) {
            return Vec::new();
        }
        // a neighbour of what was read last: twice as many as then
        let near = |edge: usize| edge.abs_diff(stretch) <= 2;
        let backwards = pack.last != usize::MAX && stretch < pack.last;
        pack.ahead = if near(pack.last) { (pack.ahead * 2).min(threads * 8) } else { 1 };
        let mut wanted = Vec::with_capacity(pack.ahead);
        let mut next = Some(stretch);
        while let Some(n) = next.filter(|n| *n < pack.read.len() && !pack.read[*n] && wanted.len() < pack.ahead) {
            pack.read[n] = true;
            wanted.push(n);
            next = if backwards { n.checked_sub(1) } else { n.checked_add(1) };
        }
        pack.last = wanted.last().copied().unwrap_or(stretch);
        let this = &*self;
        let batches = if wanted.len() < 4 || threads == 1 {
            vec![this.read(at, &wanted)]
        } else {
            let share = wanted.len().div_ceil(threads);
            std::thread::scope(|scope| {
                let workers: Vec<_> =
                    wanted.chunks(share).map(|part| scope.spawn(move || this.read(at, part))).collect();
                workers.into_iter().filter_map(|worker| worker.join().ok()).collect()
            })
        };
        let pack = &mut self.packs[at];
        for batch in &batches {
            pack.bytes += batch.bytes;
            pack.commits += batch.commits.len() as u64;
            READ.fetch_add(batch.commits.len(), Ordering::Relaxed);
        }
        batches
    }

    fn read(&self, pack: usize, stretches: &[usize]) -> Batch {
        let mut batch = Batch::default();
        let mut tools = Tools {
            inflate: Decompress::new(true),
            input: Vec::new(),
            text: vec![0; 16 * 1024],
            entries: Vec::new(),
            parents: Vec::new(),
        };
        for stretch in stretches {
            // (what cannot be read is not in the batch: the caller asks libgit2, which says why)
            let _ = self.read_stretch(&self.packs[pack], *stretch, &mut tools, &mut batch);
        }
        batch
    }

    fn read_stretch(&self, pack: &Pack, stretch: usize, tools: &mut Tools, batch: &mut Batch) -> Option<()> {
        let members = &pack.ordered[pack.starts[stretch] as usize..pack.starts[stretch + 1] as usize];
        tools.entries.clear();
        for local in members {
            tools.entries.push((pack.offset(*local, self.name)?, *local));
        }
        tools.entries.sort_unstable();
        let begin = tools.entries.first()?.0;
        // the last one may reach into the next stretch; a commit longer than this is left to the caller
        let end = (tools.entries.last()?.0 + 8 * 1024).min(pack.end);
        tools.input.resize(usize::try_from(end.checked_sub(begin)?).ok()?, 0);
        read_at(&pack.file, &mut tools.input, begin).ok()?;
        batch.bytes += tools.input.len() as u64;
        for n in 0..tools.entries.len() {
            let (offset, local) = tools.entries[n];
            let mut at = (offset - begin) as usize;
            let Some(first) = tools.input.get(at).copied() else { continue };
            if first >> 4 & 7 != COMMIT {
                continue;
            }
            let (mut stated, mut shift) = (u64::from(first & 0x0f), 4);
            while tools.input.get(at).is_some_and(|byte| byte & 0x80 != 0) {
                at += 1;
                let more = u64::from(tools.input.get(at).copied().unwrap_or(0) & 0x7f);
                stated = stated.saturating_add(more.saturating_mul(1u64.checked_shl(shift).unwrap_or(0)));
                shift += 7;
            }
            let Some(packed) = tools.input.get(at + 1..) else { continue };
            tools.inflate.reset(true);
            // (to its end, so that its checksum counts)
            if !matches!(
                tools.inflate.decompress(packed, &mut tools.text, FlushDecompress::Finish),
                Ok(Status::StreamEnd)
            ) {
                continue;
            }
            let long = tools.inflate.total_out();
            if long != stated {
                batch.damaged.push((pack.first + local, stated, long));
                continue;
            }
            let text = &tools.text[..long as usize];
            if self.checks {
                if self.format.hash(git2::ObjectType::Commit, text).ok()?.as_bytes() != pack.name(local, self.name) {
                    batch.damaged.push((pack.first + local, stated, long));
                    continue;
                }
                batch.texts.extend_from_slice(text);
            }
            let Some(date) = parse(text, self.format, &mut tools.parents) else { continue };
            let from = batch.parents.len() as u32;
            for parent in &tools.parents {
                let reference = self.find(parent).unwrap_or_else(|| {
                    batch.foreign.push(*parent);
                    FOREIGN | (batch.foreign.len() - 1) as u32
                });
                batch.parents.push(reference);
            }
            let count = tools.parents.len() as u32;
            batch.commits.push(Found { position: pack.first + local, date, first: from, count });
        }
        Some(())
    }
}

/// The date and the parents of a commit's text. None when it is no commit.
pub(crate) fn header(text: &[u8], format: Format) -> Option<Header> {
    let mut parents = Vec::new();
    let date = parse(text, format, &mut parents)?;
    Some(Header { date, parents })
}

fn parse(text: &[u8], format: Format, parents: &mut Vec<Oid>) -> Option<u64> {
    parents.clear();
    let mut rest = text.strip_prefix(b"tree ")?;
    let digits = format.hex_len();
    if rest.get(digits) != Some(&b'\n') {
        return None;
    }
    unhex(&rest[..digits], format)?;
    rest = &rest[digits + 1..];
    while let Some(line) = rest.strip_prefix(b"parent ") {
        if line.get(digits) != Some(&b'\n') {
            return None;
        }
        parents.push(unhex(&line[..digits], format)?);
        rest = &line[digits + 1..];
    }
    // the author's line, then the committer's
    let line_end = rest.iter().position(|byte| *byte == b'\n').unwrap_or(rest.len());
    let rest = rest.get(line_end + 1..).unwrap_or_default();
    let Some(line) = rest.strip_prefix(b"committer ") else { return Some(0) };
    let line = &line[..line.iter().position(|byte| *byte == b'\n').unwrap_or(line.len())];
    Some(date(line))
}

/// The committer's date in seconds as Git takes it: the number after the last `>`. No number is the oldest date; one below zero
/// or too large counts as very new.
fn date(line: &[u8]) -> u64 {
    let Some(bracket) = line.iter().rposition(|byte| *byte == b'>') else { return 0 };
    let number = line[bracket + 1..].trim_ascii_start();
    let digits = number.strip_prefix(b"-").unwrap_or(number);
    let mut value = 0u64;
    let mut any = false;
    for digit in digits.iter().take_while(|byte| byte.is_ascii_digit()) {
        any = true;
        value = value.saturating_mul(10).saturating_add(u64::from(digit - b'0'));
    }
    if any && digits.len() < number.len() && value > 0 { u64::MAX } else { value }
}

fn unhex(text: &[u8], format: Format) -> Option<Oid> {
    let mut bytes = [0; LONGEST_RAW];
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    for (byte, pair) in bytes.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    format.id_of(&bytes[..text.len() / 2]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_committers_date_is_the_number_after_the_last_bracket() {
        for (line, expected) in [
            ("P <p> 800 +0000", 800),
            ("P <p> 0500 +0000", 500),
            ("P <p p> x> 800 +0000", 800),
            ("P <p>", 0),
            ("P <p> abc", 0),
            ("no brackets 5", 0),
            ("P <p> -5 +0000", u64::MAX),
            ("P <p> 99999999999999999999 +0000", u64::MAX),
        ] {
            assert_eq!(date(line.as_bytes()), expected, "{line}");
        }
    }

    #[test]
    fn the_text_of_a_commit_gives_its_parents_in_order() {
        let (one, two) = ("1".repeat(Format::Sha1.hex_len()), "2".repeat(Format::Sha1.hex_len()));
        let text = format!(
            "tree {one}\nparent {two}\nparent {one}\nauthor A <a> 1 +0000\ncommitter C <c> 7 +0000\n\nparent {one}\n"
        );
        let read = header(text.as_bytes(), Format::Sha1).unwrap();
        assert_eq!(read.parents.iter().map(Oid::to_string).collect::<Vec<_>>(), [two, one]);
        assert_eq!(read.date, 7);
        assert!(header(b"tree 12\n", Format::Sha1).is_none() && header(b"", Format::Sha1).is_none());
    }
}
