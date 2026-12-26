//! The stack that the app's background jobs run on. Each system gives its own size, and `native_deep_folders` in sgd_core
//! runs what goes down folders on the smallest of them.
//!
//! A program of its own (`harness = false`): macOS gives the executor to the main thread only, and a `#[test]` runs beside it.
//! The jobs run on threads of the system or of gpui everywhere, so the main thread can wait for them without a loop.

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

const NAME: &str = "a_background_job_has_the_stack_that_deep_folders_need";

/// The smallest that is counted on (macOS's, less the page that it may keep for itself).
const SMALLEST: usize = 512 * 1024 - 16 * 1024;

#[cfg(windows)]
fn stack_of_this_thread() -> usize {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
    }
    let (mut low, mut high) = (0, 0);
    // SAFETY: both are places for one number each
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    high - low
}

#[cfg(target_os = "macos")]
fn stack_of_this_thread() -> usize {
    unsafe extern "C" {
        fn pthread_self() -> *mut std::ffi::c_void;
        fn pthread_get_stacksize_np(thread: *mut std::ffi::c_void) -> usize;
    }
    // SAFETY: the thread is the one that asks
    unsafe { pthread_get_stacksize_np(pthread_self()) }
}

#[cfg(target_os = "linux")]
fn stack_of_this_thread() -> usize {
    use std::ffi::{c_int, c_void};
    // (larger than the C library's `pthread_attr_t` on every system the app is built for)
    #[repr(C, align(16))]
    struct Attributes([u8; 128]);
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_getattr_np(thread: usize, attributes: *mut Attributes) -> c_int;
        fn pthread_attr_getstack(attributes: *const Attributes, low: *mut *mut c_void, size: *mut usize) -> c_int;
        fn pthread_attr_destroy(attributes: *mut Attributes) -> c_int;
    }
    let mut attributes = Attributes([0; 128]);
    let (mut low, mut size) = (std::ptr::null_mut(), 0);
    // SAFETY: the thread is the one that asks, and the attributes are read after they were filled
    unsafe {
        assert_eq!(pthread_getattr_np(pthread_self(), &mut attributes), 0);
        assert_eq!(pthread_attr_getstack(&attributes, &mut low, &mut size), 0);
        pthread_attr_destroy(&mut attributes);
    }
    size
}

fn main() -> ExitCode {
    // (`cargo test -- --list` asks for the names)
    if std::env::args().any(|argument| argument == "--list") {
        println!("{NAME}: test");
        return ExitCode::SUCCESS;
    }
    println!("\nrunning 1 test");
    let (send, receive) = mpsc::channel();
    let executor = gpui_platform::background_executor();
    for _ in 0..8 {
        let send = send.clone();
        executor.spawn(async move { send.send(stack_of_this_thread()).unwrap() }).detach();
    }
    let sizes: Vec<usize> = (0..8).map_while(|_| receive.recv_timeout(Duration::from_secs(60)).ok()).collect();
    let thread = std::thread::spawn(stack_of_this_thread).join().unwrap();
    println!("EVIDENCE|{}|background jobs {sizes:?}|a thread {thread}", std::env::consts::OS);
    let is_right = sizes.len() == 8 && sizes.iter().chain([&thread]).all(|size| *size >= SMALLEST);
    // (the lines of the usual harness: tools/ci/test-parts.py reads them)
    let (word, passed, failed) = if is_right { ("ok", 1, 0) } else { ("FAILED", 0, 1) };
    println!("test {NAME} ... {word}\n");
    println!("test result: {word}. {passed} passed; {failed} failed; 0 ignored; 0 measured; 0 filtered out\n");
    if is_right { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
