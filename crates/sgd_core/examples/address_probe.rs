//! Probe, not for joining: how long WinHTTP and an ordinary socket take where the first address of a name does not answer.
//! `rustc -O --edition 2024 address_probe.rs`, then `address_probe [<name whose first address is silent> <that address>]`.

#[cfg(not(windows))]
fn main() {
    println!("for Windows only");
}

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use std::ffi::c_void;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
    use std::ptr::null;
    use std::sync::Mutex;
    use std::time::Instant;

    type Handle = *mut c_void;
    type Status = unsafe extern "system" fn(Handle, usize, u32, *mut c_void, u32);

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
        fn WinHttpSetTimeouts(handle: Handle, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
        fn WinHttpSetStatusCallback(handle: Handle, status: Status, flags: u32, reserved: usize) -> isize;
        fn WinHttpSendRequest(
            request: Handle,
            headers: *const u16,
            headers_length: u32,
            body: *const c_void,
            body_length: u32,
            total: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: Handle, reserved: *mut c_void) -> i32;
        fn WinHttpCloseHandle(handle: Handle) -> i32;
    }

    const NO_PROXY: u32 = 1;
    const FAST_FALLBACK: u32 = 140;
    const TCP_KEEPALIVE: u32 = 152;

    static EVENTS: Mutex<Vec<(Instant, u32, String)>> = Mutex::new(Vec::new());

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn status(_: Handle, _: usize, what: u32, info: *mut c_void, length: u32) {
        // the address comes with these (1: the name is looked up, 2: it was found, 4: connecting to, 8: connected with)
        if ![1, 2, 4, 8].contains(&what) {
            return;
        }
        let mut text = String::new();
        if !info.is_null() {
            let words = unsafe { std::slice::from_raw_parts(info.cast::<u16>(), length as usize) };
            text = String::from_utf16_lossy(words).trim_end_matches('\0').to_string();
        }
        EVENTS.lock().unwrap().push((Instant::now(), what, text));
    }

    fn serve(listener: TcpListener) {
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                std::thread::spawn(move || {
                    let (mut read, mut buffer) = (Vec::new(), [0; 1024]);
                    while !read.windows(4).any(|end| end == b"\r\n\r\n") {
                        match stream.read(&mut buffer) {
                            Ok(got) if got > 0 => read.extend_from_slice(&buffer[..got]),
                            _ => return,
                        }
                    }
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                });
            }
        });
    }

    fn done(result: i32) -> String {
        if result != 0 { "ok".into() } else { format!("{}", std::io::Error::last_os_error()) }
    }

    fn set(handle: Handle, option: u32, value: &[u32]) -> String {
        done(unsafe { WinHttpSetOption(handle, option, value.as_ptr().cast(), size_of_val(value) as u32) })
    }

    /// One request in a session of its own, without a proxy, as the engine asks.
    fn ask(what: &str, host: &str, port: u16, fast: bool) {
        EVENTS.lock().unwrap().clear();
        let (agent, name, verb, object) = (wide("probe"), wide(host), wide("GET"), wide("/"));
        unsafe {
            let session = WinHttpOpen(agent.as_ptr(), NO_PROXY, null(), null(), 0);
            assert!(!session.is_null());
            let taken = if fast { set(session, FAST_FALLBACK, &[1]) } else { "not set".into() };
            assert!(WinHttpSetTimeouts(session, 15000, 15000, 30000, 30000) != 0);
            WinHttpSetStatusCallback(session, status, 0xffff_ffff, 0);
            let connection = WinHttpConnect(session, name.as_ptr(), port, 0);
            let request = WinHttpOpenRequest(connection, verb.as_ptr(), object.as_ptr(), null(), null(), null(), 0);
            let begun = Instant::now();
            let mut end = done(WinHttpSendRequest(request, null(), 0, null(), 0, 0, 0));
            if end == "ok" {
                end = done(WinHttpReceiveResponse(request, std::ptr::null_mut()));
            }
            let took = begun.elapsed().as_secs_f64() * 1000.0;
            for handle in [request, connection, session] {
                WinHttpCloseHandle(handle);
            }
            println!("ROW|winhttp|{what}|fast fallback {taken}|{took:.0} ms|{end}");
            for (when, what, text) in EVENTS.lock().unwrap().iter() {
                let after = when.saturating_duration_since(begun).as_secs_f64() * 1000.0;
                let what = match what {
                    1 => "looks up",
                    2 => "found",
                    4 => "connects to",
                    _ => "connected with",
                };
                println!("     {after:7.0} ms {what} {text}");
            }
        }
    }

    fn connect(what: &str, address: SocketAddr) {
        let begun = Instant::now();
        let end = TcpStream::connect(address).map_or_else(|error| error.to_string(), |_| "connected".into());
        println!("ROW|socket|{what}, {address}|{:.0} ms|{end}", begun.elapsed().as_secs_f64() * 1000.0);
    }

    fn curl(what: &str, address: &str) {
        let said = std::process::Command::new("curl")
            .args(["-s", "-o", "NUL", "--noproxy", "*", "--max-time", "60"])
            .args([
                "-w",
                "connected after %{time_connect} s with %{remote_ip}, all %{time_total} s, code %{http_code}",
                address,
            ])
            .output();
        println!(
            "ROW|curl|{what}|{}",
            said.map_or_else(|e| e.to_string(), |o| String::from_utf8_lossy(&o.stdout).into())
        );
    }

    pub fn run() {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let on_one = TcpListener::bind("127.0.0.1:0").unwrap();
        let one = on_one.local_addr().unwrap().port();
        serve(on_one);
        let both = (0..50).find_map(|_| {
            let v4 = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = v4.local_addr().unwrap().port();
            TcpListener::bind(("::1", port)).ok().map(|v6| {
                serve(v4);
                serve(v6);
                port
            })
        });
        let closed = {
            let gone = TcpListener::bind("127.0.0.1:0").unwrap();
            gone.local_addr().unwrap().port()
        };
        println!("localhost is {:?}", ("localhost", one).to_socket_addrs().map(Iterator::collect::<Vec<_>>));

        unsafe {
            let agent = wide("probe");
            // (asynchronous, as the engine opens it: WINHTTP_FLAG_ASYNC)
            for flags in [0, 0x1000_0000] {
                let fresh = WinHttpOpen(agent.as_ptr(), NO_PROXY, null(), null(), flags);
                println!(
                    "ROW|option|IPV6_FAST_FALLBACK on a new session, {flags:#x}|{}",
                    set(fresh, FAST_FALLBACK, &[1])
                );
                println!(
                    "ROW|option|TCP_KEEPALIVE on a new session, {flags:#x}|{}",
                    set(fresh, TCP_KEEPALIVE, &[1, 60000, 3000])
                );
                WinHttpCloseHandle(fresh);
            }
            let session = WinHttpOpen(agent.as_ptr(), NO_PROXY, null(), null(), 0);
            let connection = WinHttpConnect(session, wide("127.0.0.1").as_ptr(), one, 0);
            let (verb, object) = (wide("GET"), wide("/"));
            let request = WinHttpOpenRequest(connection, verb.as_ptr(), object.as_ptr(), null(), null(), null(), 0);
            for (name, handle) in [("session", session), ("connection", connection), ("request", request)] {
                println!("ROW|option|TCP_KEEPALIVE on the {name}|{}", set(handle, TCP_KEEPALIVE, &[1, 60000, 3000]));
                println!("ROW|option|IPV6_FAST_FALLBACK on the {name}|{}", set(handle, FAST_FALLBACK, &[1]));
            }
            println!("ROW|option|PEERDIST_EXTENSION_STATE on the request|{}", set(request, 109, &[0]));
        }
        if arguments.first().is_some_and(|first| first == "options") {
            return;
        }

        for _ in 0..3 {
            connect("nobody listens", SocketAddr::from(([127, 0, 0, 1], closed)));
            connect("nobody listens", SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, closed)));
        }
        for fast in [false, true] {
            for _ in 0..3 {
                ask("127.0.0.1, the server is there", "127.0.0.1", one, fast);
                ask("localhost, the server is on 127.0.0.1 only", "localhost", one, fast);
                if let Some(port) = both {
                    ask("localhost, the server is on both", "localhost", port, fast);
                }
            }
            ask("localhost, nobody listens", "localhost", closed, fast);
            ask("127.0.0.1, nobody listens", "127.0.0.1", closed, fast);
        }
        for _ in 0..3 {
            curl("127.0.0.1, the server is there", &format!("http://127.0.0.1:{one}/"));
            curl("localhost, the server is on 127.0.0.1 only", &format!("http://localhost:{one}/"));
        }

        if let [name, silent] = arguments.as_slice() {
            println!("{name} is {:?}", (name.as_str(), one).to_socket_addrs().map(Iterator::collect::<Vec<_>>));
            connect("silent", SocketAddr::new(silent.parse().unwrap(), one));
            for fast in [false, true, false, true] {
                ask("the first address is silent, the server is on the second", name, one, fast);
            }
            curl("the first address is silent, the server is on the second", &format!("http://{name}:{one}/"));
        }
    }
}
