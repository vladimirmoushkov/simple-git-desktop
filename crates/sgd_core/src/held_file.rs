//! Windows: another program (a virus scanner, an editor, a backup) can hold a file so that nobody else can open it, mostly for some
//! milliseconds after it was written. What is read of the Git folder waits for that, as the writes do: references, `HEAD`, the
//! configuration and the index. One that stays held is the system's error after a second. Elsewhere these are plain reads.

use std::io::Result;
use std::path::Path;

/// `std::fs::read`.
pub(crate) fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    patiently(|| std::fs::read(path.as_ref()))
}

/// `std::fs::read_to_string`.
pub(crate) fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    patiently(|| std::fs::read_to_string(path.as_ref()))
}

/// `File::open`.
pub(crate) fn open(path: impl AsRef<Path>) -> Result<std::fs::File> {
    patiently(|| std::fs::File::open(path.as_ref()))
}

/// `read`, again after a growing pause while another program holds the file (one second in all).
pub(crate) fn patiently<T>(read: impl Fn() -> Result<T>) -> Result<T> {
    for pause in crate::native_patch::BUSY_PAUSES_MS {
        match read() {
            Err(error) if crate::native_patch::held_by_another(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
            other => return other,
        }
    }
    read()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_file_that_is_held_is_asked_for_again_and_any_other_answer_counts_at_once() {
        for (refusals, held, asked, works) in
            [(0, true, 1, true), (2, true, 3, true), (99, true, 6, false), (1, false, 1, false)]
        {
            let count = AtomicUsize::new(0);
            let kind = if held { ErrorKind::ResourceBusy } else { ErrorKind::NotFound };
            let answer = patiently(|| match count.fetch_add(1, Ordering::Relaxed) {
                at if at < refusals => Err(kind.into()),
                at => Ok(at),
            });
            assert_eq!((count.into_inner(), answer.is_ok()), (asked, works), "{refusals} {kind:?}");
            assert_eq!(answer.err().map(|error| error.kind()), (!works).then_some(kind));
        }
    }

    /// The readers of these files: a plain read there fails for a file that is held for a moment.
    #[test]
    fn references_head_configuration_and_index_are_read_patiently() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let readers = "cache_tree.rs index.rs layout.rs network_current.rs network_packed.rs object_id.rs ref_store.rs \
                       ref_store/files.rs ref_store/listing.rs ref_store/packed_order.rs ref_store/refs.rs ref_store/replaced.rs \
                       ref_store/stash_log.rs stash.rs submodule_details.rs";
        for file in readers.split_whitespace() {
            let text = std::fs::read_to_string(source.join(file)).unwrap().replace("\r\n", "\n");
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (number, line) in code.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
                let plain = ["fs::read(", "fs::read_to_string(", "File::open("].iter().any(|read| line.contains(read));
                assert!(!plain, "{file}, line {}: {line}", number + 1);
            }
        }
    }
}
