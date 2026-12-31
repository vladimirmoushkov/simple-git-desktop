//! Probe, not for joining (Windows): what a request of WinHTTP says of its connection right before it is sent, and what is sent when it is closed
//! there. Also which connection the next request gets.
//!
//! `look_probe <python> <look_server.py> <folder of look_certificates.sh> <other_key_server> <shared | own>`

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
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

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
        fn WinHttpAddRequestHeaders(request: Handle, headers: *const u16, length: u32, how: u32) -> i32;
        fn WinHttpSetCredentials(
            request: Handle,
            target: u32,
            scheme: u32,
            user: *const u16,
            password: *const u16,
            reserved: *mut c_void,
        ) -> i32;
        fn WinHttpSetOption(handle: Handle, option: u32, buffer: *const c_void, length: u32) -> i32;
        fn WinHttpQueryOption(handle: Handle, option: u32, buffer: *mut c_void, length: *mut u32) -> i32;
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

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CertFreeCertificateContext(context: *const Certificate) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        /// OSVERSIONINFOW: its size, the two numbers of the version, the build, the platform, and 128 characters.
        fn RtlGetVersion(information: *mut [u32; 69]) -> i32;
    }

    /// CERT_CONTEXT
    #[repr(C)]
    struct Certificate {
        encoding: u32,
        bytes: *const u8,
        length: u32,
        info: *const c_void,
        store: *const c_void,
    }

    /// WINHTTP_CONNECTION_INFO: two addresses of 128 bytes; of each the family and the port come first.
    #[repr(C, align(8))]
    struct Ends {
        size: u32,
        local: [u8; 128],
        remote: [u8; 128],
    }

    /// How the call that was begun has ended: a number of bytes, or the error and the call that had it.
    type End = Result<u32, (u32, usize)>;

    /// What is decided right before a request is sent.
    #[derive(Clone)]
    enum Look {
        Nothing,
        /// Closed, whatever it is.
        Close,
        /// Closed when the session did not make the connection.
        Mine,
        /// Closed when this is not the certificate, or none can be read.
        Is(Arc<Vec<u8>>),
    }

    /// One report that a request is about to be sent.
    #[derive(Debug, Clone)]
    struct Sending {
        is_new: bool,
        port: Result<u16, u32>,
        certificate: Result<usize, u32>,
        goes: bool,
    }

    struct Exchange {
        session: u64,
        look: Look,
        over_tls: bool,
        ended: Mutex<Option<End>>,
        told: Condvar,
        buffer: Mutex<Box<[u8; 4096]>>,
        reports: Mutex<Vec<u32>>,
        sendings: Mutex<Vec<Sending>>,
        connecting: AtomicBool,
        closed: AtomicBool,
    }

    /// Which session made the newest connection from a local port.
    static MADE: Mutex<BTreeMap<u16, u64>> = Mutex::new(BTreeMap::new());

    fn port_of(request: Handle) -> Result<u16, u32> {
        assert_eq!(size_of::<Ends>(), 264);
        let mut ends = Ends { size: 264, local: [0; 128], remote: [0; 128] };
        let mut size = 264;
        // (the two addresses begin at the eighth byte)
        let to = &raw mut ends;
        if unsafe { WinHttpQueryOption(request, 93, to.cast(), &raw mut size) } == 0 {
            return Err(last_error());
        }
        let bytes = unsafe { std::slice::from_raw_parts(to.cast::<u8>(), 264) };
        Ok(u16::from_be_bytes([bytes[10], bytes[11]]))
    }

    fn certificate_of(request: Handle) -> Result<Vec<u8>, u32> {
        let (mut found, mut size) = (null::<Certificate>(), size_of::<usize>() as u32);
        if unsafe { WinHttpQueryOption(request, 78, (&raw mut found).cast(), &raw mut size) } == 0 {
            return Err(last_error());
        }
        if found.is_null() {
            return Err(0);
        }
        unsafe {
            let bytes = std::slice::from_raw_parts((*found).bytes, (*found).length as usize).to_vec();
            CertFreeCertificateContext(found);
            Ok(bytes)
        }
    }

    /// Whether the request goes out on this connection.
    fn look(exchange: &Exchange, request: Handle) -> bool {
        let is_new = exchange.connecting.swap(false, Ordering::SeqCst);
        let port = port_of(request);
        let certificate = if exchange.over_tls { certificate_of(request) } else { Err(0) };
        let mut made = MADE.lock().unwrap();
        if let (true, Ok(port)) = (is_new, port) {
            made.insert(port, exchange.session);
        }
        let goes = match &exchange.look {
            Look::Nothing => true,
            Look::Close => false,
            Look::Mine => is_new || port.is_ok_and(|port| made.get(&port) == Some(&exchange.session)),
            Look::Is(wanted) => certificate.as_ref().is_ok_and(|bytes| bytes == &**wanted),
        };
        let certificate = certificate.map(|bytes| bytes.len());
        exchange.sendings.lock().unwrap().push(Sending { is_new, port, certificate, goes });
        goes
    }

    unsafe extern "system" fn status(handle: Handle, context: usize, code: u32, info: *mut c_void, length: u32) {
        if context == 0 {
            return;
        }
        // (an exchange is never freed: the probe has few)
        let exchange = unsafe { &*(context as *const Exchange) };
        exchange.reports.lock().unwrap().push(code);
        let end = match code {
            4 => {
                exchange.connecting.store(true, Ordering::SeqCst);
                return;
            }
            0x10 => {
                if !look(exchange, handle) && !exchange.closed.swap(true, Ordering::SeqCst) {
                    unsafe { WinHttpCloseHandle(handle) };
                }
                return;
            }
            0x0040_0000 | 0x0002_0000 => Ok(0),
            0x0008_0000 => Ok(length),
            // WINHTTP_ASYNC_RESULT: which call, a number the size of a pointer, and the error
            0x0020_0000 => unsafe {
                Err((*info.cast::<u8>().add(size_of::<usize>()).cast::<u32>(), *info.cast::<usize>()))
            },
            // the last one that comes
            0x800 => Err((12017, 97)),
            _ => return,
        };
        let mut ended = exchange.ended.lock().unwrap();
        if code != 0x800 || ended.is_none() {
            *ended = Some(end);
        }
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

    #[derive(Clone)]
    struct Ask {
        path: &'static str,
        /// Name, date and authority of a certificate don't count.
        eased: bool,
        look: Look,
        /// The connection is not to be kept.
        alone: bool,
        /// With one it is a POST.
        body: &'static [u8],
    }

    const PLAIN: Ask = Ask { path: "/list", eased: false, look: Look::Nothing, alone: false, body: b"" };
    const EASED: Ask = Ask { eased: true, ..PLAIN };

    struct Answer {
        end: End,
        sendings: Vec<Sending>,
        reports: Vec<u32>,
        port_after: Result<u16, u32>,
    }

    impl Answer {
        fn is_closed(&self) -> bool {
            self.sendings.iter().any(|sending| !sending.goes)
        }

        fn said(&self) -> String {
            match self.end {
                Ok(status) => format!("status {status}"),
                Err((code, _)) if self.is_closed() => format!("closed by the look ({code})"),
                Err((code, call)) => format!("error {code} of call {call}"),
            }
        }
    }

    static SESSIONS: AtomicU64 = AtomicU64::new(1);

    struct Session {
        number: u64,
        over_tls: bool,
        session: Handle,
        connection: Handle,
    }

    // (a session may be used by any thread)
    unsafe impl Send for Session {}
    unsafe impl Sync for Session {}

    impl Session {
        fn new(own: bool, over_tls: bool, port: u16, proxy: Option<u16>) -> Session {
            unsafe {
                let at = proxy.map(|port| wide(&format!("127.0.0.1:{port}")));
                let (access, name) = at.as_ref().map_or((1, null()), |at| (3, at.as_ptr()));
                let session = WinHttpOpen(wide("probe").as_ptr(), access, name, null(), 0x1000_0000);
                assert!(!session.is_null(), "open: {}", last_error());
                assert!(!own || set(session, 195, &[1]), "195: {}", last_error());
                WinHttpSetStatusCallback(session, status, u32::MAX, 0);
                let connection = WinHttpConnect(session, wide("localhost").as_ptr(), port, 0);
                Session { number: SESSIONS.fetch_add(1, Ordering::SeqCst), over_tls, session, connection }
            }
        }

        fn ask(&self, ask: &Ask) -> Answer {
            let exchange: &'static Exchange = Box::leak(Box::new(Exchange {
                session: self.number,
                look: ask.look.clone(),
                over_tls: self.over_tls,
                ended: Mutex::new(None),
                told: Condvar::new(),
                buffer: Mutex::new(Box::new([0; 4096])),
                reports: Mutex::default(),
                sendings: Mutex::default(),
                connecting: AtomicBool::new(false),
                closed: AtomicBool::new(false),
            }));
            let context = std::ptr::from_ref(exchange) as usize;
            unsafe {
                let request = WinHttpOpenRequest(
                    self.connection,
                    wide(if ask.body.is_empty() { "GET" } else { "POST" }).as_ptr(),
                    wide(ask.path).as_ptr(),
                    null(),
                    null(),
                    null(),
                    if self.over_tls { 0x0080_0000 } else { 0 },
                );
                assert!(!request.is_null(), "{}", last_error());
                // (no redirects; cookies and sign-ins as usual)
                assert!(set(request, 63, &[if ask.alone { 2 | 8 } else { 2 }]), "{}", last_error());
                assert!(!ask.eased || set(request, 31, &[0x3100]), "{}", last_error());
                assert!(WinHttpSetOption(request, 45, (&raw const context).cast(), size_of::<usize>() as u32) != 0);
                let mark = wide("X-Mark: one");
                assert!(WinHttpAddRequestHeaders(request, mark.as_ptr(), u32::MAX, 0x2000_0000) != 0);
                let answered = || -> End {
                    let (body, length) = (ask.body.as_ptr().cast(), ask.body.len() as u32);
                    exchange.wait(WinHttpSendRequest(request, null(), 0, body, length, length, context))?;
                    exchange.wait(WinHttpReceiveResponse(request, null()))?;
                    let (mut status, mut size) = (0_u32, 4_u32);
                    let to = (&raw mut status).cast();
                    WinHttpQueryHeaders(request, 0x2000_0013, null(), to, &raw mut size, null_mut());
                    Ok(status)
                };
                let mut end = answered();
                for _ in 0..3 {
                    // (a sign-in in steps: with the name and the password the same request goes again)
                    if !matches!(end, Ok(401) | Err((12032, _))) {
                        break;
                    }
                    let (user, password) = (wide("a"), wide("b"));
                    WinHttpSetCredentials(request, 0, 2, user.as_ptr(), password.as_ptr(), null_mut());
                    end = answered();
                }
                let mut left = 1000;
                while left > 0 && end == Ok(200) {
                    let to = exchange.buffer.lock().unwrap().as_mut_ptr();
                    match exchange.wait(WinHttpReadData(request, to.cast(), 4096, null_mut())) {
                        Ok(0) => end = Err((2, 98)),
                        Ok(count) => left -= i64::from(count),
                        Err(error) => end = Err(error),
                    }
                }
                let is_closed = exchange.closed.swap(true, Ordering::SeqCst);
                let port_after = if is_closed { Err(0) } else { port_of(request) };
                if !is_closed {
                    WinHttpCloseHandle(request);
                }
                let (sendings, reports) =
                    (exchange.sendings.lock().unwrap().clone(), exchange.reports.lock().unwrap().clone());
                Answer { end, sendings, reports, port_after }
            }
        }

        /// As it would be done: closed on a connection of another session and asked again, the last time on one that isn't kept.
        fn ask_mine(&self, path: &'static str) -> (Answer, u32) {
            for tries in 1..=4 {
                let answer = self.ask(&Ask { path, look: Look::Mine, alone: tries == 4, ..PLAIN });
                if !answer.is_closed() || tries == 4 {
                    return (answer, tries);
                }
            }
            unreachable!()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            MADE.lock().unwrap().retain(|_, session| *session != self.number);
            unsafe {
                WinHttpCloseHandle(self.connection);
                WinHttpCloseHandle(self.session);
            }
        }
    }

    struct Server {
        child: Child,
        port: u16,
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        fn start(command: &mut Command) -> Server {
            let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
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

        /// What it saw: `<connection>:<what>`, in the order in which it came.
        fn told(&self) -> Vec<(u64, String)> {
            std::thread::sleep(Duration::from_millis(400));
            let lines = self.seen.lock().unwrap().clone();
            lines
                .iter()
                .filter_map(|line| {
                    let mut parts = line.trim_end().splitn(3, ' ').skip(1);
                    Some((parts.next()?.parse().ok()?, parts.next()?.to_string()))
                })
                .collect()
        }

        fn came(&self) -> usize {
            self.told().iter().filter(|line| line.1.starts_with("accepted")).count()
        }

        /// On which connection each request came.
        fn asked(&self) -> Vec<(u64, String)> {
            self.told().into_iter().filter(|line| line.1.starts_with("request")).collect()
        }

        /// The number that the server gave to the connection from this port.
        fn number_of(&self, port: Result<u16, u32>) -> String {
            match port {
                Err(code) => format!("no answer ({code})"),
                Ok(port) => {
                    let wanted = format!("accepted {port}");
                    let told = self.told();
                    let found = told.iter().rev().find(|line| line.1 == wanted);
                    found.map_or(format!("port {port}, unknown to the server"), |line| format!("connection {}", line.0))
                }
            }
        }

        fn shown(&self, answer: &Answer) -> String {
            let sendings: Vec<String> = answer
                .sendings
                .iter()
                .map(|one| {
                    let certificate =
                        one.certificate.map_or_else(|code| format!("none ({code})"), |size| format!("{size} bytes"));
                    let kind = if one.is_new { "new" } else { "kept" };
                    format!("{kind}, {}, certificate {certificate}", self.number_of(one.port))
                })
                .collect();
            format!("{}; before it was sent: {sendings:?}", answer.said())
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    struct Bench {
        words: Vec<String>,
        /// Option 195.
        own: bool,
    }

    impl Bench {
        fn file(&self, name: &str) -> String {
            format!("{}\\{name}", self.words[3])
        }

        fn bytes(&self, name: &str) -> Arc<Vec<u8>> {
            Arc::new(std::fs::read(self.file(&format!("{name}.der"))).unwrap())
        }

        /// `certificate`: its name, or nothing for http.
        fn server(&self, certificate: Option<&str>, newest: &str) -> Server {
            let pair = certificate.map(|name| [self.file(&format!("{name}.pem")), self.file(&format!("{name}.key"))]);
            let [certificate, key] = pair.unwrap_or(["-".into(), "-".into()]);
            Server::start(Command::new(&self.words[1]).args([&self.words[2], "plain", &certificate, &key, newest]))
        }

        fn session(&self, server: &Server, over_tls: bool) -> Session {
            Session::new(self.own, over_tls, server.port, None)
        }

        /// A row that fails is written down, and the others go on.
        fn row(&self, name: &str, body: impl FnOnce() -> String) {
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
            let kind = if self.own { "own connections" } else { "shared connections" };
            println!("ROW|{kind}|{name}|{}", answer.unwrap_or("FAILED".into()));
        }

        fn http_and_https(&self, name: &str, body: impl Fn(&Server, bool) -> String) {
            for over_tls in [false, true] {
                self.row(&format!("{name}, {}", if over_tls { "https" } else { "http" }), || {
                    let server = self.server(over_tls.then_some("known"), "-");
                    body(&server, over_tls)
                });
            }
        }

        fn rows(&self) {
            self.http_and_https("1 the connection's port", |server, over_tls| {
                let session = self.session(server, over_tls);
                let answers = [session.ask(&PLAIN), session.ask(&PLAIN)];
                let shown = answers.map(|answer| {
                    format!("{}; after the answer: {}", server.shown(&answer), server.number_of(answer.port_after))
                });
                format!("{shown:?}; the server: {:?}", server.asked())
            });

            for kept in [false, true] {
                let what = if kept { "a kept connection" } else { "a new connection" };
                self.http_and_https(&format!("2 and 3 closed right before it is sent, {what}"), |server, over_tls| {
                    let (session, other) = (self.session(server, over_tls), self.session(server, over_tls));
                    if kept {
                        session.ask(&PLAIN);
                    }
                    let closed = session.ask(&Ask { path: "/closed", look: Look::Close, body: b"a body", ..PLAIN });
                    let before = server.told();
                    let next = [session.ask(&PLAIN), other.ask(&PLAIN)].map(|answer| answer.said());
                    format!("{}; the server until then: {before:?}; the next ones: {next:?}, {:?}", closed.said(), {
                        drop((session, other));
                        server.told().split_off(before.len())
                    })
                });
            }

            for count in 1..=3 {
                self.http_and_https(&format!("4 {count} kept ones of other sessions"), |server, over_tls| {
                    let sessions: Vec<Session> = (0..count).map(|_| self.session(server, over_tls)).collect();
                    std::thread::scope(|scope| {
                        for session in &sessions {
                            scope.spawn(|| session.ask(&Ask { path: "/slow", ..PLAIN }));
                        }
                    });
                    drop(sessions);
                    let session = self.session(server, over_tls);
                    let (answer, tries) = session.ask_mine("/mine");
                    let again = session.ask_mine("/mine");
                    format!(
                        "try {tries}: {}; again, try {}: {}; {} connections, {:?}",
                        answer.said(),
                        again.1,
                        again.0.said(),
                        server.came(),
                        server.asked()
                    )
                });
            }

            self.http_and_https("5 two sessions by turns", |server, over_tls| {
                let pair = [self.session(server, over_tls), self.session(server, over_tls)];
                let paths = ["/first", "/second"];
                let mut tries = Vec::new();
                for turn in 0..6 {
                    let (answer, count) = pair[turn % 2].ask_mine(paths[turn % 2]);
                    tries.push((answer.said(), count));
                }
                format!("{tries:?}; {} connections, {:?}", server.came(), server.asked())
            });

            self.http_and_https("5 two sessions at once", |server, over_tls| {
                let pair = [self.session(server, over_tls), self.session(server, over_tls)];
                let paths = ["/first", "/second"];
                let ended: Vec<Vec<String>> = std::thread::scope(|scope| {
                    let threads = [0, 1].map(|nth| {
                        let (session, path) = (&pair[nth], paths[nth]);
                        scope.spawn(move || {
                            (0..10)
                                .map(|_| session.ask_mine(path))
                                .map(|(answer, tries)| format!("{} try {tries}", answer.said()))
                                .collect()
                        })
                    });
                    threads.into_iter().map(|thread| thread.join().unwrap()).collect()
                });
                format!("{ended:?}; {} connections for 20 requests", server.came())
            });

            for (what, watch) in [("others ask as they like", Look::Nothing), ("others ask on their own", Look::Mine)] {
                self.http_and_https(&format!("6 a sign-in in steps, {what}"), |server, over_tls| {
                    let steps = || -> Vec<u64> {
                        server.asked().iter().filter(|line| line.1.contains(" step ")).map(|line| line.0).collect()
                    };
                    let mut said = Vec::new();
                    for _ in 0..5 {
                        let before = steps().len();
                        let (one, other) = (self.session(server, over_tls), self.session(server, over_tls));
                        let is_done = AtomicBool::new(false);
                        let status = std::thread::scope(|scope| {
                            scope.spawn(|| {
                                for _ in 0..40 {
                                    if is_done.load(Ordering::SeqCst) {
                                        break;
                                    }
                                    other.ask(&Ask { look: watch.clone(), ..PLAIN });
                                }
                            });
                            let (answer, tries) = if matches!(watch, Look::Mine) {
                                one.ask_mine("/steps")
                            } else {
                                (one.ask(&Ask { path: "/steps", ..PLAIN }), 1)
                            };
                            is_done.store(true, Ordering::SeqCst);
                            format!("{} try {tries}", answer.said())
                        });
                        // (a try that was closed between the two has one step only)
                        let came = steps().split_off(before);
                        let last = &came[came.len().saturating_sub(2)..];
                        let is_one = last.len() == 2 && last[0] == last[1];
                        said.push(format!("{status}, {} steps, the last two on one connection: {is_one}", came.len()));
                    }
                    format!("{said:?}")
                });
            }

            for (what, shown, known) in [
                ("the certificate that is known", "a", "a"),
                ("another one", "b", "a"),
                ("one that expired", "expired", "expired"),
                ("one for another name", "name", "name"),
                ("one that is made for clients", "clients", "clients"),
                ("one that the computer trusts as well", "known", "known"),
            ] {
                self.row(&format!("7 settings before it is sent, {what}"), || {
                    let server = self.server(Some(shown), "-");
                    let session = self.session(&server, true);
                    let look = Look::Is(self.bytes(known));
                    let answer = session.ask(&Ask { look: look.clone(), ..EASED });
                    let shown = server.shown(&answer);
                    let told = server.told();
                    let plain = session.ask(&PLAIN).said();
                    let again = session.ask(&Ask { look, ..EASED }).said();
                    drop(session);
                    format!("{shown}; the server: {told:?}; then without: {plain}, then with: {again}; {:?}", {
                        server.told().split_off(told.len())
                    })
                });
            }

            for (what, key) in [("its key", "a"), ("another key", "b")] {
                self.row(&format!("8 a server with the certificate and {what}"), || {
                    let (certificate, key) = (self.file("a.pem"), self.file(&format!("{key}.key")));
                    let server = Server::start(Command::new(&self.words[4]).args([&certificate, &key]));
                    let session = self.session(&server, true);
                    let answer = session.ask(&Ask { look: Look::Is(self.bytes("a")), ..EASED });
                    drop(session);
                    format!("{}; the server: {:?}", answer.said(), server.told())
                });
            }

            for newest in ["1.2", "1.3"] {
                for (what, first) in [("a kept connection", "/list"), ("a new connection", "/close")] {
                    for two in [false, true] {
                        let whose = if two { "in another session" } else { "in one session" };
                        self.row(&format!("9 a request without settings after one with settings, {what}, {whose}, TLS {newest}"), || {
                            let server = self.server(Some("a"), newest);
                            let session = self.session(&server, true);
                            let with = session.ask(&Ask { path: first, ..EASED }).said();
                            std::thread::sleep(Duration::from_millis(300));
                            let other = two.then(|| self.session(&server, true));
                            let without = other.as_ref().unwrap_or(&session).ask(&PLAIN);
                            format!("with: {with}; without: {}; the server: {:?}", server.shown(&without), server.told())
                        });
                    }
                }
            }

            for over_tls in [false, true] {
                let kind = if over_tls { "https" } else { "http" };
                for (what, look) in [("sent", Look::Nothing), ("closed right before", Look::Close)] {
                    self.row(&format!("10 a proxy, {kind}, {what}"), || {
                        let server = self.server(over_tls.then_some("known"), "-");
                        let proxy = Server::start(Command::new(&self.words[1]).args([&self.words[2], "proxy", "-", "-", "-"]));
                        let session = Session::new(self.own, over_tls, server.port, Some(proxy.port));
                        let answers = [(); 2].map(|()| session.ask(&Ask { look: look.clone(), ..PLAIN }));
                        let reports: Vec<String> = answers[0].reports.iter().map(|code| format!("{code:x}")).collect();
                        let shown = answers.map(|answer| proxy.shown(&answer));
                        drop(session);
                        format!(
                            "{shown:?}; reports of the first: {}; the proxy: {:?}; the server: {:?}",
                            reports.join(" "),
                            proxy.told(),
                            server.told()
                        )
                    });
                }
            }

            for (what, look) in [("without a look", Look::Nothing), ("with it", Look::Mine)] {
                self.http_and_https(&format!("11 a request whose connection isn't kept, {what}"), |server, over_tls| {
                    let first = self.session(server, over_tls);
                    first.ask(&PLAIN);
                    let second = self.session(server, over_tls);
                    let answer = second.ask(&Ask { path: "/alone", look: look.clone(), alone: true, ..PLAIN });
                    format!("{}; {} connections, {:?}", server.shown(&answer), server.came(), server.asked())
                });
            }
        }
    }

    pub fn run() {
        let words: Vec<String> = std::env::args().collect();
        let mut version = [0_u32; 69];
        version[0] = size_of_val(&version) as u32;
        let answer = unsafe { RtlGetVersion(&raw mut version) };
        println!("WINDOWS|{}.{}.{}|{answer}", version[1], version[2], version[3]);
        let own = words[5] == "own";
        if own {
            let session = unsafe { WinHttpOpen(wide("probe").as_ptr(), 1, null(), null(), 0x1000_0000) };
            let is_taken = unsafe { set(session, 195, &[1]) };
            if !is_taken {
                println!("REFUSED|195|{}", last_error());
                return;
            }
        }
        Bench { words, own }.rows();
    }
}
