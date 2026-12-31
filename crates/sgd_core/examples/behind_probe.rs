//! Probe, not for joining (Windows): what WinHTTP does with bytes that a server sends behind an answer, when the next request
//! of the session comes at once. The server is in this program; the client works as the engine's does (asynchronous, one
//! session for each transfer, the request is closed and the next one is opened). By turns: the ways to set up the session.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use std::collections::{BTreeMap, HashMap};
    use std::ffi::c_void;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Condvar, Mutex};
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
        fn WinHttpSetOption(handle: Handle, option: u32, buffer: *const c_void, length: u32) -> i32;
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

    /// What a request shares with WinHTTP's threads: how the call that was begun has ended, an error or a number of bytes.
    /// (Never freed: WinHTTP can use it until the handle is gone.)
    struct Exchange {
        ended: Mutex<Option<Result<u32, u32>>>,
        told: Condvar,
        buffer: Mutex<Box<[u8; 4096]>>,
    }

    unsafe extern "system" fn status(_: Handle, context: usize, code: u32, info: *mut c_void, length: u32) {
        if context == 0 {
            return;
        }
        let end = match code {
            0x0040_0000 | 0x0002_0000 => Ok(0),
            0x0008_0000 => Ok(length),
            // WINHTTP_ASYNC_RESULT: a number the size of a pointer, and the error
            0x0020_0000 => Err(unsafe { *info.cast::<u8>().add(size_of::<usize>()).cast::<u32>() }),
            _ => return,
        };
        let exchange = unsafe { &*(context as *const Exchange) };
        *exchange.ended.lock().unwrap() = Some(end);
        exchange.told.notify_all();
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn last_error() -> u32 {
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

    const WAYS: [&str; 5] = ["none", "140", "152", "both", "both, no keep-alive"];

    /// The bytes that stand behind the first answer: a whole answer, which nobody has asked for.
    const BEHIND: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nB";

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    enum Behind {
        Nothing,
        InOnePiece,
        /// Milliseconds after the answer.
        Later(u64),
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    struct Form {
        /// A 200 with a body, or a 301 without one.
        body: bool,
        behind: Behind,
        /// Milliseconds between the two requests.
        pause: u64,
    }

    /// The connection on which the first request of a try came.
    static FIRST: Mutex<Option<HashMap<u64, u64>>> = Mutex::new(None);

    fn serve(mut connection: TcpStream, number: u64) {
        connection.set_nodelay(true).unwrap();
        loop {
            let (mut head, mut byte) = (Vec::new(), [0]);
            while !head.ends_with(b"\r\n\r\n") {
                match connection.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => return,
                }
            }
            // GET /first/<try>/<body>/<behind>, GET /second/<try>
            let head = String::from_utf8_lossy(&head).into_owned();
            let words: Vec<&str> = head.split(' ').nth(1).unwrap().split('/').collect();
            let id: u64 = words[2].parse().unwrap();
            if words[1] == "second" {
                let same = FIRST.lock().unwrap().as_mut().unwrap().remove(&id) == Some(number);
                let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{}", if same { "S" } else { "N" });
                if connection.write_all(answer.as_bytes()).is_err() {
                    return;
                }
                continue;
            }
            FIRST.lock().unwrap().get_or_insert_default().insert(id, number);
            let mut answer = match words[3] {
                "true" => format!("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{}", "x".repeat(1000)),
                _ => "HTTP/1.1 301 Moved\r\nLocation: /x\r\nContent-Length: 0\r\n\r\n".to_string(),
            };
            let late: i64 = words[4].parse().unwrap();
            if late == 0 {
                answer += BEHIND;
            }
            if connection.write_all(answer.as_bytes()).is_err() {
                return;
            }
            if late > 0 {
                std::thread::sleep(Duration::from_millis(late as u64));
                if connection.write_all(BEHIND.as_bytes()).is_err() {
                    return;
                }
            }
        }
    }

    unsafe fn set(handle: Handle, option: u32, value: &[u32]) -> bool {
        unsafe { WinHttpSetOption(handle, option, value.as_ptr().cast(), size_of_val(value) as u32) != 0 }
    }

    /// One request: the first byte of what came, when all of it (`length`) is there.
    unsafe fn ask(connection: Handle, path: &str, length: usize, keep: bool) -> Result<u8, u32> {
        let exchange: &'static Exchange = Box::leak(Box::new(Exchange {
            ended: Mutex::new(None),
            told: Condvar::new(),
            buffer: Mutex::new(Box::new([0; 4096])),
        }));
        let context = std::ptr::from_ref(exchange) as usize;
        unsafe {
            let request =
                WinHttpOpenRequest(connection, wide("GET").as_ptr(), wide(path).as_ptr(), null(), null(), null(), 0);
            // (no redirects, no sign-in of its own; the last one: no keep-alive)
            assert!(set(request, 63, &[2 | 4 | if keep { 0 } else { 8 }]), "{}", last_error());
            assert!(WinHttpSetOption(request, 45, (&raw const context).cast(), size_of::<usize>() as u32) != 0);
            let result = (|| {
                exchange.wait(WinHttpSendRequest(request, null(), 0, null(), 0, 0, context))?;
                exchange.wait(WinHttpReceiveResponse(request, null()))?;
                let (mut first, mut got) = (0, 0);
                while got < length {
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
                Ok(first)
            })();
            WinHttpCloseHandle(request);
            result
        }
    }

    /// A session with two requests: what the second one got.
    fn session(way: &str, form: Form, port: u16) -> String {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let id = NUMBER.fetch_add(1, Ordering::Relaxed);
        let late = match form.behind {
            Behind::Nothing => -1,
            Behind::InOnePiece => 0,
            Behind::Later(late) => late as i64,
        };
        unsafe {
            let session = WinHttpOpen(wide("probe").as_ptr(), 1, null(), null(), 0x1000_0000);
            if way.starts_with("both") || way == "140" {
                assert!(set(session, 140, &[1]), "140: {}", last_error());
            }
            if way.starts_with("both") || way == "152" {
                assert!(set(session, 152, &[1, 60000, 3000]), "152: {}", last_error());
            }
            WinHttpSetStatusCallback(session, status, u32::MAX, 0);
            let connection = WinHttpConnect(session, wide("127.0.0.1").as_ptr(), port, 0);
            let keep = !way.ends_with("no keep-alive");
            let first = format!("/first/{id}/{}/{late}", form.body);
            let said = match ask(connection, &first, if form.body { 1000 } else { 0 }, keep) {
                Err(error) => format!("first: error {error}"),
                Ok(_) => {
                    if form.pause > 0 {
                        std::thread::sleep(Duration::from_millis(form.pause));
                    }
                    match ask(connection, &format!("/second/{id}"), 1, keep) {
                        Ok(b'S') => "same connection".to_string(),
                        Ok(b'N') => "new connection".to_string(),
                        Ok(b'B') => "WRONG ANSWER".to_string(),
                        Ok(other) => format!("byte {other}"),
                        Err(error) => format!("ERROR {error}"),
                    }
                }
            };
            WinHttpCloseHandle(connection);
            WinHttpCloseHandle(session);
            said
        }
    }

    pub fn run() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (number, connection) in listener.incoming().enumerate() {
                let Ok(connection) = connection else { continue };
                std::thread::spawn(move || serve(connection, number as u64));
            }
        });
        let mut forms = Vec::new();
        for body in [false, true] {
            for behind in [Behind::Nothing, Behind::InOnePiece, Behind::Later(1)] {
                forms.extend([0, 3].map(|pause| Form { body, behind, pause }));
            }
        }
        let rounds: usize = std::env::args().nth(1).map_or(10, |rounds| rounds.parse().unwrap());
        let counts: Mutex<BTreeMap<(usize, Form), BTreeMap<String, u32>>> = Mutex::default();
        for round in 0..rounds {
            for turn in 0..WAYS.len() {
                let way = (round + turn) % WAYS.len();
                // (eight at once, as the rows of the engine's tests)
                std::thread::scope(|scope| {
                    for _ in 0..8 {
                        scope.spawn(|| {
                            for &form in &forms {
                                for _ in 0..5 {
                                    let said = session(WAYS[way], form, port);
                                    *counts.lock().unwrap().entry((way, form)).or_default().entry(said).or_default() +=
                                        1;
                                }
                            }
                        });
                    }
                });
            }
        }
        for ((way, form), said) in &*counts.lock().unwrap() {
            println!("RAW|{}|{form:?}|{said:?}", WAYS[*way]);
        }
    }
}
