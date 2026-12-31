//! Probe, not for joining (Windows): WinHTTP as the engine uses it (asynchronous, one session for each transfer).
#![allow(dead_code)]
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub type Handle = *mut c_void;
type Callback = unsafe extern "system" fn(Handle, usize, u32, *mut c_void, u32);

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> Handle;
    fn WinHttpConnect(session: Handle, name: *const u16, port: u16, reserved: u32) -> Handle;
    fn WinHttpOpenRequest(
        connection: Handle,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        types: *const *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpSetOption(handle: Handle, option: u32, buffer: *const c_void, length: u32) -> i32;
    fn WinHttpQueryOption(handle: Handle, option: u32, buffer: *mut c_void, length: *mut u32) -> i32;
    fn WinHttpSendRequest(
        request: Handle,
        headers: *const u16,
        headers_length: u32,
        body: *const c_void,
        body_length: u32,
        total: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: Handle, reserved: *const c_void) -> i32;
    fn WinHttpReadData(request: Handle, buffer: *mut c_void, length: u32, read: *mut u32) -> i32;
    fn WinHttpSetStatusCallback(handle: Handle, callback: Callback, flags: u32, reserved: usize) -> *const c_void;
    fn WinHttpCloseHandle(handle: Handle) -> i32;
}

/// What a request shares with WinHTTP's threads: how the call that was begun has ended, an error or a number of bytes, and
/// what WinHTTP reported. (Never freed: WinHTTP can use it until the handle is gone.)
struct Exchange {
    ended: Mutex<Option<Result<u32, u32>>>,
    told: Condvar,
    buffer: Mutex<Box<[u8; 4096]>>,
    begun: Instant,
    reports: Mutex<Vec<(u32, u128)>>,
}

unsafe extern "system" fn status(_: Handle, context: usize, code: u32, info: *mut c_void, length: u32) {
    if context == 0 {
        return;
    }
    let exchange = unsafe { &*(context as *const Exchange) };
    exchange.reports.lock().unwrap().push((code, exchange.begun.elapsed().as_micros()));
    let end = match code {
        0x0040_0000 | 0x0002_0000 => Ok(0),
        0x0008_0000 => Ok(length),
        // WINHTTP_ASYNC_RESULT: a number the size of a pointer, and the error
        0x0020_0000 => Err(unsafe { *info.cast::<u8>().add(size_of::<usize>()).cast::<u32>() }),
        _ => return,
    };
    *exchange.ended.lock().unwrap() = Some(end);
    exchange.told.notify_all();
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn last_error() -> u32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
}

impl Exchange {
    fn wait(&self, begun: i32) -> Result<u32, u32> {
        if begun == 0 {
            return Err(last_error());
        }
        let ended = self.ended.lock().unwrap();
        let (mut ended, _) =
            self.told.wait_timeout_while(ended, Duration::from_secs(20), |ended| ended.is_none()).unwrap();
        ended.take().unwrap_or(Err(1))
    }
}

/// The server's certificate: Windows trusts it, or its faults are allowed before a request is sent, or after it was refused
/// (as the engine does when a person trusts it).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Trust {
    Yes,
    Beforehand,
    Afterwards,
}

/// The ways to give each request its own answer.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Way {
    pub name: &'static str,
    /// The session has connections of its own (option 195).
    pub own: bool,
    /// Each request has a session of its own.
    pub new: bool,
    /// The connection is given up when the answer is there (option 143).
    pub up: bool,
    /// Keep-alive is off.
    pub off: bool,
    /// So many connections are opened at once (option 172).
    pub ahead: u32,
    /// A request goes on the first connection that is ready (option 173).
    pub any: bool,
    /// Over https.
    pub trust: Option<Trust>,
}

unsafe fn set(handle: Handle, option: u32, value: &[u32]) -> bool {
    unsafe { WinHttpSetOption(handle, option, value.as_ptr().cast(), size_of_val(value) as u32) != 0 }
}

/// A transfer: a session and its connection handle.
pub struct Session {
    way: Way,
    port: u16,
    session: Handle,
    connection: Handle,
    asked: bool,
}

/// What a request asks for, and how.
#[derive(Clone, Copy, Default)]
pub struct Question<'a> {
    pub path: &'a str,
    /// The bytes that the answer has; more are not read.
    pub length: usize,
}

#[derive(Debug)]
pub struct Answer {
    pub first: u8,
    /// What WinHTTP reported, with microseconds, up to the time given to `ask`.
    pub reports: Vec<(u32, u128)>,
    /// The bytes that the connection has brought, or the error (option 150).
    pub brought: Result<u64, u32>,
}

impl Session {
    pub fn new(way: Way, port: u16) -> Session {
        let mut session = Session { way, port, session: null_mut(), connection: null_mut(), asked: false };
        session.open();
        session
    }

    fn open(&mut self) {
        unsafe {
            self.session = WinHttpOpen(wide("probe").as_ptr(), 1, null(), null(), 0x1000_0000);
            assert!(set(self.session, 140, &[1]), "140: {}", last_error());
            assert!(set(self.session, 152, &[1, 60000, 3000]), "152: {}", last_error());
            if self.way.own {
                assert!(set(self.session, 195, &[1]), "195: {}", last_error());
            }
            if self.way.ahead > 0 {
                assert!(set(self.session, 172, &[self.way.ahead]), "172: {}", last_error());
            }
            // (which handle takes it, the documentation doesn't say)
            if self.way.any && !set(self.session, 173, &[1]) {
                println!("173 on the session: {}", last_error());
            }
            WinHttpSetStatusCallback(self.session, status, u32::MAX, 0);
            self.connection = WinHttpConnect(self.session, wide("localhost").as_ptr(), self.port, 0);
        }
    }

    fn close(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.connection);
            WinHttpCloseHandle(self.session);
        }
    }

    /// One request. `watch`: how long WinHTTP's reports are listened to when the request is closed.
    pub fn ask(&mut self, question: Question, watch: Duration) -> Result<Answer, u32> {
        if self.asked && self.way.new {
            self.close();
            self.open();
        }
        self.asked = true;
        let exchange: &'static Exchange = Box::leak(Box::new(Exchange {
            ended: Mutex::new(None),
            told: Condvar::new(),
            buffer: Mutex::new(Box::new([0; 4096])),
            begun: Instant::now(),
            reports: Mutex::default(),
        }));
        let context = std::ptr::from_ref(exchange) as usize;
        unsafe {
            let request = WinHttpOpenRequest(
                self.connection,
                wide("GET").as_ptr(),
                wide(question.path).as_ptr(),
                null(),
                null(),
                null(),
                if self.way.trust.is_some() { 0x0080_0000 } else { 0 },
            );
            assert!(!request.is_null(), "{}", last_error());
            // (a name that is not the server's, an authority that is not known)
            let allow = || assert!(set(request, 31, &[0x3300]), "31: {}", last_error());
            if self.way.trust == Some(Trust::Beforehand) {
                allow();
            }
            // (no redirects, no sign-in of its own; keep-alive)
            let off = 2 | 4 | if self.way.off { 8 } else { 0 };
            assert!(set(request, 63, &[off]), "{}", last_error());
            assert!(WinHttpSetOption(request, 45, (&raw const context).cast(), size_of::<usize>() as u32) != 0);
            let result = (|| {
                let send = || exchange.wait(WinHttpSendRequest(request, null(), 0, null(), 0, 0, context));
                match send() {
                    // (the certificate was refused)
                    Err(12175) if self.way.trust == Some(Trust::Afterwards) => {
                        allow();
                        send()?;
                    }
                    sent => _ = sent?,
                }
                exchange.wait(WinHttpReceiveResponse(request, null()))?;
                if self.way.up {
                    assert!(WinHttpSetOption(request, 143, null(), 0) != 0, "143: {}", last_error());
                }
                let (mut first, mut got) = (0, 0);
                while got < question.length {
                    let to = exchange.buffer.lock().unwrap().as_mut_ptr();
                    let count = exchange.wait(WinHttpReadData(request, to.cast(), 4096, null_mut()))?;
                    if count == 0 {
                        return Err(2);
                    }
                    if got == 0 {
                        first = exchange.buffer.lock().unwrap()[0];
                    }
                    got += count as usize;
                }
                let (mut info, mut size) = ([0_u64; 32], 256_u32);
                let brought = match WinHttpQueryOption(request, 150, info.as_mut_ptr().cast(), &raw mut size) {
                    0 => Err(last_error()),
                    _ => Ok(info[7]),
                };
                Ok(Answer { first, reports: Vec::new(), brought })
            })();
            let end = exchange.begun.elapsed().as_micros();
            WinHttpCloseHandle(request);
            std::thread::sleep(watch);
            result.map(|mut answer| {
                answer.reports.clone_from(&exchange.reports.lock().unwrap());
                answer.reports.push((0, end));
                answer.reports.sort_by_key(|&(_, at)| at);
                answer
            })
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}
