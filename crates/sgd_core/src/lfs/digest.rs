//! The SHA-256 of large files, for everything that Git LFS names by it. This is the only place that computes one.
//!
//! ring has it already in the app (rustls uses it) and is the faster of the two libraries here on a processor without
//! instructions for SHA-256. From [`BESIDE_FROM`] bytes on a thread of its own does the work, so that whoever reads, receives
//! or writes the content goes on meanwhile; it waits when the thread is [`WAITING`] pieces behind.

use super::pointer;
use ring::digest::{Context, SHA256, digest};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

const BESIDE_FROM: u64 = 4 * 1024 * 1024;
const PIECE: usize = 1024 * 1024;
const WAITING: usize = 4;

/// The digest of `content`, in the 64 digits of a pointer.
pub(crate) fn of(content: &[u8]) -> String {
    pointer::hex(digest(&SHA256, content).as_ref())
}

/// The digest of a content that comes in parts.
pub(crate) struct Hasher {
    size: u64,
    at: Place,
}

enum Place {
    Here(Context),
    Beside(Beside),
}

struct Beside {
    filling: Vec<u8>,
    to: SyncSender<Vec<u8>>,
    /// The pieces that are done with, to be filled again.
    back: Receiver<Vec<u8>>,
    thread: JoinHandle<Context>,
}

impl Hasher {
    pub(crate) fn new() -> Hasher {
        Hasher { size: 0, at: Place::Here(Context::new(&SHA256)) }
    }

    pub(crate) fn update(&mut self, mut bytes: &[u8]) {
        self.size += bytes.len() as u64;
        if let Place::Here(context) = &mut self.at {
            if self.size < BESIDE_FROM {
                return context.update(bytes);
            }
            match Beside::begin(context.clone()) {
                Some(beside) => self.at = Place::Beside(beside),
                None => return context.update(bytes),
            }
        }
        let Place::Beside(beside) = &mut self.at else { return };
        while !bytes.is_empty() {
            let (now, rest) = bytes.split_at(bytes.len().min(PIECE - beside.filling.len()));
            beside.filling.extend_from_slice(now);
            bytes = rest;
            if beside.filling.len() == PIECE {
                let next = beside.back.try_recv().unwrap_or_else(|_| Vec::with_capacity(PIECE));
                // (it hears until the channel closes; `digest` tells when it did not)
                let _ = beside.to.send(std::mem::replace(&mut beside.filling, next));
            }
        }
    }

    /// The digest of all that came so far. (More may come.)
    pub(crate) fn digest(&mut self) -> String {
        if let Place::Beside(_) = self.at {
            let before = std::mem::replace(&mut self.at, Place::Here(Context::new(&SHA256)));
            let Place::Beside(Beside { filling, to, back: _back, thread }) = before else { unreachable!() };
            drop(to);
            // a thread that ended in a panic has no digest: this is no file's
            let Ok(mut context) = thread.join() else { return String::new() };
            context.update(&filling);
            self.at = Place::Here(context);
        }
        match &self.at {
            Place::Here(context) => pointer::hex(context.clone().finish().as_ref()),
            Place::Beside(_) => unreachable!(),
        }
    }
}

impl Beside {
    /// None: the system has no thread for it.
    fn begin(mut context: Context) -> Option<Beside> {
        let (to, pieces) = sync_channel::<Vec<u8>>(WAITING);
        let (done, back) = sync_channel(WAITING + 1);
        let work = move || {
            for mut piece in pieces {
                context.update(&piece);
                piece.clear();
                let _ = done.try_send(piece);
            }
            context
        };
        let thread = std::thread::Builder::new().name("large file digest".to_string()).spawn(work).ok()?;
        Some(Beside { filling: Vec::with_capacity(PIECE), to, back, thread })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In parts of any size, before and after the thread begins, and with a digest asked for on the way.
    #[test]
    fn the_parts_have_the_digest_of_the_whole() {
        use sha2::Digest;
        let content: Vec<u8> = (0..11_000_003u32).map(|at| (at.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let expected = |bytes: &[u8]| pointer::hex(&sha2::Sha256::digest(bytes));
        for part in [777, 65_536, PIECE, PIECE + 1, 5_000_000, content.len()] {
            let mut hasher = Hasher::new();
            let mut came = 0;
            for bytes in content.chunks(part) {
                hasher.update(bytes);
                came += bytes.len();
                if came / 4_500_000 > (came - bytes.len()) / 4_500_000 {
                    assert_eq!(hasher.digest(), expected(&content[..came]), "{part} {came}");
                }
            }
            assert_eq!(hasher.digest(), expected(&content), "{part}");
        }
        assert_eq!(Hasher::new().digest(), expected(b""));
        assert_eq!(of(&content), expected(&content));
    }
}
