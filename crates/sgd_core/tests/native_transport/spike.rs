//! The HTTPS spike (lane D, wave 2, condition c): a smart subtransport for `http` and `https` remotes that libgit2 uses
//! in place of its own (WinHTTP, SecureTransport, OpenSSL), built on `ureq` 3 with `rustls` and the platform verifier,
//! the stack the app's update check already uses (`crates/sgd_app/src/platform/http_fetcher.rs`). The product build
//! gains no TLS library of its own and no OpenSSL; this file is test code, not product code, and says what the real
//! implementation (T7a) still has to add.
//!
//! Shape:
//! - Registered once per process for `http` and `https` (libgit2 consults custom transports before its own).
//! - git2 gives a subtransport no access to the application's callbacks, so everything per operation travels in a
//!   thread-local `Operation` that the caller sets around one fetch or push (`scope`): the credential provider, the
//!   cancel flag, the trust, the counters. libgit2 runs the transport on the calling thread. Nothing is static.
//! - `GET info/refs` runs on the calling thread. Each `POST` (upload-pack, receive-pack) streams its body: writes from
//!   libgit2 go through a small bounded queue to a worker thread that runs the `ureq` request with a reader over the
//!   queue (chunked transfer encoding), so the pack is never held in memory whole. The first read ends the body and
//!   waits for the response.
//! - 401: the credential provider is asked at most once per operation, the request is repeated once with Basic
//!   authentication, and a second 401 is an error. (libgit2's own client asks up to 15 times.) A POST whose body was
//!   already streamed cannot be repeated, so its 401 is an error; the credentials learned from the GET are sent with
//!   every later request of the operation.
//! - Cancellation: checked before every read and write. A cancelled write aborts the queue so that `ureq` fails the
//!   request in the middle of the body and drops the connection: the server sees an incomplete chunked body, never a
//!   finished one.
//! - Trust: `Trust::Platform` is the operating system's verifier (no root of our own); `Trust::Pinned` trusts exactly
//!   the given DER certificates for a test server. The system trust store is never modified.
//!
//! Not done here (T7a): redirects (the agent follows none; a 3xx is an error, Git follows `http.followRedirects`
//! `initial` for `info/refs` and remembers the new base URL), proxies (explicitly none here, `http.proxy`,
//! `remote.<name>.proxy`, `no_proxy`, SOCKS), NTLM and Negotiate, client certificates, `http.sslVerify`,
//! `http.sslCAInfo`, `userinfo` in the URL, a read timeout that lets a cancel interrupt a read blocked on a dead
//! connection, `Content-Encoding: gzip` of large upload-pack requests, and the user agent Git sends.
#![allow(dead_code)]

use git2::Error;
use git2::transport::{Service, SmartSubtransport, SmartSubtransportStream, Transport};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Once};
use std::time::Duration;
use ureq::SendBody;
use ureq::http::Response;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// Chunks handed to the worker are at most this long, and at most `QUEUE_DEPTH` wait in the queue.
const CHUNK: usize = 16 * 1024;
const QUEUE_DEPTH: usize = 8;
/// Upper bound of bytes written by libgit2 but not yet taken by `ureq`: the queue plus the chunk being sent.
pub const QUEUE_LIMIT: usize = (QUEUE_DEPTH + 2) * CHUNK;

pub enum Trust {
    /// The operating system's verifier (`rustls-platform-verifier`).
    Platform,
    /// Exactly these DER certificates (a test server's self-signed certificate).
    Pinned(Vec<Vec<u8>>),
}

/// Answers a 401: `(user, password)` for the URL, or None when the user declined.
pub type CredentialProvider = Box<dyn FnMut(&str) -> Option<(String, String)>>;

/// Counters and test hooks shared with the test that owns the operation.
pub struct Stats {
    pub credential_asks: AtomicUsize,
    pub requests: AtomicUsize,
    pub bytes_read: AtomicUsize,
    /// Bytes libgit2 wrote to POST streams.
    pub bytes_written: AtomicUsize,
    /// Bytes `ureq` took from the queue.
    pub bytes_sent: AtomicUsize,
    /// The most bytes that were written but not yet sent at any moment (the memory the spike holds for a push).
    pub queue_high_water: AtomicUsize,
    /// Test hooks: set the cancel flag once this many bytes were read or written (usize::MAX: never).
    pub cancel_read_after: AtomicUsize,
    pub cancel_write_after: AtomicUsize,
}

impl Stats {
    pub fn new() -> Arc<Stats> {
        Arc::new(Stats {
            credential_asks: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
            bytes_read: AtomicUsize::new(0),
            bytes_written: AtomicUsize::new(0),
            bytes_sent: AtomicUsize::new(0),
            queue_high_water: AtomicUsize::new(0),
            cancel_read_after: AtomicUsize::new(usize::MAX),
            cancel_write_after: AtomicUsize::new(usize::MAX),
        })
    }
}

/// Everything one fetch or push needs from its caller.
pub struct Operation {
    pub credentials: Option<CredentialProvider>,
    pub cancel: Arc<AtomicBool>,
    pub stats: Arc<Stats>,
    trust: Trust,
    authorization: Option<String>,
    asked: bool,
    agent: Option<ureq::Agent>,
}

impl Operation {
    pub fn new(trust: Trust, stats: Arc<Stats>) -> Operation {
        Operation {
            credentials: None,
            cancel: Arc::new(AtomicBool::new(false)),
            stats,
            trust,
            authorization: None,
            asked: false,
            agent: None,
        }
    }

    pub fn with_credentials(mut self, provider: impl FnMut(&str) -> Option<(String, String)> + 'static) -> Operation {
        self.credentials = Some(Box::new(provider));
        self
    }

    fn agent(&mut self) -> ureq::Agent {
        self.agent.get_or_insert_with(|| build_agent(&self.trust)).clone()
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Operation>> = const { RefCell::new(None) };
}

/// Runs `body` with `operation` as the state of every request the subtransport makes on this thread. The state is
/// removed afterwards, also when `body` panics.
pub fn scope<T>(operation: Operation, body: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.with(|current| *current.borrow_mut() = None);
        }
    }
    CURRENT.with(|current| {
        let mut current = current.borrow_mut();
        assert!(current.is_none(), "an operation is already in scope on this thread");
        *current = Some(operation);
    });
    let _reset = Reset;
    body()
}

fn with_operation<T>(body: impl FnOnce(&mut Operation) -> T) -> io::Result<T> {
    CURRENT.with(|current| match current.borrow_mut().as_mut() {
        Some(operation) => Ok(body(operation)),
        // Fail closed: a fetch or push outside `scope` would otherwise run with no cancel flag and no trust choice.
        None => Err(io::Error::other("no operation state on this thread (the spike's `scope` is missing)")),
    })
}

// A rustls provider marked deprecated for lacking post-quantum key exchange; the alternative needs cmake to build.
#[allow(deprecated)]
fn build_agent(trust: &Trust) -> ureq::Agent {
    let roots = match trust {
        Trust::Platform => RootCerts::PlatformVerifier,
        Trust::Pinned(ders) => {
            RootCerts::new_with_certs(&ders.iter().map(|d| Certificate::from_der(d).to_owned()).collect::<Vec<_>>())
        }
    };
    ureq::Agent::config_builder()
        .https_only(false)
        .max_redirects(0)
        .proxy(None)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(5)))
        .user_agent("git/simple-git-desktop-spike")
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(roots)
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        .build()
        .into()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn basic(user: &str, password: &str) -> String {
    format!("Basic {}", base64(format!("{user}:{password}").as_bytes()))
}

fn cancelled() -> io::Error {
    io::Error::other("cancelled")
}

fn failed(error: ureq::Error) -> io::Error {
    io::Error::other(error.to_string())
}

type Reply = Result<Response<ureq::Body>, ureq::Error>;

/// Reads the queue that libgit2's writes fill; ends the body when the queue is closed, fails it when aborted.
struct QueueReader {
    queue: Receiver<Vec<u8>>,
    current: Vec<u8>,
    position: usize,
    abort: Arc<AtomicBool>,
    stats: Arc<Stats>,
}

impl Read for QueueReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.abort.load(Ordering::SeqCst) {
            return Err(cancelled());
        }
        if self.position >= self.current.len() {
            match self.queue.recv() {
                Ok(chunk) => {
                    self.current = chunk;
                    self.position = 0;
                }
                // The sender is gone: a clean end, unless it went away because of an abort.
                Err(_) => return if self.abort.load(Ordering::SeqCst) { Err(cancelled()) } else { Ok(0) },
            }
            if self.abort.load(Ordering::SeqCst) {
                return Err(cancelled());
            }
        }
        let n = buffer.len().min(self.current.len() - self.position);
        buffer[..n].copy_from_slice(&self.current[self.position..self.position + n]);
        self.position += n;
        self.stats.bytes_sent.fetch_add(n, Ordering::SeqCst);
        Ok(n)
    }
}

enum Phase {
    /// Nothing sent yet.
    Idle,
    /// A POST body is streaming.
    Sending {
        queue: Option<SyncSender<Vec<u8>>>,
        reply: Receiver<Reply>,
    },
    /// The response body is being read.
    Receiving(ureq::BodyReader<'static>),
    Failed,
}

pub struct HttpStream {
    url: String,
    /// `Some(content type)` for a POST.
    post: Option<&'static str>,
    accept: &'static str,
    result_type: &'static str,
    agent: ureq::Agent,
    authorization: Option<String>,
    cancel: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    stats: Arc<Stats>,
    phase: Phase,
}

impl HttpStream {
    fn check_cancel(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::SeqCst) {
            self.abort.store(true, Ordering::SeqCst);
            Err(cancelled())
        } else {
            Ok(())
        }
    }

    fn accept_response(&mut self, response: Response<ureq::Body>) -> io::Result<()> {
        let status = response.status().as_u16();
        if status != 200 {
            return Err(io::Error::other(format!("HTTP status {status}")));
        }
        let content_type =
            response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        if !content_type.starts_with(self.result_type) {
            return Err(io::Error::other(format!("not a smart HTTP Git server (content type {content_type:?})")));
        }
        self.phase = Phase::Receiving(response.into_body().into_reader());
        Ok(())
    }

    /// `GET info/refs`, with the one credential ask on a 401.
    fn get(&mut self) -> io::Result<()> {
        loop {
            self.check_cancel()?;
            let authorization = with_operation(|operation| operation.authorization.clone())?;
            self.stats.requests.fetch_add(1, Ordering::SeqCst);
            let mut request = self.agent.get(&self.url).header("Accept", self.accept);
            if let Some(authorization) = &authorization {
                request = request.header("Authorization", authorization);
            }
            let response = request.call().map_err(failed)?;
            if response.status().as_u16() == 401 {
                let url = self.url.clone();
                let stats = self.stats.clone();
                let answer = with_operation(|operation| {
                    if operation.asked {
                        return None;
                    }
                    operation.asked = true;
                    // Nobody to ask (no provider) is not an ask.
                    let provider = operation.credentials.as_mut()?;
                    stats.credential_asks.fetch_add(1, Ordering::SeqCst);
                    let (user, password) = provider(&url)?;
                    operation.authorization = Some(basic(&user, &password));
                    Some(())
                })?;
                if answer.is_none() {
                    return Err(io::Error::other("authentication failed (HTTP status 401)"));
                }
                continue;
            }
            return self.accept_response(response);
        }
    }

    fn start_post(&mut self) {
        let (queue, receiver) = mpsc::sync_channel::<Vec<u8>>(QUEUE_DEPTH);
        let (reply_sender, reply) = mpsc::channel::<Reply>();
        let mut reader = QueueReader {
            queue: receiver,
            current: Vec::new(),
            position: 0,
            abort: self.abort.clone(),
            stats: self.stats.clone(),
        };
        let agent = self.agent.clone();
        let url = self.url.clone();
        let content_type = self.post.expect("a POST");
        let accept = self.accept;
        let authorization = self.authorization.clone();
        self.stats.requests.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            let mut request = agent.post(&url).header("Content-Type", content_type).header("Accept", accept);
            if let Some(authorization) = &authorization {
                request = request.header("Authorization", authorization);
            }
            // A body of unknown length: `ureq` sends it with chunked transfer encoding as the reader yields data.
            let result = request.send(SendBody::from_reader(&mut reader));
            let _ = reply_sender.send(result);
        });
        self.phase = Phase::Sending { queue: Some(queue), reply };
    }

    /// Ends the body and waits for the answer (polling, so that a cancel is noticed while the server works).
    fn finish_post(&mut self) -> io::Result<()> {
        let Phase::Sending { queue, reply } = std::mem::replace(&mut self.phase, Phase::Failed) else {
            return Err(io::Error::other("not sending"));
        };
        drop(queue); // closes the queue: the body ends cleanly
        loop {
            self.check_cancel()?;
            match reply.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => return self.accept_response(result.map_err(failed)?),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(io::Error::other("the request thread ended")),
            }
        }
    }
}

impl Read for HttpStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.check_cancel()?;
        if matches!(self.phase, Phase::Idle) {
            if self.post.is_some() {
                self.start_post();
            } else {
                self.get().inspect_err(|_| self.phase = Phase::Failed)?;
            }
        }
        if matches!(self.phase, Phase::Sending { .. }) {
            self.finish_post()?;
        }
        let Phase::Receiving(reader) = &mut self.phase else {
            return Err(io::Error::other("the request failed earlier"));
        };
        let limit = buffer.len().min(CHUNK);
        let n = reader.read(&mut buffer[..limit]).map_err(|e| io::Error::other(e.to_string()))?;
        let total = self.stats.bytes_read.fetch_add(n, Ordering::SeqCst) + n;
        if total >= self.stats.cancel_read_after.load(Ordering::SeqCst) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        Ok(n)
    }
}

impl Write for HttpStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.post.is_none() {
            return Err(io::Error::other("a GET has no body"));
        }
        self.check_cancel()?;
        if matches!(self.phase, Phase::Idle) {
            self.start_post();
        }
        let Phase::Sending { queue: Some(queue), .. } = &self.phase else {
            return Err(io::Error::other("the request body is closed"));
        };
        let piece = &buffer[..buffer.len().min(CHUNK)];
        let written = self.stats.bytes_written.fetch_add(piece.len(), Ordering::SeqCst) + piece.len();
        let pending = written.saturating_sub(self.stats.bytes_sent.load(Ordering::SeqCst));
        self.stats.queue_high_water.fetch_max(pending, Ordering::SeqCst);
        // Blocks while the queue is full: this is the back-pressure that keeps the push streaming.
        queue.send(piece.to_vec()).map_err(|_| io::Error::other("the server ended the request early"))?;
        if written >= self.stats.cancel_write_after.load(Ordering::SeqCst) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        Ok(piece.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for HttpStream {
    fn drop(&mut self) {
        // A stream dropped while its body is still being sent (an error or a cancel) must not end the body cleanly.
        if matches!(self.phase, Phase::Sending { .. }) {
            self.abort.store(true, Ordering::SeqCst);
        }
    }
}

#[derive(Default)]
pub struct Http;

impl SmartSubtransport for Http {
    fn action(&self, url: &str, action: Service) -> Result<Box<dyn SmartSubtransportStream>, Error> {
        let base = url.trim_end_matches('/');
        let (endpoint, post, accept, result_type) = match action {
            Service::UploadPackLs => {
                ("info/refs?service=git-upload-pack", None, "*/*", "application/x-git-upload-pack-advertisement")
            }
            Service::ReceivePackLs => {
                ("info/refs?service=git-receive-pack", None, "*/*", "application/x-git-receive-pack-advertisement")
            }
            Service::UploadPack => (
                "git-upload-pack",
                Some("application/x-git-upload-pack-request"),
                "application/x-git-upload-pack-result",
                "application/x-git-upload-pack-result",
            ),
            Service::ReceivePack => (
                "git-receive-pack",
                Some("application/x-git-receive-pack-request"),
                "application/x-git-receive-pack-result",
                "application/x-git-receive-pack-result",
            ),
        };
        let (agent, authorization, cancel, stats) = with_operation(|operation| {
            (operation.agent(), operation.authorization.clone(), operation.cancel.clone(), operation.stats.clone())
        })
        .map_err(|e| Error::from_str(&e.to_string()))?;
        Ok(Box::new(HttpStream {
            url: format!("{base}/{endpoint}"),
            post,
            accept,
            result_type,
            agent,
            authorization,
            cancel,
            abort: Arc::new(AtomicBool::new(false)),
            stats,
            phase: Phase::Idle,
        }))
    }

    fn close(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Registers the subtransport for `http` and `https` once per process. libgit2's registration is process-wide and not
/// synchronised, so the product does this once at start-up, before any thread uses libgit2.
pub fn register_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: called before the first fetch or push of this process; nothing else registers or unregisters.
        unsafe {
            for scheme in ["http", "https"] {
                git2::transport::register(scheme, |remote| Transport::smart(remote, true, Http)).unwrap();
            }
        }
    });
}
