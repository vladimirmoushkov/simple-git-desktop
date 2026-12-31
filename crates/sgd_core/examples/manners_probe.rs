//! Probe, not for joining (Windows): connections that WinHTTP opens ahead, with servers and proxies that deal with them in several
//! manners; and a long row of requests that counts what the process has.
//!
//! `manners_probe <python> <server.py> <certificate> <key> <minutes for each long row>`

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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
        fn WinHttpSetCredentials(
            request: Handle,
            target: u32,
            scheme: u32,
            user: *const u16,
            password: *const u16,
            reserved: *const c_void,
        ) -> i32;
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

    #[repr(C)]
    struct Proxy {
        access: u32,
        name: *const u16,
        bypass: *const u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        faults: u32,
        /// (the largest and the present working set, four of the paged pools, what is committed, the most of it)
        numbers: [usize; 8],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetProcessHandleCount(process: Handle, count: *mut u32) -> i32;
        fn K32GetProcessMemoryInfo(process: Handle, memory: *mut Memory, size: u32) -> i32;
    }

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetTcpTable2(table: *mut u8, size: *mut u32, order: i32) -> u32;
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
        keeps: bool,
        ahead: u32,
        /// The number from the end of the first answer on.
        later: Option<u32>,
        over_tls: bool,
        /// The certificate is allowed only after it was refused.
        afterwards: bool,
        proxy: Option<u16>,
    }

    struct Session {
        way: Way,
        port: u16,
        session: Handle,
        connection: Handle,
        signs_in: bool,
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
                assert!(set(session, 140, &[1]) && set(session, 195, &[1]), "{}", last_error());
                assert!(way.ahead == 0 || set(session, 172, &[way.ahead]), "172: {}", last_error());
                WinHttpSetStatusCallback(session, status, u32::MAX, 0);
                let connection = WinHttpConnect(session, wide("localhost").as_ptr(), port, 0);
                Session { way, port, session, connection, signs_in: false }
            }
        }

        fn ask(&mut self, path: &str) -> Result<u32, Failure> {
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
                // (no redirects; no sign-in of its own before there is one; no keep-alive)
                let off = 2 | if self.signs_in { 0 } else { 4 } | if self.way.keeps { 0 } else { 8 };
                assert!(set(request, 63, &[off]), "{}", last_error());
                assert!(WinHttpSetOption(request, 45, (&raw const context).cast(), size_of::<usize>() as u32) != 0);
                // (as the engine does it: the request has the proxy, the session has none)
                if let Some(port) = self.way.proxy {
                    let name = wide(&format!("http://127.0.0.1:{port}"));
                    let info = Proxy { access: 3, name: name.as_ptr(), bypass: null() };
                    let size = size_of::<Proxy>() as u32;
                    assert!(WinHttpSetOption(request, 38, (&raw const info).cast(), size) != 0, "38: {}", last_error());
                }
                let send = || exchange.wait(WinHttpSendRequest(request, null(), 0, null(), 0, 0, context));
                let sent = || match send() {
                    Err((12175, _)) if self.way.afterwards => {
                        assert!(set(request, 31, &[0x3300]), "31: {}", last_error());
                        send()
                    }
                    sent => sent,
                };
                let (user, password) = (wide("a"), wide("b"));
                if self.signs_in {
                    WinHttpSetCredentials(request, 1, 1, user.as_ptr(), password.as_ptr(), null());
                }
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
                // (the proxy asks for a sign-in: another request with it, as in the engine)
                if matches!(result, Ok(407)) && !self.signs_in {
                    self.signs_in = true;
                    WinHttpCloseHandle(request);
                    return self.ask(path);
                }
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
                if let Some(later) = self.way.later.take() {
                    if !set(self.session, 172, &[later]) {
                        println!("REFUSED|172 to {later} after the first answer|{}", last_error());
                    }
                }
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

    const FETCH: [&str; 4] = ["/401", "/list", "/post", "/objects"];
    /// The second answer takes 1.5 s longer.
    const SLOW: [&str; 4] = ["/401", "/slow", "/post", "/objects"];

    /// One transfer. How long each request took, what failed, and what the server saw.
    fn transfer(name: &str, server: &Server, proxy: Option<&Server>, way: Way, paths: [&str; 4]) {
        server.seen.lock().unwrap().clear();
        if let Some(proxy) = proxy {
            proxy.seen.lock().unwrap().clear();
        }
        let begun = now();
        let mut session = Session::new(way, server.port);
        let mut told = Vec::new();
        for path in paths {
            let start = Instant::now();
            match session.ask(path) {
                Ok(status) => told.push(format!("{status} in {}", start.elapsed().as_millis())),
                Err(failure) => {
                    told.push(format!("{failure:?} in {}", start.elapsed().as_millis()));
                    // (and as the engine could go on: a session with nothing ahead)
                    let start = Instant::now();
                    let port = session.port;
                    drop(session);
                    session = Session::new(Way { ahead: 0, later: None, ..way }, port);
                    let second = session.ask(path).map_err(|failure| failure.code);
                    told.push(format!("({second:?} in a new session, in {})", start.elapsed().as_millis()));
                }
            }
        }
        let closed = (now() - begun) * 1000.0;
        drop(session);
        std::thread::sleep(Duration::from_millis(700));
        let seen = server.told(begun);
        let accepted = seen.iter().filter(|line| line.2 == "accepted").count();
        let last = seen.iter().filter(|line| line.2 == "end").map(|line| line.0).max().unwrap_or(0);
        let ended = seen.iter().filter(|line| line.2 == "end" || line.2 == "closed at once").count();
        println!("MANNER|{name}|{}|{}", way.ahead, told.join("; "));
        println!("    {accepted} accepted, {ended} ended, the last at {last}; the session was closed at {closed:.0}");
        let lines = |seen: &[(i64, u64, String)]| {
            seen.iter().map(|(at, number, what)| format!("{at}:{number}:{what}")).collect::<Vec<_>>().join(", ")
        };
        println!("    SEEN {}", lines(&seen));
        if let Some(proxy) = proxy {
            println!("    PROXY {}", lines(&proxy.told(begun)));
        }
    }

    /// The connections of all programs by their state: 5 is open, 8 half closed, 11 waits after its end; and of this one.
    fn connections() -> String {
        let mut size = 0;
        unsafe { GetTcpTable2(null_mut(), &raw mut size, 0) };
        let mut table = vec![0_u8; size as usize + 65536];
        size = table.len() as u32;
        if unsafe { GetTcpTable2(table.as_mut_ptr(), &raw mut size, 0) } != 0 {
            return "?".into();
        }
        let number = |at: usize| u32::from_ne_bytes(table[at..at + 4].try_into().unwrap());
        let (mut states, mut own) = (BTreeMap::<u32, usize>::new(), 0);
        for row in 0..number(0) as usize {
            // MIB_TCPROW2: state, address, port, address, port, process, offload
            let at = 4 + row * 28;
            *states.entry(number(at)).or_default() += 1;
            own += usize::from(number(at + 20) == std::process::id());
        }
        format!("{states:?}, own {own}")
    }

    fn counts() -> String {
        let (mut handles, mut memory) = (0, Memory { size: size_of::<Memory>() as u32, ..Memory::default() });
        unsafe {
            GetProcessHandleCount(GetCurrentProcess(), &raw mut handles);
            K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut memory, memory.size);
        }
        format!("handles {handles}, committed {} KB, connections {}", memory.numbers[6] / 1024, connections())
    }

    /// Transfers one after the other, or by some threads at once, until the time is over. Each error with its place.
    fn long(name: &str, server: &Server, way: Way, threads: u32, minutes: f64) {
        let (start, transfers, errors) = (Instant::now(), AtomicU64::new(0), AtomicU32::new(0));
        let told = Mutex::new(Instant::now());
        println!("LONG|{name}|begins|{}", counts());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while start.elapsed().as_secs_f64() < minutes * 60.0 {
                        let mut session = Session::new(way, server.port);
                        for path in FETCH {
                            if let Err(failure) = session.ask(path) {
                                let count = errors.fetch_add(1, Ordering::Relaxed);
                                if count < 40 {
                                    let second = Session::new(Way { ahead: 0, ..way }, server.port).ask(path).map_err(|e| e.code);
                                    let at = transfers.load(Ordering::Relaxed);
                                    println!(
                                        "LONG|{name}|ERROR after {at} transfers, {:.0} s, {path}|{failure:?}|new session: {second:?}|{}",
                                        start.elapsed().as_secs_f64(),
                                        counts()
                                    );
                                }
                            }
                        }
                        drop(session);
                        transfers.fetch_add(1, Ordering::Relaxed);
                        // (so that the ports of the ended connections don't run out)
                        std::thread::sleep(Duration::from_millis(60) * threads);
                        let mut told = told.lock().unwrap();
                        if told.elapsed().as_secs() >= 30 {
                            *told = Instant::now();
                            println!("LONG|{name}|{} transfers|{}", transfers.load(Ordering::Relaxed), counts());
                        }
                        server.seen.lock().unwrap().clear();
                    }
                });
            }
        });
        println!(
            "LONG|{name}|ENDS|{} transfers, {} errors|{}",
            transfers.load(Ordering::Relaxed),
            errors.load(Ordering::Relaxed),
            counts()
        );
    }

    /// A row that fails is written down, and the others go on.
    fn row(name: &str, body: impl FnOnce()) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_err() {
            println!("FAILED|{name}");
        }
    }

    pub fn run() {
        let words: Vec<String> = std::env::args().collect();
        let minutes: f64 = words[5].parse().unwrap();
        let plain = Way { keeps: false, ahead: 0, later: None, over_tls: true, afterwards: false, proxy: None };
        println!("== a number that changes after the first answer");
        {
            let server = Server::start(&words, "all", 50, true);
            for (ahead, later) in [(2, None), (3, None), (2, Some(3)), (0, Some(3))] {
                let name = format!("all, then {later:?}");
                row(&name, || transfer(&name, &server, None, Way { ahead, later, ..plain }, FETCH));
            }
        }
        println!("== servers");
        for (over_tls, afterwards) in [(true, false), (true, true), (false, false)] {
            for manner in ["all", "single", "one", "refuse", "spare", "mute"] {
                let server = Server::start(&words, manner, 20, over_tls);
                for keeps in [true, false] {
                    for ahead in if keeps { &[0][..] } else { &[0, 1, 2, 3] } {
                        let kind = if over_tls { "https" } else { "http" };
                        let name = format!(
                            "{kind}{}, {manner}, {}",
                            if afterwards { ", refused first" } else { "" },
                            if keeps { "kept" } else { "each its own" }
                        );
                        let paths = if manner == "spare" { SLOW } else { FETCH };
                        let way = Way { keeps, ahead: *ahead, over_tls, afterwards, ..plain };
                        row(&name, || transfer(&name, &server, None, way, paths));
                        // (what was opened ahead must be gone before the next one)
                        std::thread::sleep(Duration::from_millis(if manner == "mute" { 1500 } else { 300 }));
                    }
                }
            }
        }
        println!("== proxies");
        for over_tls in [true, false] {
            let server = Server::start(&words, "all", 20, over_tls);
            for manner in ["proxy", "proxy-basic"] {
                let proxy = Server::start(&words, manner, 0, false);
                for ahead in [0, 1, 3] {
                    let name = format!("{}, {manner}", if over_tls { "https" } else { "http" });
                    let way = Way { ahead, over_tls, proxy: Some(proxy.port), ..plain };
                    row(&name, || transfer(&name, &server, Some(&proxy), way, FETCH));
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
        println!("== long rows");
        for distance in [0, 5] {
            let server = Server::start(&words, "all", distance, true);
            for (ahead, afterwards, threads) in [
                (1, false, 1),
                (3, false, 1),
                (0, false, 1),
                (1, true, 1),
                (3, true, 1),
                (1, false, 4),
                (3, false, 4),
                (0, false, 4),
            ] {
                let name = format!("{distance} ms, {ahead} ahead, refused first {afterwards}, {threads} threads");
                row(&name, || long(&name, &server, Way { ahead, afterwards, ..plain }, threads, minutes));
            }
        }
    }
}
