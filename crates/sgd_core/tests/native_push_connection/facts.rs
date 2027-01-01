//! Probe, not for joining. Git and the server that asks before it reads; and whether WinHTTP signs a second request, in the same
//! session and on the same handle.

#[cfg(windows)]
use super::one_connection::{BY_OPERATION, in_order};
use super::sign_in::{ASKS, Size};
use super::*;

/// Git pushes to the server of `a_push_arrives_when_the_server_asks_before_it_reads`.
#[test]
fn git_and_the_server_that_asks_before_it_reads() {
    gated!();
    let mut options = ASKS.to_vec();
    options.extend(["--refuse-unread", "401"]);
    let mut rows = Vec::new();
    for secure in [false, true] {
        rows.extend([Size::Small, Size::Middle, Size::Large].map(|size| (secure, size)));
    }
    side_by_side(&rows, |&(secure, size)| {
        let place = Place::with_size("git-unread", secure, &options, size);
        let address = run_git(&place.work, &["remote", "get-url", "origin"]);
        let address = address.replace("://", &format!("://{USER}:{PASSWORD}@"));
        let args = ["-c", "http.sslVerify=false", "-c", "credential.helper=", "push", &address, "main"];
        let (went, said) = harness::try_git(&place.work, &args);
        let said = said.replace(PASSWORD, "…").replace('\n', " / ");
        println!("EVIDENCE|Git, unread|{size:?}, https {secure}|{went}|{}|{said}", place.story());
    });
}

#[cfg(windows)]
mod handles {
    use super::*;
    use std::ffi::c_void;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access: u32,
            proxy: *const u16,
            bypass: *const u16,
            flags: u32,
        ) -> *mut c_void;
        fn WinHttpConnect(session: *mut c_void, server: *const u16, port: u16, reserved: u32) -> *mut c_void;
        fn WinHttpOpenRequest(
            connection: *mut c_void,
            verb: *const u16,
            object: *const u16,
            version: *const u16,
            referrer: *const u16,
            types: *const *const u16,
            flags: u32,
        ) -> *mut c_void;
        fn WinHttpSetCredentials(
            request: *mut c_void,
            target: u32,
            scheme: u32,
            user: *const u16,
            password: *const u16,
            none: *mut c_void,
        ) -> i32;
        fn WinHttpAddRequestHeaders(request: *mut c_void, headers: *const u16, size: u32, how: u32) -> i32;
        fn WinHttpSendRequest(
            request: *mut c_void,
            headers: *const u16,
            headers_size: u32,
            body: *const c_void,
            body_size: u32,
            total: u32,
            context: usize,
        ) -> i32;
        fn WinHttpWriteData(request: *mut c_void, data: *const c_void, size: u32, written: *mut u32) -> i32;
        fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            request: *mut c_void,
            what: u32,
            name: *const u16,
            value: *mut c_void,
            size: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpReadData(request: *mut c_void, data: *mut c_void, size: u32, read: *mut u32) -> i32;
        fn WinHttpCloseHandle(handle: *mut c_void) -> i32;
    }

    const REPLACE_OR_ADD: u32 = 0xA000_0000;
    const RESEND: i32 = 12032;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn worked(what: &str, answer: i32) -> Result<(), String> {
        if answer != 0 { Ok(()) } else { Err(format!("{what}: {:?}", std::io::Error::last_os_error().raw_os_error())) }
    }

    /// Sends the body, as often as WinHTTP wants it, and reads the answer to its end: its status.
    unsafe fn send(request: *mut c_void, body: &[u8], chunked: bool) -> Result<u32, String> {
        for _ in 0..5 {
            let total = if chunked { 0 } else { body.len() as u32 };
            unsafe {
                worked("send", WinHttpSendRequest(request, std::ptr::null(), 0, std::ptr::null(), 0, total, 0))?;
                let mut written = 0;
                worked("write", WinHttpWriteData(request, body.as_ptr().cast(), body.len() as u32, &mut written))?;
                if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
                    let why = std::io::Error::last_os_error().raw_os_error();
                    if why == Some(RESEND) {
                        continue;
                    }
                    return Err(format!("receive: {why:?}"));
                }
                let (mut status, mut size) = (0u32, 4u32);
                worked(
                    "status",
                    WinHttpQueryHeaders(
                        request,
                        19 | 0x2000_0000,
                        std::ptr::null(),
                        (&raw mut status).cast(),
                        &mut size,
                        std::ptr::null_mut(),
                    ),
                )?;
                let mut data = [0u8; 4096];
                let mut read = 1;
                while read > 0 {
                    worked("read", WinHttpReadData(request, data.as_mut_ptr().cast(), 4096, &mut read))?;
                }
                return Ok(status);
            }
        }
        Err("wanted again and again".into())
    }

    /// The small request, and after it a request in chunks: on a new handle of the session, or on the same one.
    #[test]
    fn a_second_request_with_digest_and_ntlm() {
        gated!();
        let mut rows = Vec::new();
        for kind in ["digest-all-kept", "digest-all", "digest-kept", "digest", "ntlm", "ntlm-each"] {
            rows.extend([(kind, false), (kind, true)]);
        }
        side_by_side(&rows, |&(kind, same)| {
            let place = Place::with_size("handles", false, &BY_OPERATION, Size::Small);
            let scheme = if kind.starts_with("ntlm") { 2 } else { 8 };
            // SAFETY: every text ends with a 0 and lives until the call has returned; the handles are closed once, at the end.
            let done = unsafe {
                let session = WinHttpOpen(std::ptr::null(), 1, std::ptr::null(), std::ptr::null(), 0);
                let connection = WinHttpConnect(session, wide("127.0.0.1").as_ptr(), place.server.port, 0);
                let (user, password) = (wide(USER), wide(PASSWORD));
                let open = || {
                    let (verb, path) = (wide("POST"), wide("/a.git/git-receive-pack"));
                    let none = std::ptr::null();
                    let request =
                        WinHttpOpenRequest(connection, verb.as_ptr(), path.as_ptr(), none, none, std::ptr::null(), 0);
                    assert!(!request.is_null(), "{}", std::io::Error::last_os_error());
                    let head = wide(&format!(
                        "Content-Type: application/x-git-receive-pack-request\r\nX-Operation: {kind}-{}",
                        if same { "same" } else { "new" }
                    ));
                    assert_ne!(WinHttpAddRequestHeaders(request, head.as_ptr(), u32::MAX, REPLACE_OR_ADD), 0);
                    assert_ne!(
                        WinHttpSetCredentials(
                            request,
                            0,
                            scheme,
                            user.as_ptr(),
                            password.as_ptr(),
                            std::ptr::null_mut()
                        ),
                        0
                    );
                    request
                };
                let first = open();
                let small = send(first, b"0000", false);
                let second = if same { first } else { open() };
                let chunked = wide("Transfer-Encoding: chunked");
                let added = WinHttpAddRequestHeaders(second, chunked.as_ptr(), u32::MAX, REPLACE_OR_ADD);
                let before = in_order(&place, "story").len();
                let large = send(second, b"4\r\n0000\r\n0\r\n\r\n", true);
                if !same {
                    WinHttpCloseHandle(second);
                }
                for handle in [first, connection, session] {
                    WinHttpCloseHandle(handle);
                }
                (small, added, before, large)
            };
            let story: Vec<String> = in_order(&place, "story")
                .iter()
                .map(|line| line.split(' ').skip(2).collect::<Vec<_>>().join(" "))
                .collect();
            println!(
                "EVIDENCE|handles|{kind}, {}|{done:?}|{}",
                if same { "the same" } else { "a new one" },
                story.join(", ")
            );
        });
    }
}
