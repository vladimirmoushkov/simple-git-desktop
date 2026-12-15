//! A small reader of the raw `.git/index` file (versions 2, 3 and 4): entries with their flag bits, the extension
//! signatures in file order, and the checksum state. It is the evidence side of the index feature tests: what the file
//! really contains, independent of what either Git or libgit2 reports.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEntry {
    pub path: String,
    pub mode: u32,
    pub oid: String,
    pub stage: u8,
    pub assume_valid: bool,
    pub skip_worktree: bool,
    pub intent_to_add: bool,
}

impl RawEntry {
    /// One comparable line: mode, id, stage, the three flags (`V` assume-unchanged, `S` skip-worktree, `I`
    /// intent-to-add) and the path. Stat data is left out on purpose: it differs between two checkouts.
    pub fn logical(&self) -> String {
        format!(
            "{:06o} {} {} {}{}{} {}",
            self.mode,
            self.oid,
            self.stage,
            if self.assume_valid { "V" } else { "-" },
            if self.skip_worktree { "S" } else { "-" },
            if self.intent_to_add { "I" } else { "-" },
            self.path
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    Valid,
    /// All zero: written with `index.skipHash`.
    Skipped,
    Wrong,
}

#[derive(Debug, Clone)]
pub struct RawIndex {
    pub version: u32,
    pub entries: Vec<RawEntry>,
    pub extensions: Vec<String>,
    pub checksum: Checksum,
}

impl RawIndex {
    pub fn read(path: &std::path::Path) -> Result<RawIndex, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        RawIndex::parse(&bytes)
    }

    pub fn logical(&self) -> Vec<String> {
        self.entries.iter().map(RawEntry::logical).collect()
    }

    pub fn has_extension(&self, signature: &str) -> bool {
        self.extensions.iter().any(|e| e == signature)
    }

    pub fn parse(bytes: &[u8]) -> Result<RawIndex, String> {
        if bytes.len() < 32 || &bytes[0..4] != b"DIRC" {
            return Err("not an index file".into());
        }
        let be32 = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        let version = be32(4);
        let count = be32(8) as usize;
        let body_end = bytes.len() - 20;
        let stored = &bytes[body_end..];
        let checksum = if stored.iter().all(|b| *b == 0) {
            Checksum::Skipped
        } else if sha1(&bytes[..body_end]) == stored {
            Checksum::Valid
        } else {
            Checksum::Wrong
        };
        let mut at = 12usize;
        let mut previous = String::new();
        let mut entries = Vec::new();
        for _ in 0..count {
            let start = at;
            let mode = be32(at + 24);
            let oid = bytes[at + 40..at + 60].iter().map(|b| format!("{b:02x}")).collect::<String>();
            let flags = u16::from_be_bytes([bytes[at + 60], bytes[at + 61]]);
            at += 62;
            let mut extended = 0u16;
            if version >= 3 && flags & 0x4000 != 0 {
                extended = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
                at += 2;
            }
            let path;
            if version == 4 {
                // Offset-encoded strip count, then the NUL-terminated suffix.
                let mut c = bytes[at];
                at += 1;
                let mut strip = (c & 127) as usize;
                while c & 128 != 0 {
                    strip += 1;
                    c = bytes[at];
                    at += 1;
                    strip = (strip << 7) + (c & 127) as usize;
                }
                let end = at + bytes[at..].iter().position(|b| *b == 0).ok_or("unterminated path")?;
                let suffix = String::from_utf8_lossy(&bytes[at..end]).into_owned();
                at = end + 1;
                let keep = previous.len().saturating_sub(strip);
                path = format!("{}{}", &previous[..keep], suffix);
            } else {
                let end = at + bytes[at..].iter().position(|b| *b == 0).ok_or("unterminated path")?;
                path = String::from_utf8_lossy(&bytes[at..end]).into_owned();
                let length = end - start;
                at = start + (length + 8) / 8 * 8; // padded with 1 to 8 NULs to a multiple of 8
            }
            previous = path.clone();
            entries.push(RawEntry {
                path,
                mode,
                oid,
                stage: ((flags >> 12) & 3) as u8,
                assume_valid: flags & 0x8000 != 0,
                skip_worktree: extended & 0x4000 != 0,
                intent_to_add: extended & 0x2000 != 0,
            });
        }
        let mut extensions = Vec::new();
        while at + 8 <= body_end {
            let signature = String::from_utf8_lossy(&bytes[at..at + 4]).into_owned();
            let size = be32(at + 4) as usize;
            extensions.push(signature);
            at += 8 + size;
        }
        Ok(RawIndex { version, entries, extensions, checksum })
    }
}

/// SHA-1 (the index checksum), so the checksum state can be reported without another dependency.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
