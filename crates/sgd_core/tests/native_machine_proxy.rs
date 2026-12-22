//! Windows has a proxy of the machine for programs that use WinHTTP (`netsh winhttp set proxy`). Git does not read it: its
//! libcurl knows `http.proxy` and the variables only. libgit2 opened its WinHTTP session with that proxy, so an operation for
//! which no proxy is set could go through it, and show it the sign-in of an http address.
//!
//! The test does not touch the machine's settings. A child process gets another place for `HKEY_LOCAL_MACHINE`
//! (`RegOverridePredefKey`, which counts for that process only): a key below the person's own, made for the test and deleted
//! after it, with a WinHTTP proxy in it. Whether WinHTTP reads it there is checked first, with a request of the test's own: when
//! it does not, the test fails and says so, because it would prove nothing.
#![cfg(windows)]

mod common;

use common::Sandbox;
use sgd_core::Cancel;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

type Handle = *mut c_void;

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> Handle;
    fn WinHttpConnect(session: Handle, server: *const u16, port: u16, reserved: u32) -> Handle;
    fn WinHttpOpenRequest(
        connection: Handle,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept: *const *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpSendRequest(
        request: Handle,
        headers: *const u16,
        headers_length: u32,
        optional: *const c_void,
        optional_length: u32,
        total_length: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: Handle, reserved: *mut c_void) -> i32;
    fn WinHttpCloseHandle(handle: Handle) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: Handle,
        name: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        access: u32,
        security: *const c_void,
        result: *mut Handle,
        disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(key: Handle, name: *const u16, reserved: u32, kind: u32, data: *const u8, length: u32) -> i32;
    fn RegOverridePredefKey(key: Handle, new: Handle) -> i32;
    fn RegDeleteTreeW(key: Handle, name: *const u16) -> i32;
    fn RegCloseKey(key: Handle) -> i32;
}

const HKEY_CURRENT_USER: Handle = 0x8000_0001_u32 as i32 as isize as Handle;
const HKEY_LOCAL_MACHINE: Handle = 0x8000_0002_u32 as i32 as isize as Handle;
const KEY_ALL_ACCESS: u32 = 0xF003F;
const REG_OPTION_VOLATILE: u32 = 1;
const REG_BINARY: u32 = 3;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;

const CHILD: &str = "SGD_MACHINE_PROXY_CHILD";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn create_key(parent: Handle, name: &str) -> Handle {
    let mut key = null_mut();
    // SAFETY: the name ends in a zero, and the result is written to `key`.
    let status = unsafe {
        RegCreateKeyExW(
            parent,
            wide(name).as_ptr(),
            0,
            null(),
            REG_OPTION_VOLATILE,
            KEY_ALL_ACCESS,
            null(),
            &mut key,
            null_mut(),
        )
    };
    assert_eq!(status, 0, "the test's own registry key {name}");
    key
}

/// A proxy that writes down each request's first line and answers 502.
fn recorder() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let log = lines.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut part = [0; 1024];
            while !head.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut part) {
                    Ok(read) if read > 0 => head.extend_from_slice(&part[..read]),
                    _ => break,
                }
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string());
            let _ = stream.write_all(b"HTTP/1.1 502 Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (port, lines)
}

/// A request of the test's own, in a session with the machine's proxy.
fn request_with_the_machines_proxy() {
    // SAFETY: every text ends in a zero and lives as long as the calls; a handle that is null makes the next call fail.
    unsafe {
        let session = WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, null(), null(), 0);
        let connection = WinHttpConnect(session, wide("git.example.test").as_ptr(), 80, 0);
        let (verb, object) = (wide("GET"), wide("/control"));
        let request = WinHttpOpenRequest(connection, verb.as_ptr(), object.as_ptr(), null(), null(), null(), 0);
        if WinHttpSendRequest(request, null(), 0, null(), 0, 0, 0) != 0 {
            WinHttpReceiveResponse(request, null_mut());
        }
        for handle in [request, connection, session] {
            WinHttpCloseHandle(handle);
        }
    }
}

#[test]
fn the_proxy_of_the_machine_is_not_used_when_none_is_set() {
    let name = format!("Software\\SimpleGitDesktopTest-{}", std::process::id());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "machine_proxy_child", "--nocapture"])
        .env(CHILD, &name)
        .env_remove("http_proxy")
        .env_remove("all_proxy")
        .env_remove("no_proxy")
        .output();
    // SAFETY: the name ends in a zero. It is this test's own key.
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&name).as_ptr()) };
    let output = output.unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && said.contains("child done"), "{:?}: {said}", output.status);
}

#[test]
fn machine_proxy_child() {
    let Ok(name) = std::env::var(CHILD) else { return };
    let sandbox = Sandbox::new("machine_proxy_child");
    let (port, lines) = recorder();
    let took = || std::mem::take(&mut *lines.lock().unwrap());
    let repo = sandbox.init("repo");
    common::run(&repo, &["remote", "add", "origin", "http://git.example.test/a.git"]);
    let set = |value: &str| common::run(&repo, &["config", "http.proxy", value]);
    let git = common::native(Vec::new());
    let location = git.open(&repo).unwrap();
    let fetch = || git.fetch(&location, &Cancel::new(), None).unwrap_err();
    let proxy = format!("127.0.0.1:{port}");
    set(&format!("http://{proxy}"));
    let error = fetch();
    assert_eq!(took().len(), 1, "a proxy that is set is used: {error:#}");

    // what `netsh winhttp set proxy` writes: a size, a counter, "a proxy or direct", then two texts with their lengths
    let mut value = Vec::new();
    for number in [0x28, 0, 3, proxy.len() as u32] {
        value.extend_from_slice(&number.to_le_bytes());
    }
    value.extend_from_slice(proxy.as_bytes());
    value.extend_from_slice(&0_u32.to_le_bytes());
    let root = create_key(HKEY_CURRENT_USER, &name);
    let path = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Connections";
    let connections = create_key(root, path);
    // SAFETY: the value's length is given, both keys are open, and the override counts for this process only.
    unsafe {
        let named = wide("WinHttpSettings");
        assert_eq!(RegSetValueExW(connections, named.as_ptr(), 0, REG_BINARY, value.as_ptr(), value.len() as u32), 0);
        RegCloseKey(connections);
        assert_eq!(RegOverridePredefKey(HKEY_LOCAL_MACHINE, root), 0);
    }
    request_with_the_machines_proxy();
    let control = took();
    assert!(
        control.iter().any(|line| line.contains("/control")),
        "WinHTTP did not read the machine's proxy where the test put it, so this test can't prove anything here: \
         {control:?}"
    );

    set(&format!("http://{proxy}"));
    let error = fetch();
    assert_eq!(took().len(), 1, "a proxy that is set is still used: {error:#}");
    for none in ["", "unset"] {
        if none.is_empty() {
            set("");
        } else {
            common::run(&repo, &["config", "--unset", "http.proxy"]);
        }
        let error = fetch();
        assert_eq!(took(), Vec::<String>::new(), "http.proxy {none:?}: the machine's proxy was used: {error:#}");
    }
    // SAFETY: gives the predefined key back.
    unsafe { RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut()) };
    println!("child done");
}

/// A proxy is asked for a server that is addressed by this computer's own name. WinHTTP goes past a proxy for `127.0.0.1` and
/// the like, which are refused (`network_policy::proxy`); whether it does so for the name is what this test finds out. The
/// name is private, so a failure says neither the address nor the engine's error.
#[test]
fn a_proxy_is_asked_for_a_server_with_the_name_of_this_computer() {
    let name = std::env::var("COMPUTERNAME").expect("Windows sets COMPUTERNAME");
    let sandbox = Sandbox::new("own_name_proxy");
    let (port, lines) = recorder();
    let repo = sandbox.init("repo");
    common::run(&repo, &["config", "http.proxy", &format!("http://127.0.0.1:{port}")]);
    common::run(&repo, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    let git = common::native(Vec::new());
    for (form, host) in [("the name", name.clone()), ("the name in small letters", name.to_ascii_lowercase())] {
        // (port 1: nothing listens there, if the proxy is passed by)
        common::run(&repo, &["config", "remote.origin.url", &format!("http://{host}:1/a.git")]);
        let failed = git.fetch(&git.open(&repo).unwrap(), &Cancel::new(), None).is_err();
        let asked = std::mem::take(&mut *lines.lock().unwrap()).len();
        assert!(failed && asked == 1, "{form}: the proxy was asked {asked} times (failed: {failed})");
    }
}
