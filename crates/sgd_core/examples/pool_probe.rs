//! Probe, not for joining (Windows): does a session of WinHTTP go on with a connection of an earlier one, with and without option 195?
//!
//! `pool_probe <python> <server.py> <certificate> <key>`

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use std::ffi::c_void;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    type Handle = *mut c_void;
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
        fn WinHttpQueryHeaders(
            request: Handle,
            level: u32,
            name: *const u16,
            buffer: *mut c_void,
            length: *mut u32,
            index: *mut u32,
        ) -> i32;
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

    #[link(name = "ntdll")]
    unsafe extern "system" {
        /// OSVERSIONINFOW: its size, the two numbers of the version, the build, the platform, and 128 characters.
        fn RtlGetVersion(information: *mut [u32; 69]) -> i32;
    }

    /// How the call that was begun has ended: a number of bytes, or the error and the call that had it.
    type End = Result<u32, (u32, usize)>;

    struct Exchange {
        ended: Mutex<Option<End>>,
        told: Condvar,
        buffer: Mutex<Box<[u8; 4096]>>,
        begun: Instant,
        reports: Mutex<Vec<(u32, u32)>>,
    }

    unsafe extern "system" fn status(_: Handle, context: usize, code: u32, info: *mut c_void, length: u32) {
        if context == 0 {
            return;
        }
        let exchange = unsafe { &*(context as *const Exchange) };
        // (the last that is said of a request, whose `ask` has done with it: it closed the handle)
        if code == 0x800 {
            drop(unsafe { Box::from_raw(context as *mut Exchange) });
            return;
        }
        exchange.reports.lock().unwrap().push((code, exchange.begun.elapsed().as_millis() as u32));
        let end = match code {
            0x0040_0000 | 0x0002_0000 => Ok(0),
            0x0008_0000 => Ok(length),
            // WINHTTP_ASYNC_RESULT: which call, a number the size of a pointer, and the error
            0x0020_0000 => unsafe {
                Err((*info.cast::<u8>().add(size_of::<usize>()).cast::<u32>(), *info.cast::<usize>()))
            },
            _ => return,
        };
        *exchange.ended.lock().unwrap() = Some(end);
        exchange.told.notify_all();
    }

    impl Exchange {
        fn wait(&self, begun: i32) -> End {
            if begun == 0 {
                return Err((last_error(), 0));
            }
            let ended = self.ended.lock().unwrap();
            let (mut ended, _) = self.told.wait_timeout_while(ended, PATIENCE, |ended| ended.is_none()).unwrap();
            ended.take().unwrap_or(Err((1, 99)))
        }

        fn reported(&self) -> String {
            let reports = self.reports.lock().unwrap();
            reports.iter().map(|(code, at)| format!("{at}:{code:x}")).collect::<Vec<_>>().join(" ")
        }
    }

    /// So long an end is waited for.
    const PATIENCE: Duration = Duration::from_secs(10);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn last_error() -> u32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
    }

    unsafe fn set(handle: Handle, option: u32, value: &[u32]) -> bool {
        unsafe { WinHttpSetOption(handle, option, value.as_ptr().cast(), size_of_val(value) as u32) != 0 }
    }

    #[derive(Clone, Copy)]
    struct Way {
        /// Option 195.
        own: bool,
        over_tls: bool,
        /// The certificate is allowed only after it was refused.
        afterwards: bool,
    }

    struct Session {
        way: Way,
        session: Handle,
        connection: Handle,
    }

    /// An error with what was tried after it.
    #[derive(Debug)]
    struct Failure {
        code: u32,
        call: usize,
        reports: String,
        again: Option<End>,
    }

    impl Session {
        fn new(way: Way, port: u16) -> Session {
            unsafe {
                let session = WinHttpOpen(wide("probe").as_ptr(), 1, null(), null(), 0x1000_0000);
                assert!(!session.is_null(), "open: {}", last_error());
                if way.own && !set(session, 195, &[1]) {
                    println!("REFUSED|195|{}", last_error());
                }
                WinHttpSetStatusCallback(session, status, u32::MAX, 0);
                let connection = WinHttpConnect(session, wide("localhost").as_ptr(), port, 0);
                Session { way, session, connection }
            }
        }

        fn ask(&self, path: &str) -> Result<u32, Failure> {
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
                    wide(path).as_ptr(),
                    null(),
                    null(),
                    null(),
                    if self.way.over_tls { 0x0080_0000 } else { 0 },
                );
                assert!(!request.is_null(), "{}", last_error());
                // (no redirects, no sign-in of its own)
                assert!(set(request, 63, &[2 | 4]), "{}", last_error());
                assert!(WinHttpSetOption(request, 45, (&raw const context).cast(), size_of::<usize>() as u32) != 0);
                let send = || exchange.wait(WinHttpSendRequest(request, null(), 0, null(), 0, 0, context));
                let sent = || match send() {
                    Err((12175, _)) if self.way.afterwards => {
                        assert!(set(request, 31, &[0x3300]), "31: {}", last_error());
                        send()
                    }
                    sent => sent,
                };
                let answered = || -> End {
                    sent()?;
                    exchange.wait(WinHttpReceiveResponse(request, null()))?;
                    let (mut status, mut size) = (0_u32, 4_u32);
                    WinHttpQueryHeaders(
                        request,
                        0x2000_0013,
                        null(),
                        (&raw mut status).cast(),
                        &raw mut size,
                        null_mut(),
                    );
                    Ok(status)
                };
                let mut result = answered();
                let mut left = if path.ends_with("/401") { 0 } else { 1000 };
                while left > 0 && result.is_ok_and(|status| status == 200) {
                    let to = exchange.buffer.lock().unwrap().as_mut_ptr();
                    match exchange.wait(WinHttpReadData(request, to.cast(), 4096, null_mut())) {
                        Ok(0) => result = Err((2, 98)),
                        Ok(count) => left -= i64::from(count),
                        Err(error) => result = Err(error),
                    }
                }
                let result = result.map_err(|(code, call)| {
                    let reports = exchange.reported();
                    // (does the same request go when it is sent once more?)
                    let again = (code != 1 && !reports.contains(":10 ") && !reports.ends_with(":10")).then(answered);
                    Failure { code, call, reports, again }
                });
                WinHttpCloseHandle(request);
                result
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.connection);
                WinHttpCloseHandle(self.session);
            }
        }
    }

    fn now() -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
    }

    struct Server {
        child: Child,
        port: u16,
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        fn start(words: &[String], manner: &str, distance: u32, over_tls: bool) -> Server {
            let (certificate, key) = if over_tls { (words[3].as_str(), words[4].as_str()) } else { ("-", "-") };
            let mut child = Command::new(&words[1])
                .args([words[2].as_str(), manner, distance.to_string().as_str(), certificate, key])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            let ready = lines.next().unwrap().unwrap();
            let port = ready.strip_prefix("READY ").unwrap().trim().parse().unwrap();
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let writes = seen.clone();
            std::thread::spawn(move || {
                for line in lines.map_while(Result::ok) {
                    writes.lock().unwrap().push(line);
                }
            });
            Server { child, port, seen }
        }

        /// What it saw since `begun`: `<ms>:<connection>:<what>`.
        fn told(&self, begun: f64) -> Vec<(i64, u64, String)> {
            let lines = self.seen.lock().unwrap().clone();
            let mut told: Vec<(i64, u64, String)> = lines
                .iter()
                .filter_map(|line| {
                    let (at, rest) = line.split_once(' ')?;
                    let (number, what) = rest.split_once(' ')?;
                    let at = ((at.parse::<f64>().ok()? - begun) * 1000.0) as i64;
                    Some((at, number.parse().ok()?, what.to_string()))
                })
                .collect();
            told.sort();
            let least = told.iter().map(|line| line.1).min().unwrap_or(1);
            told.iter_mut().for_each(|line| line.1 -= least - 1);
            told
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Three requests: two in one session, the third in another one, which begins before the first is closed, or after. The numbers of
    /// the connections they came on.
    fn sessions(name: &str, server: &Server, way: Way, closed_before: bool) {
        server.seen.lock().unwrap().clear();
        let begun = now();
        let mut first = Some(Session::new(way, server.port));
        let mut told = Vec::new();
        for path in ["/list", "/post"] {
            told.push(first.as_ref().unwrap().ask(path));
        }
        if closed_before {
            first = None;
        }
        let second = Session::new(way, server.port);
        told.push(second.ask("/other"));
        std::thread::sleep(Duration::from_millis(300));
        let ended_while_open = server.told(begun).iter().filter(|line| line.2 == "end").count();
        drop((first, second));
        std::thread::sleep(Duration::from_millis(700));
        let seen = server.told(begun);
        let asked: Vec<(String, u64)> = seen
            .iter()
            .filter_map(|line| Some((line.2.strip_prefix("request ")?.to_string(), line.1)))
            .collect();
        let is_shared = asked.len() == 3 && asked[2].1 == asked[1].1;
        let ended = seen.iter().filter(|line| line.2 == "end").count();
        println!("POOL|{name}|{}|{asked:?}", if is_shared { "SHARED" } else { "each its own" });
        println!("    {told:?}; ended: {ended_while_open} before the sessions were closed, {ended} after");
    }

    /// A row that fails is written down, and the others go on.
    fn row(name: &str, body: impl FnOnce()) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_err() {
            println!("FAILED|{name}");
        }
    }

    pub fn run() {
        let words: Vec<String> = std::env::args().collect();
        let mut version = [0_u32; 69];
        version[0] = size_of_val(&version) as u32;
        let answer = unsafe { RtlGetVersion(&raw mut version) };
        println!("WINDOWS|{}.{}.{}|{answer}", version[1], version[2], version[3]);
        for (over_tls, afterwards) in [(false, false), (true, false), (true, true)] {
            for own in [false, true] {
                for closed_before in [true, false] {
                    // (a server for each row: another port, so nothing of the row before)
                    let server = Server::start(&words, "all", 0, over_tls);
                    let name = format!(
                        "{}{}, {}, the second begins {} the first is closed",
                        if over_tls { "https" } else { "http" },
                        if afterwards { ", refused first" } else { "" },
                        if own { "195" } else { "without 195" },
                        if closed_before { "after" } else { "before" }
                    );
                    row(&name, || sessions(&name, &server, Way { own, over_tls, afterwards }, closed_before));
                }
            }
        }
    }
}
