//! The channel of [`super`] on Windows: a named pipe with a name nobody can guess. Only this user may open it, nobody from
//! another computer, and it isn't opened at all when the name is taken. What goes through it is what goes through the
//! socket elsewhere, after its length (a pipe has no "that was all" while the answer is still to come).

use super::{Asked, MOST_ASKED, serve, words};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const START_OF_NAME: &str = r"\\.\pipe\sgd-ask-";
const LONGEST_WAIT: Duration = Duration::from_secs(5);

pub(super) fn random(bytes: &mut [u8]) -> Option<()> {
    // SAFETY: writes `bytes.len()` bytes into `bytes`.
    let failed =
        unsafe { BCryptGenRandom(null_mut(), bytes.as_mut_ptr(), bytes.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    (failed == 0).then_some(())
}

/// Memory that Windows gave us and wants back through `LocalFree`.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: it came from a function that says so, and is freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// "This user alone may do anything with it", as a security descriptor.
fn this_user_alone() -> Option<Local> {
    // SAFETY: each call gets room of the size it is told; the token is closed; what is allocated is in a `Local`.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut user = [0_u64; 32]; // (a TOKEN_USER and the longest SID, 68 bytes)
        let mut length = 0;
        let size = size_of_val(&user) as u32;
        let known = GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size, &mut length) != 0;
        CloseHandle(token);
        let mut name = null_mut();
        if !known || ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut name) == 0 {
            return None;
        }
        let name = Local(name.cast());
        let start = name.0.cast::<u16>();
        let length = (0..).take_while(|at| *start.add(*at) != 0).count();
        let user = String::from_utf16(std::slice::from_raw_parts(start, length)).ok()?;
        let text = wide(OsStr::new(&format!("D:P(A;;GA;;;{user})")));
        let mut descriptor = null_mut();
        let made = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        );
        (made != 0).then_some(Local(descriptor))
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.encode_wide().chain([0]).collect()
}

/// One end that waits for a helper. `is_first`: None when a pipe of this name exists already.
fn instance(name: &Path, is_first: bool) -> Option<File> {
    let descriptor = this_user_alone()?;
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let first = if is_first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: the name ends with a zero, `security` and its descriptor live until after the call, and the handle is owned
    // by the `File` alone.
    unsafe {
        let handle = CreateNamedPipeW(
            wide(name.as_os_str()).as_ptr(),
            PIPE_ACCESS_DUPLEX | first,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            4096,
            4096,
            0,
            &security,
        );
        (handle != INVALID_HANDLE_VALUE).then(|| File::from_raw_handle(handle))
    }
}

pub(super) fn listen(asked: Arc<Asked>) -> Option<PathBuf> {
    let mut bytes = [0; 16];
    random(&mut bytes)?;
    let name = PathBuf::from(format!("{START_OF_NAME}{}", words(&bytes)));
    let mut waiting = instance(&name, true)?;
    let channel = name.clone();
    std::thread::spawn(move || {
        // (asked again after each new instance: `close` says that it is over first and knocks then)
        while !asked.is_over.load(Ordering::SeqCst) {
            // SAFETY: the handle is open; without an OVERLAPPED the call waits for a helper.
            let is_there = unsafe {
                ConnectNamedPipe(waiting.as_raw_handle(), null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED
            };
            if asked.is_over.load(Ordering::SeqCst) {
                return;
            }
            let next = loop {
                match instance(&name, false) {
                    Some(next) => break next,
                    None if asked.is_over.load(Ordering::SeqCst) => return,
                    None => std::thread::sleep(Duration::from_millis(10)),
                }
            };
            let one = std::mem::replace(&mut waiting, next);
            if is_there {
                let asked = asked.clone();
                std::thread::spawn(move || hear(&asked, one));
            }
        }
    });
    Some(channel)
}

/// Ends the wait for a helper, after `is_over` was set.
pub(super) fn close(channel: &Path) {
    let _ = open(channel);
}

fn open(channel: &Path) -> std::io::Result<File> {
    // (whoever listens there may ask who we are, and not act in our name)
    File::options().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(channel)
}

fn hear(asked: &Asked, mut pipe: File) {
    let mut length = [0; 4];
    if pipe.read_exact(&mut length).is_err() {
        return;
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > MOST_ASKED {
        return;
    }
    let mut message = vec![0; length];
    if pipe.read_exact(&mut message).is_err() {
        return;
    }
    let mut helper = 0;
    // SAFETY: the handle is open and `helper` can be written.
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut helper) } == 0 {
        return;
    }
    // What asks is told apart by the process above the one that started the helper. (Git for Windows' ssh starts it through a
    // copy of itself, new for each question; the one above that is the same for all questions of one ssh.)
    let asks = crate::process_tree::parent(helper).and_then(crate::process_tree::parent).unwrap_or(0);
    serve(asked, Some(asks), &message, &mut pipe);
    // (what was not read yet is lost when this end closes)
    let _ = pipe.sync_all();
}

pub(super) fn ask(channel: &OsStr, message: &[u8]) -> Option<Vec<u8>> {
    if !channel.to_str()?.starts_with(START_OF_NAME) {
        return None;
    }
    let since = Instant::now();
    let mut pipe = loop {
        match open(Path::new(channel)) {
            Ok(pipe) => break pipe,
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && since.elapsed() < LONGEST_WAIT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    };
    let message = &message[..message.len().min(MOST_ASKED)];
    pipe.write_all(&[&(message.len() as u32).to_le_bytes(), message].concat()).ok()?;
    let mut first = [0];
    match (pipe.read(&mut first).ok()? == 1).then_some(first[0]) {
        Some(b'+') => {
            let mut answer = Vec::new();
            pipe.read_to_end(&mut answer).ok()?;
            Some(answer)
        }
        // until ssh ends it (the key was touched) or the app says that it is over
        Some(b'~') => {
            while pipe.read(&mut first).is_ok_and(|count| count > 0) {}
            None
        }
        _ => None,
    }
}

/// (Not asked here: `hear` finds it out itself.)
pub(super) fn who_asks() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh_askpass::Questions;
    use crate::{Cancel, Git, SshPurpose};

    #[test]
    fn the_pipe_answers_only_who_has_the_token_and_ends_with_the_program() {
        const KEY: &str = "Enter passphrase for key '/k': ";
        let git = Git::native(Vec::<(String, String)>::new());
        git.set_ssh_passphrase(Path::new("/k"), Some("to connect"));
        let questions =
            Questions::listen_for("helper.exe".into(), &git, SshPurpose::Connect, "h", 22, &Cancel::new()).unwrap();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = killed.clone();
        questions.end_with(move || seen.store(true, Ordering::Relaxed));
        let name = questions.channel.clone();
        let say = |token: &str, text: &str| ask(name.as_os_str(), format!("{token}\n0\n\n{text}").as_bytes());
        let token = questions.asked.token.clone();
        assert_eq!(say(&token[1..], KEY), None);
        assert_eq!(say("", KEY), None);
        assert!(questions.unanswered().is_none() && !killed.load(Ordering::Relaxed));
        assert_eq!(say(&token, KEY).as_deref(), Some(&b"to connect"[..]));
        // the same process again: the answer was wrong
        assert_eq!(say(&token, KEY), None);
        assert!(killed.load(Ordering::Relaxed));
        assert!(crate::needs_passphrase(&questions.unanswered().unwrap()).unwrap().rejected);
        assert_eq!(ask(OsStr::new("C:\\no\\pipe"), b"x"), None);
        drop(questions);
        let until = Instant::now() + LONGEST_WAIT;
        while open(&name).is_ok() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(open(&name).is_err(), "the pipe is still there");
    }

    #[test]
    fn a_name_that_is_taken_is_not_listened_at() {
        let name = PathBuf::from(format!("{START_OF_NAME}test-{}", std::process::id()));
        let first = instance(&name, true).unwrap();
        assert!(instance(&name, true).is_none());
        drop(first);
        assert!(instance(&name, true).is_some());
    }

    #[test]
    fn this_user_alone_may_open_it() {
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
        let name = PathBuf::from(format!("{START_OF_NAME}who-{}", std::process::id()));
        let pipe = instance(&name, true).unwrap();
        // SAFETY: as in `this_user_alone`.
        let text = unsafe {
            let mut descriptor = null_mut();
            let failed = GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            );
            assert_eq!(failed, 0);
            let descriptor = Local(descriptor);
            let (mut text, mut length) = (null_mut(), 0);
            let made = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            );
            assert_ne!(made, 0);
            let text = Local(text.cast());
            String::from_utf16_lossy(std::slice::from_raw_parts(text.0.cast::<u16>(), length as usize))
        };
        let text = text.trim_end_matches('\0');
        // (LA: the administrator that every Windows has, when it is this user)
        assert!(text.starts_with("D:P(A;;") && (text.contains(";;;S-1-") || text.ends_with(";;;LA)")), "{text}");
        assert_eq!(text.matches('(').count(), 1, "{text}");
    }
}
