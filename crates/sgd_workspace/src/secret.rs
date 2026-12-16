//! A password, passphrase or token on its way from a text field to the network engine.
//!
//! The type has no readable `Debug` output and no `Display`, so a dialog model, a trace line or a `{:?}` in a test
//! cannot print it by accident. It owns its bytes in one buffer with a fixed capacity, that is never reallocated,
//! and overwrites them when it is dropped. Rust cannot reach copies that other code made (the clipboard, the
//! operating system's text services, a `String` a caller built from `expose`), so callers use `expose` only for the
//! call that needs the text.

use std::fmt;

/// The most bytes a secret holds. A longer entry is cut at a character boundary. Fixed, so typing never reallocates.
pub const SECRET_CAPACITY: usize = 1024;

/// Secret text. `Clone` makes a second buffer that is wiped on its own.
pub struct Secret {
    bytes: Vec<u8>,
}

impl Secret {
    pub fn new() -> Secret {
        Secret { bytes: Vec::with_capacity(SECRET_CAPACITY) }
    }

    /// Copies `text` in (cut at `SECRET_CAPACITY` bytes on a character boundary).
    pub fn from_text(text: &str) -> Secret {
        let mut secret = Secret::new();
        secret.replace_range(0..0, text);
        secret
    }

    /// The text, for the one call that needs it.
    pub fn expose(&self) -> &str {
        // Only `replace_range` writes, and only whole characters at character boundaries.
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Replaces `range` (byte offsets on character boundaries) with `text`, in place: nothing is reallocated, and the
    /// bytes that fall out of use are overwritten. Text that does not fit is cut at a character boundary. Returns
    /// how many bytes of `text` went in.
    pub fn replace_range(&mut self, range: std::ops::Range<usize>, text: &str) -> usize {
        let text = self.fitting(range.clone(), text);
        let old_len = self.bytes.len();
        let (start, end) = (range.start.min(old_len), range.end.min(old_len));
        let new_len = old_len - (end - start) + text.len();
        if text.len() > end - start {
            self.bytes.resize(new_len, 0);
        }
        self.bytes.copy_within(end..old_len, start + text.len());
        self.bytes[start..start + text.len()].copy_from_slice(text.as_bytes());
        if new_len < old_len {
            wipe(&mut self.bytes[new_len..old_len]);
            self.bytes.truncate(new_len);
        }
        text.len()
    }

    /// The longest start of `text` that fits when it replaces `range`.
    fn fitting<'a>(&self, range: std::ops::Range<usize>, text: &'a str) -> &'a str {
        let removed = range.end.min(self.bytes.len()) - range.start.min(self.bytes.len());
        let room = SECRET_CAPACITY.saturating_sub(self.bytes.len() - removed);
        if text.len() <= room {
            return text;
        }
        let mut end = room;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }

    /// Overwrites and empties it.
    pub fn clear(&mut self) {
        wipe(&mut self.bytes);
        self.bytes.clear();
    }
}

impl Default for Secret {
    fn default() -> Self {
        Secret::new()
    }
}

impl Clone for Secret {
    fn clone(&self) -> Self {
        Secret::from_text(self.expose())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.clear();
        // The unused capacity may hold bytes of an earlier, longer text: they were wiped when it shrank.
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Overwrites `bytes` with zeros in a way the optimizer keeps.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Overwrites a `String` the caller built from a secret, then drops it.
pub fn wipe_string(text: String) {
    let mut bytes = text.into_bytes();
    wipe(&mut bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_does_not_print_the_text() {
        let secret = Secret::from_text("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        assert!(!format!("{:?}", Some(&secret)).contains("hunter"));
    }

    #[test]
    fn editing_in_place_never_reallocates() {
        let mut secret = Secret::from_text("abcdef");
        let pointer = secret.bytes.as_ptr();
        secret.replace_range(2..4, "XYZ");
        assert_eq!(secret.expose(), "abXYZef");
        secret.replace_range(0..7, "q");
        assert_eq!(secret.expose(), "q");
        assert_eq!(secret.bytes.as_ptr(), pointer);
        assert_eq!(secret.bytes.capacity(), SECRET_CAPACITY);
    }

    #[test]
    fn bytes_that_fall_out_of_use_are_overwritten() {
        let mut secret = Secret::from_text("abcdef");
        secret.replace_range(1..6, "");
        assert_eq!(secret.expose(), "a");
        // SAFETY: the buffer has room for the old text; the bytes after `len` were zeroed.
        let tail = unsafe { std::slice::from_raw_parts(secret.bytes.as_ptr().add(1), 5) };
        assert_eq!(tail, &[0u8; 5]);
    }

    #[test]
    fn long_text_is_cut_on_a_character_boundary() {
        let text = "\u{00e9}".repeat(SECRET_CAPACITY);
        let secret = Secret::from_text(&text);
        assert_eq!(secret.len(), SECRET_CAPACITY);
        let text = "\u{20ac}".repeat(SECRET_CAPACITY);
        let secret = Secret::from_text(&text);
        assert_eq!(secret.len(), 1023);
        assert!(secret.expose().chars().all(|c| c == '\u{20ac}'));
    }

    #[test]
    fn clear_empties_it() {
        let mut secret = Secret::from_text("abc");
        secret.clear();
        assert!(secret.is_empty());
        assert_eq!(secret.expose(), "");
    }
}
