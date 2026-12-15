//! Git's similarity of two files, the number rename detection (`-M`) goes by and prints as `similarity index NN%`
//! (diffcore-delta.c `hash_chars` and `diffcore_count_changes`, diffcore-rename.c `estimate_similarity`). Only the
//! regular-file case is reproduced; anything else is not a rename here.

use std::collections::HashMap;

/// diffcore.h `MAX_SCORE`.
pub(crate) const MAX_SCORE: u64 = 60_000;
/// diffcore.h `DEFAULT_RENAME_SCORE`: the 50 % `-M` uses.
pub(crate) const MINIMUM_SCORE: u64 = 30_000;
/// diffcore-delta.c `HASHBASE`.
const HASHBASE: u32 = 107_927;

/// diffcore-delta.c `hash_chars`: the bytes of `data` cut into lines of at most 64 bytes, each hashed, as a list of
/// (hash, total bytes of the lines with that hash) in hash order. `is_text` makes the hash skip the CR of a CRLF.
pub(crate) fn span_hashes(data: &[u8], is_text: bool) -> Vec<(u32, u32)> {
    let mut totals: HashMap<u32, u32> = HashMap::new();
    let (mut accum1, mut accum2, mut n) = (0u32, 0u32, 0u32);
    for (i, &byte) in data.iter().enumerate() {
        let c = byte as u32;
        let old_1 = accum1;
        if is_text && byte == b'\r' && data.get(i + 1) == Some(&b'\n') {
            continue;
        }
        accum1 = (accum1 << 7) ^ (accum2 >> 25);
        accum2 = (accum2 << 7) ^ (old_1 >> 25);
        accum1 = accum1.wrapping_add(c);
        n += 1;
        if n < 64 && byte != b'\n' {
            continue;
        }
        let hash = accum1.wrapping_add(accum2.wrapping_mul(0x61)) % HASHBASE;
        *totals.entry(hash).or_insert(0) += n;
        n = 0;
        accum1 = 0;
        accum2 = 0;
    }
    if n > 0 {
        let hash = accum1.wrapping_add(accum2.wrapping_mul(0x61)) % HASHBASE;
        *totals.entry(hash).or_insert(0) += n;
    }
    let mut list: Vec<(u32, u32)> = totals.into_iter().collect();
    list.sort_unstable();
    list
}

/// Git's NUL-in-the-first-8000-bytes test for "binary", which `hash_chars` asks.
fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

/// `estimate_similarity` of a deleted `src` and a created `dst`, both regular files: the score out of `MAX_SCORE`
/// (0 where Git would not even try: the sizes differ too much, or the new file is empty).
pub(super) fn score(src: &[u8], dst: &[u8]) -> u64 {
    let max_size = src.len().max(dst.len()) as u64;
    let base_size = src.len().min(dst.len()) as u64;
    let delta_size = max_size - base_size;
    // The edit that changes the size too much is not considered.
    if max_size * (MAX_SCORE - MINIMUM_SCORE) < delta_size * MAX_SCORE || dst.is_empty() {
        return 0;
    }
    let source = span_hashes(src, !is_binary(src));
    let destination = span_hashes(dst, !is_binary(dst));
    let (mut copied, mut i, mut j) = (0u64, 0, 0);
    while i < source.len() || j < destination.len() {
        let (source_count, destination_count) = match (source.get(i), destination.get(j)) {
            (Some(s), Some(d)) if s.0 == d.0 => {
                i += 1;
                j += 1;
                (s.1, d.1)
            }
            (Some(s), Some(d)) if s.0 < d.0 => {
                i += 1;
                (s.1, 0)
            }
            (Some(_), Some(d)) => {
                j += 1;
                (0, d.1)
            }
            (Some(s), None) => {
                i += 1;
                (s.1, 0)
            }
            (None, Some(d)) => {
                j += 1;
                (0, d.1)
            }
            (None, None) => break,
        };
        copied += source_count.min(destination_count) as u64;
    }
    copied * MAX_SCORE / max_size
}

/// The `similarity index` percentage of a score (diff.c `similarity_index`).
pub(super) fn percent(score: u64) -> u64 {
    score * 100 / MAX_SCORE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_content_scores_the_maximum_and_unrelated_content_scores_nothing() {
        let text = b"one\ntwo\nthree\nfour\n";
        assert_eq!(score(text, text), MAX_SCORE);
        assert_eq!(score(text, b"completely different words here\n"), 0);
        assert_eq!(percent(score(text, text)), 100);
    }
}
