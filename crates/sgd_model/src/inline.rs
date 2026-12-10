//! Inline word changes of a replaced line. C#: `ComparisonBuilder.InlineDifference` (same tokens, same similarity
//! rule, same joining of marks). Works on `char`s; spans are returned as char ranges.

/// The share of a line's words and symbols that must be unchanged for its changes to be marked.
pub const INLINE_SIMILARITY: f64 = 0.3;

/// Combining marks, joiners and format characters: part of a word, zero width.
pub(crate) fn is_zero_width(c: char) -> bool {
    matches!(
        c as u32,
        0x300..=0x36F
            | 0x483..=0x489
            | 0x591..=0x5BD
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
    )
}

/// Part of a word. Astral characters, combining marks and joiners count, so a mark never splits a character.
fn is_word(c: char) -> bool {
    if (c as u32) < 0x80 {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    c.is_alphanumeric() || (c as u32) > 0xFFFF || is_zero_width(c)
}

/// The number of words and symbols (blanks do not count).
fn solid(text: &[char]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < text.len() {
        let c = text[index];
        index += 1;
        if is_word(c) {
            count += 1;
            while index < text.len() && is_word(text[index]) {
                index += 1;
            }
        } else if !c.is_whitespace() {
            count += 1;
        }
    }
    count
}

/// Splits into words and single other characters: `starts` gets each token's start and, last, the text length.
fn tokenize(text: &[char], starts: &mut Vec<usize>) -> usize {
    starts.clear();
    let mut index = 0;
    while index < text.len() {
        starts.push(index);
        let c = text[index];
        index += 1;
        if !is_word(c) {
            continue;
        }
        while index < text.len() && is_word(text[index]) {
            index += 1;
        }
    }
    let count = starts.len();
    starts.push(text.len());
    count
}

/// Trimming `head` and `tail` characters would cut a combining sequence.
fn splits_pair(word: &[char], head: usize, tail: usize) -> bool {
    let joins = |c: char| (c as u32) > 0x2FF && !c.is_alphanumeric();
    (head > 0 && head < word.len() && joins(word[head]))
        || (tail > 0 && tail < word.len() && joins(word[word.len() - tail]))
}

/// Adds [from, to), joining it to the previous span when only blanks lie between them.
fn append(spans: &mut Vec<(usize, usize)>, text: &[char], from: usize, to: usize) {
    if to <= from {
        return;
    }
    if let Some(&(start, len)) = spans.last() {
        let gap = &text[start + len..from];
        if gap.iter().all(|c| c.is_whitespace()) {
            *spans.last_mut().unwrap() = (start, to - start);
            return;
        }
    }
    spans.push((from, to - from));
}

/// Reused buffers, so a 60,000-line rewrite does not allocate per pair.
#[derive(Default)]
pub struct InlineScratch {
    before_starts: Vec<usize>,
    after_starts: Vec<usize>,
    lcs: Vec<u32>,
    pub before_spans: Vec<(usize, usize)>,
    pub after_spans: Vec<(usize, usize)>,
}

impl InlineScratch {
    /// The changed parts of a replaced line, in whole words: "attempt" → "attempts" marks both words, never a single
    /// letter. Lines that share less than `min_similarity` of their text get no marks at all: the row tint already
    /// says the line was rewritten. A pure insertion or deletion inside a line is always marked. The spans land in
    /// `before_spans` and `after_spans` (char ranges, `(start, len)`).
    pub fn difference(&mut self, before: &[char], after: &[char], min_similarity: f64) {
        self.before_spans.clear();
        self.after_spans.clear();

        let mut prefix = 0;
        let shorter = before.len().min(after.len());
        while prefix < shorter && before[prefix] == after[prefix] {
            prefix += 1;
        }
        let mut before_end = before.len();
        let mut after_end = after.len();
        while before_end > prefix && after_end > prefix && before[before_end - 1] == after[after_end - 1] {
            before_end -= 1;
            after_end -= 1;
        }
        if before_end == prefix && after_end == prefix {
            return;
        }

        // Move both cuts outward to word boundaries so a mark never starts or ends inside a word.
        if prefix > 0
            && is_word(before[prefix - 1])
            && ((prefix < before.len() && is_word(before[prefix])) || (prefix < after.len() && is_word(after[prefix])))
        {
            while prefix > 0 && is_word(before[prefix - 1]) {
                prefix -= 1;
            }
        }
        if before_end < before.len()
            && is_word(before[before_end])
            && ((before_end > prefix && is_word(before[before_end - 1]))
                || (after_end > prefix && is_word(after[after_end - 1])))
        {
            while before_end < before.len() && is_word(before[before_end]) {
                before_end += 1;
                after_end += 1;
            }
        }

        let n = before_end - prefix;
        let m = after_end - prefix;
        if n == 0 || m == 0 {
            if n != 0 {
                self.before_spans.push((prefix, n));
            }
            if m != 0 {
                self.after_spans.push((prefix, m));
            }
            return;
        }

        let before_middle = &before[prefix..prefix + n];
        let after_middle = &after[prefix..prefix + m];
        // Similarity counts words and symbols, not characters: one long name replaced in an otherwise unchanged line
        // is still the same line.
        let mut shared = solid(&before[..prefix]) + solid(&before[before_end..]);
        let longest = shared + solid(before_middle).max(solid(after_middle));

        let before_count = tokenize(before_middle, &mut self.before_starts);
        let after_count = tokenize(after_middle, &mut self.after_starts);
        if (before_count as u64) * (after_count as u64) > 16_384 {
            // Too many words to align cheaply: the whole middle is one change.
            self.before_spans.push((prefix, n));
            self.after_spans.push((prefix, m));
        } else {
            let width = after_count + 1;
            self.lcs.clear();
            self.lcs.resize((before_count + 1) * width, 0);
            let bs = &self.before_starts;
            let as_ = &self.after_starts;
            let same = |a: usize, b: usize| before_middle[bs[a]..bs[a + 1]] == after_middle[as_[b]..as_[b + 1]];
            for i in (0..before_count).rev() {
                let row = i * width;
                let below = row + width;
                for j in (0..after_count).rev() {
                    self.lcs[row + j] = if same(i, j) {
                        self.lcs[below + j + 1] + 1
                    } else {
                        self.lcs[below + j].max(self.lcs[row + j + 1])
                    };
                }
            }

            let mut a = 0;
            let mut b = 0;
            while a < before_count || b < after_count {
                let (a0, b0) = (a, b);
                while a < before_count && b < after_count && !same(a, b) {
                    if self.lcs[(a + 1) * width + b] >= self.lcs[a * width + b + 1] {
                        a += 1;
                    } else {
                        b += 1;
                    }
                }
                if a == before_count || b == after_count {
                    a = before_count;
                    b = after_count;
                }
                shared += add_change(
                    before,
                    after,
                    prefix,
                    bs,
                    as_,
                    (a0, a, b0, b),
                    &mut self.before_spans,
                    &mut self.after_spans,
                );
                while a < before_count && b < after_count && same(a, b) {
                    if !before_middle[bs[a]].is_whitespace() {
                        shared += 1;
                    }
                    a += 1;
                    b += 1;
                }
            }
        }

        if longest > 0 && (shared as f64) < min_similarity * longest as f64 {
            self.before_spans.clear();
            self.after_spans.clear();
        }
    }
}

/// One replaced stretch: token ranges [a0, a1) before and [b0, b1) after, added as character spans. Returns 1 when
/// the two sides still share part of a word inside it, else 0.
#[allow(clippy::too_many_arguments)]
fn add_change(
    before: &[char],
    after: &[char],
    prefix: usize,
    before_starts: &[usize],
    after_starts: &[usize],
    (a0, a1, b0, b1): (usize, usize, usize, usize),
    before_spans: &mut Vec<(usize, usize)>,
    after_spans: &mut Vec<(usize, usize)>,
) -> usize {
    let mut before_from = prefix + before_starts[a0];
    let mut before_to = prefix + before_starts[a1];
    let mut after_from = prefix + after_starts[b0];
    let mut after_to = prefix + after_starts[b1];
    let mut kept = 0;
    // One long word replaced by one long word that is mostly the same ("ReadSettingsAsync" → "ReadSettings2Async"):
    // mark only the part that differs.
    if a1 - a0 == 1 && b1 - b0 == 1 {
        let left = &before[before_from..before_to];
        let right = &after[after_from..after_to];
        let least = left.len().min(right.len());
        if least >= 8 {
            let head = left.iter().zip(right).take_while(|(l, r)| l == r).count();
            let mut tail = 0;
            while tail < least - head && left[left.len() - (tail + 1)] == right[right.len() - (tail + 1)] {
                tail += 1;
            }
            if (head + tail) * 10 >= least * 6 && !splits_pair(left, head, tail) && !splits_pair(right, head, tail) {
                before_from += head;
                before_to -= tail;
                after_from += head;
                after_to -= tail;
                kept = 1;
            }
        }
    }
    append(before_spans, before, before_from, before_to);
    append(after_spans, after, after_from, after_to);
    kept
}
