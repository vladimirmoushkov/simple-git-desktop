//! Which of its few modes Git records for a file. A file is executable when its owner may execute it; all other permissions
//! are left out. The cases, held against Git, are in `tests/native_sheet_modes.rs`.

use crate::native_write::index_txn::Settings;

const KIND: u32 = 0o170000;
const REGULAR: u32 = 0o100000;
const LINK: u32 = 0o120000;
const PLAIN: u32 = REGULAR | 0o644;
const EXECUTABLE: u32 = REGULAR | 0o755;

/// The mode that `mode` stands for, from a tree (old ones hold modes like 100664) or from the disk.
pub(crate) fn recorded(mode: u32) -> u32 {
    match mode & KIND {
        REGULAR if mode & 0o100 != 0 => EXECUTABLE,
        REGULAR => PLAIN,
        // a folder, a link and a submodule have no permissions
        kind => kind,
    }
}

/// The mode for the index entry of a file that is `on_disk`, where the entry before it had `before`. A repository can say
/// that its disk keeps no executable bit or no links; what the disk says about that is then no change, and the entry before
/// decides.
pub(crate) fn staged(settings: Settings, before: Option<u32>, on_disk: u32) -> u32 {
    let seen = recorded(on_disk);
    if seen & KIND != REGULAR {
        return seen;
    }
    match before.map(recorded) {
        // (a link is written as a file with its target there)
        Some(LINK) if !settings.symlinks => LINK,
        Some(kept @ (PLAIN | EXECUTABLE)) if !settings.filemode => kept,
        _ if !settings.filemode => PLAIN,
        _ => seen,
    }
}
