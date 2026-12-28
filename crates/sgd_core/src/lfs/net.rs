//! The connection behind [`Http`]: `ureq`, with a connector of our own between the socket and HTTP. The tunnel through a proxy
//! and TLS are made there, so that `ureq` never hears of a proxy (it would look for one in the environment), a proxy's
//! sign-in is in the request to the proxy and in no other, and a certificate that a person trusted counts as it does for a Git
//! connection ([`judge`]). (The transport for TLS follows `ureq`'s own, MIT or Apache-2.0.)
//!
//! `ureq` follows no redirect here and its error texts are never passed on: they may hold an address.

use super::http::{Body, Headers, Http, Method, Request, Response, Route, Trouble, host_of};
use crate::network_auth::origin_of;
use crate::network_certificates::{Judged, judge};
use crate::network_error::refused;
use crate::network_policy::{percent_decode, protections::no_common_tls, proxy::ProxyChoice};
use crate::process::git_error;
use crate::{Cancel, Git};
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use ureq::Agent;
use ureq::config::AutoHeaderValue;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, TcpConnector, Transport, TransportAdapter,
};

const LOOK: Duration = Duration::from_millis(50);
const LONGEST_HEAD: usize = 16 * 1024;
/// A body goes from the thread that receives it to the one that stores it in pieces of this size at most. So many wait: a slow
/// disk holds the server up, and the memory it takes does not grow with the file.
const PIECE: usize = 128 * 1024;
const WAITING: usize = 4;

type System = Arc<dyn ServerCertVerifier>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deprecated only for having no post-quantum key exchange; the app has ring and no other provider.
#[allow(deprecated)]
pub(super) fn ring() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The connections of one operation. Its Cancel ends them, also while a server is silent.
pub(crate) struct Net {
    git: Git,
    provider: Arc<CryptoProvider>,
    /// What decides about a certificate that the person did not trust. Made when the first connection needs it.
    system: Mutex<Option<System>>,
    ways: Arc<Ways>,
    /// (the thread that listens for the Cancel ends when this goes)
    _alive: mpsc::Sender<()>,
}

/// Why a connection was not made, for the person. It travels inside the error of the attempt that met it, so no other
/// attempt, before, after or beside it, can be told with this reason.
#[derive(Debug, Clone)]
enum Refused {
    Certificate {
        host: String,
        port: u16,
        der: Vec<u8>,
    },
    Changed(crate::CertificateChanged),
    ProxyCertificate(String),
    /// The proxy's host, its answer, and the ways to sign in that it names.
    Proxy(String, u16, Vec<String>),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the connection was refused")
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// For rustls, which hands it on as it is.
    fn of_tls(self) -> rustls::Error {
        rustls::OtherError(Arc::new(self)).into()
    }

    fn inside(error: &ureq::Error) -> Option<Refused> {
        let of_tls = |error: &rustls::Error| match error {
            rustls::Error::Other(rustls::OtherError(cause)) => cause.downcast_ref().cloned(),
            _ => None,
        };
        match error {
            ureq::Error::Other(cause) => cause.downcast_ref().cloned(),
            ureq::Error::Rustls(error) => of_tls(error),
            ureq::Error::Io(error) => of_tls(error.get_ref()?.downcast_ref()?),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Ways {
    /// By the server's origin.
    agents: Mutex<HashMap<String, Agent>>,
    is_over: AtomicBool,
    /// A test's: closing the connections wakes nobody who reads from one.
    #[cfg(test)]
    is_deaf: AtomicBool,
}

impl Ways {
    fn is_over(&self) -> bool {
        self.is_over.load(Ordering::SeqCst)
    }

    /// Whoever waits for an answer or a body has to look at `is_over`: that closing a connection ends a read of it is not
    /// so on every system.
    fn end(&self) {
        // (under the lock: no new one is made between the two)
        let mut agents = lock(&self.agents);
        self.is_over.store(true, Ordering::SeqCst);
        for (_, agent) in agents.drain() {
            #[cfg(test)]
            if self.is_deaf.load(Ordering::SeqCst) {
                continue;
            }
            agent.shutdown();
        }
    }
}

impl Net {
    pub(crate) fn new(git: &Git, cancel: &Cancel) -> Net {
        Net::with_system(git, cancel, None)
    }

    pub(super) fn with_system(git: &Git, cancel: &Cancel, system: Option<System>) -> Net {
        let (alive, ended) = mpsc::channel();
        let ways: Arc<Ways> = Arc::default();
        let (theirs, cancel) = (Arc::clone(&ways), cancel.clone());
        std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = ended.recv_timeout(LOOK) {
                if cancel.is_cancelled() {
                    return theirs.end();
                }
            }
        });
        Net { git: git.clone(), provider: ring(), system: Mutex::new(system), ways, _alive: alive }
    }

    #[cfg(test)]
    pub(super) fn closing_wakes_nobody(self) -> Net {
        self.ways.is_deaf.store(true, Ordering::SeqCst);
        self
    }

    /// A body whose thread went away after `bytes`, without an end or an error.
    #[cfg(test)]
    pub(super) fn body_without_an_end(&self, bytes: &[u8]) -> Box<dyn Read + Send> {
        let (give, pieces) = mpsc::sync_channel(WAITING);
        give.send(Ok(Piece { buffer: bytes.to_vec(), size: bytes.len() })).unwrap();
        Box::new(Content {
            pieces,
            back: mpsc::channel().0,
            now: Piece::default(),
            at: 0,
            has_ended: false,
            ways: self.ways.clone(),
        })
    }

    fn system(&self) -> Result<System, Trouble> {
        let mut system = lock(&self.system);
        if let Some(system) = &*system {
            return Ok(system.clone());
        }
        let made = rustls_platform_verifier::Verifier::new(self.provider.clone())
            .map_err(|_| final_error("the certificates of this computer could not be read"))?;
        Ok(system.insert(Arc::new(made)).clone())
    }

    /// `least`: the version 1.x of TLS that is the oldest allowed one. (There is none before 1.2 here.)
    fn config(&self, verifier: Arc<dyn ServerCertVerifier>, least: u8) -> Result<Arc<ClientConfig>, Trouble> {
        let versions = if least > 2 { &[&rustls::version::TLS13][..] } else { rustls::DEFAULT_VERSIONS };
        let builder = ClientConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(versions)
            .map_err(|_| final_error("TLS is not available"))?;
        Ok(Arc::new(builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth()))
    }

    fn way(&self, route: &Route, uri: &Uri) -> Result<Agent, Trouble> {
        if let Some(known) = lock(&self.ways.agents).get(&route.origin) {
            return Ok(known.clone());
        }
        let host = bare_host(uri);
        let port = uri.port_u16().unwrap_or(if is_https(uri) { 443 } else { 80 });
        let tls = match is_https(uri) {
            true => {
                let (system, accepted) = (self.system()?, Mutex::default());
                let verifier = Verifier { git: self.git.clone(), host, port, system, accepted };
                let least = route.least_tls.as_ref().map_or(0, |least| least.minor);
                Some(self.config(Arc::new(verifier), least)?)
            }
            false => None,
        };
        let proxy = match &route.proxy {
            ProxyChoice::Direct | ProxyChoice::DirectWithoutRedirect(_) => None,
            ProxyChoice::Url(url) => Some(self.proxy(url)?),
        };
        let resolver = Names(proxy.as_ref().map(|proxy| proxy.uri.clone()));
        let (connect, read) = (self.git.network_connect_timeout(), self.git.network_read_timeout());
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(AutoHeaderValue::Provided(Arc::new("Simple-Git-Desktop".to_string())))
            .accept(AutoHeaderValue::None)
            .accept_encoding(AutoHeaderValue::None)
            .timeout_resolve(Some(connect))
            .timeout_connect(Some(connect))
            .timeout_per_read(Some(read))
            .timeout_per_write(Some(read))
            .timeout_recv_response(Some(read))
            .max_idle_connections(8)
            .max_idle_connections_per_host(8)
            .build();
        let connector = ().chain(TcpConnector::default()).chain(Secure { tls, proxy });
        let agent = Agent::with_parts(config, connector, resolver);
        let mut ways = lock(&self.ways.agents);
        if self.ways.is_over() {
            return Err(Trouble::Cancelled);
        }
        Ok(ways.entry(route.origin.clone()).or_insert(agent).clone())
    }

    fn proxy(&self, url: &str) -> Result<Proxy, Trouble> {
        const NOT_USABLE: &str = "the address of the proxy can't be used";
        let (scheme, rest) = url.split_once("://").ok_or_else(|| final_error(NOT_USABLE))?;
        let (sign_in, place) = rest.rsplit_once('@').map_or((None, rest), |(sign_in, place)| (Some(sign_in), place));
        let uri: Uri = format!("{scheme}://{place}/").parse().map_err(|_| final_error(NOT_USABLE))?;
        let tls = match scheme == "https" {
            true => {
                let verifier = ProxyVerifier { host: place.to_string(), system: self.system()? };
                Some(self.config(Arc::new(verifier), 0)?)
            }
            false => None,
        };
        let authorization = sign_in.map(|sign_in| {
            let (user, password) = sign_in.split_once(':').unwrap_or((sign_in, ""));
            let pair = [percent_decode(user), b":".to_vec(), percent_decode(password)].concat();
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
        });
        Ok(Proxy { uri, place: place.to_string(), tls, authorization })
    }

    fn told(&self, route: &Route, url: &str, error: &ureq::Error) -> Trouble {
        if self.ways.is_over() {
            return Trouble::Cancelled;
        }
        if let Some(refused) = Refused::inside(error) {
            return Trouble::Final(refused.said(url));
        }
        if is_for_want_of_a_version(error) {
            return final_error(&format!(
                "no secure connection to {} could be made. {}",
                host_of(url),
                no_common_tls(route.least_tls.as_ref())
            ));
        }
        match error {
            ureq::Error::Timeout(_) => Trouble::Silent,
            ureq::Error::Io(error) if is_silence(error) => Trouble::Silent,
            ureq::Error::Io(_) | ureq::Error::Protocol(_) | ureq::Error::ConnectionFailed => Trouble::Lost,
            ureq::Error::HostNotFound => final_error(&format!("{} was not found", host_of(url))),
            ureq::Error::Rustls(_) | ureq::Error::Tls(_) => {
                final_error(&format!("no secure connection to {} could be made", host_of(url)))
            }
            _ => final_error(&format!("{} could not be asked", host_of(url))),
        }
    }
}

/// The server has no version of TLS that is allowed here: it says so, or it answers with an older one.
fn is_for_want_of_a_version(error: &ureq::Error) -> bool {
    use rustls::{AlertDescription, Error, PeerIncompatible};
    let error = match error {
        ureq::Error::Io(error) => error.get_ref().and_then(|cause| cause.downcast_ref::<Error>()),
        ureq::Error::Rustls(error) => Some(error),
        _ => None,
    };
    matches!(
        error,
        Some(
            Error::AlertReceived(AlertDescription::ProtocolVersion)
                | Error::PeerIncompatible(
                    PeerIncompatible::ServerDoesNotSupportTls12Or13
                        | PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig
                )
        )
    )
}

impl Refused {
    fn said(self, url: &str) -> anyhow::Error {
        let server = host_of(url);
        let (proxy, status, asks) = match self {
            Refused::Certificate { host, port, der } => return Git::untrusted_certificate_error(&host, port, &der),
            Refused::Changed(changed) => return changed.into(),
            Refused::ProxyCertificate(proxy) => {
                return refused(
                    "proxy",
                    format!(
                        "The certificate of the proxy {proxy} is not trusted by this computer, so {server} was not contacted. A \
                         certificate that you trusted for a server does not count for a proxy: add its authority to the system."
                    ),
                );
            }
            Refused::Proxy(proxy, status, asks) => (proxy, status, asks),
        };
        let has = |scheme: &str| asks.iter().any(|known| known.eq_ignore_ascii_case(scheme));
        let text = match status {
            407 if !has("Basic") && ["NTLM", "Negotiate", "Kerberos"].into_iter().any(has) => format!(
                "The proxy {proxy} asks for a Windows or Kerberos sign-in, which Simple Git Desktop does not have for large \
                 files. {server} was not contacted. Use a proxy that takes a user name and password."
            ),
            407 => format!(
                "The proxy {proxy} asks for a user name and password, or did not accept those in its address (HTTP 407). {server} \
                 was not contacted. Correct them in the setting of the proxy."
            ),
            _ => format!(
                "The proxy {proxy} made no connection to {server} (HTTP {status}). For large files a proxy has to allow CONNECT, \
                 also for addresses with http."
            ),
        };
        refused("proxy", text)
    }
}

fn final_error(what: &str) -> Trouble {
    Trouble::Final(git_error(format!("fatal: Git LFS: {what}."), 128))
}

fn is_silence(error: &Error) -> bool {
    let theirs = error.get_ref().and_then(|cause| cause.downcast_ref::<ureq::Error>());
    matches!(theirs, Some(ureq::Error::Timeout(_)))
        || matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

fn is_https(uri: &Uri) -> bool {
    uri.scheme_str() == Some("https")
}

/// Without the brackets of an IPv6 address.
fn bare_host(uri: &Uri) -> String {
    uri.host().unwrap_or_default().trim_matches(['[', ']']).to_string()
}

/// `url` with the characters that an address on the wire can't have written as `%xx`, as git-lfs sends them. None: it has a
/// sign-in in it, or is no address.
pub(super) fn on_the_wire(origin: &str, url: &str) -> Option<Uri> {
    let mut text = String::with_capacity(url.len());
    for byte in url.bytes() {
        match byte {
            b'!'..=b'~' if !b"\"<>\\^`{|}".contains(&byte) => text.push(byte.into()),
            _ => text.push_str(&format!("%{byte:02X}")),
        }
    }
    let uri: Uri = text.parse().ok()?;
    // (what is not ASCII in a host's name is no name on the wire: `%` in it is refused)
    let authority = uri.authority()?.as_str();
    // (ureq connects by its own reading: it has to be the server that was checked, whose settings and proxy these are)
    let is_the_one = origin_of(&format!("{}://{authority}/", uri.scheme_str()?)).as_deref() == Some(origin);
    (is_the_one && !authority.contains(['@', '%'])).then_some(uri)
}

impl Http for Net {
    fn send(&self, route: &Route, request: &Request<'_>) -> Result<Response, Trouble> {
        debug_assert_eq!(origin_of(request.url).as_ref(), Some(&route.origin));
        let uri = on_the_wire(&route.origin, request.url)
            .ok_or_else(|| final_error(&format!("the address at {} can't be used", host_of(request.url))))?;
        let agent = self.way(route, &uri)?;
        let mut built = ureq::http::Request::builder().uri(uri).method(match request.method {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
        });
        for (name, value) in &request.headers {
            built = built.header(name.as_str(), value.as_str());
        }
        let not_sent = || final_error(&format!("a header for {} can't be sent", host_of(request.url)));
        let method = request.method;
        let built = built.body(()).map_err(|_| not_sent())?;
        // (one that can't be opened has said so to whoever wants to send it)
        let content = match request.body {
            Body::Text(text) => Sends::Text(text.to_vec()),
            Body::Content(open) => Sends::Content(open().map_err(|_| Trouble::Lost)?),
        };
        // Looking up a name and connecting can't be interrupted. They go on in a thread of their own, which has nothing but
        // the request: the agent is shut down by then, so that it sends nothing any more. The same thread reads the body, as a
        // read can't be interrupted on every system either. It ends when nobody takes the next piece; under a silent server
        // that is when the server has been silent for too long.
        let (tell, hear) = mpsc::channel();
        std::thread::spawn(move || {
            let answer = match content {
                Sends::Text(_) if method == Method::Get => agent.run(built),
                Sends::Text(text) => agent.run(built.map(|()| text)),
                Sends::Content(content) => agent.run(built.map(|()| ureq::SendBody::from_owned_reader(content))),
            };
            let (answer, body) = match answer {
                Ok(answer) => {
                    let (head, body) = answer.into_parts();
                    let (give, pieces) = mpsc::sync_channel(WAITING);
                    let (back, used) = mpsc::channel();
                    (Ok((head, pieces, back)), Some((body, give, used)))
                }
                Err(error) => (Err(error), None),
            };
            if tell.send(answer).is_ok()
                && let Some((body, give, used)) = body
            {
                hand_over(body.into_with_config().limit(u64::MAX).reader(), &give, &used);
            }
        });
        let answer = loop {
            match hear.recv_timeout(LOOK) {
                Ok(answer) => break answer,
                Err(RecvTimeoutError::Timeout) if self.ways.is_over() => {
                    return Err(Trouble::Cancelled);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Trouble::Lost),
            }
        };
        let answer = answer.map_err(|error| self.told(route, request.url, &error))?;
        let (head, pieces, back) = answer;
        let headers: Headers = (head.headers.iter())
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
            .collect();
        Ok(Response {
            is_from_elsewhere: false,
            kept_back: None,
            status: head.status.as_u16(),
            headers,
            body: Box::new(Content {
                pieces,
                back,
                now: Piece::default(),
                at: 0,
                has_ended: false,
                ways: Arc::clone(&self.ways),
            }),
        })
    }

    fn stop(&self) {
        self.ways.end();
    }
}

/// What a request takes with it to the thread that sends it.
enum Sends {
    Text(Vec<u8>),
    Content(Box<dyn Read + Send>),
}

/// Some bytes of a body, at the start of a buffer. None are the end of the body.
#[derive(Default)]
struct Piece {
    buffer: Vec<u8>,
    size: usize,
}

/// Reads the whole body and gives its pieces on, each as soon as it is there. `used`: buffers to be filled again.
fn hand_over(
    mut body: ureq::BodyReader<'static>,
    give: &mpsc::SyncSender<std::io::Result<Piece>>,
    used: &mpsc::Receiver<Vec<u8>>,
) {
    loop {
        let mut buffer = used.try_recv().unwrap_or_else(|_| vec![0; PIECE]);
        let piece = match body.read(&mut buffer) {
            // (the connection is free for the next request before the end is told)
            Ok(0) => {
                drop(body);
                let _ = give.send(Ok(Piece::default()));
                return;
            }
            Ok(size) => Ok(Piece { buffer, size }),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if is_silence(&error) => Err(ErrorKind::TimedOut.into()),
            Err(_) => Err(ErrorKind::ConnectionReset.into()),
        };
        let is_last = piece.is_err();
        if give.send(piece).is_err() || is_last {
            return;
        }
    }
}

/// The body, with a silent server told as [`ErrorKind::TimedOut`]. When the operation is over, or the thread that reads went
/// away without the end or an error, that is a lost connection and never the end of the body.
struct Content {
    pieces: mpsc::Receiver<std::io::Result<Piece>>,
    back: mpsc::Sender<Vec<u8>>,
    now: Piece,
    /// How much of `now` is read.
    at: usize,
    /// The end was told, and stays the answer.
    has_ended: bool,
    ways: Arc<Ways>,
}

impl Read for Content {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if to.is_empty() || self.has_ended {
            return Ok(0);
        }
        while self.at == self.now.size {
            let used = std::mem::take(&mut self.now).buffer;
            self.at = 0;
            if !used.is_empty() {
                let _ = self.back.send(used);
            }
            match self.pieces.recv_timeout(LOOK) {
                Ok(piece) => self.now = piece?,
                Err(RecvTimeoutError::Timeout) if !self.ways.is_over() => continue,
                Err(_) => return Err(ErrorKind::ConnectionReset.into()),
            }
            if self.now.size == 0 {
                self.has_ended = true;
                return Ok(0);
            }
        }
        let some = to.len().min(self.now.size - self.at);
        to[..some].copy_from_slice(&self.now.buffer[self.at..self.at + some]);
        self.at += some;
        Ok(some)
    }
}

/// Looks for the proxy's name where there is a proxy: the server's is the proxy's business.
#[derive(Debug)]
struct Names(Option<Uri>);

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        DefaultResolver::default().resolve(self.0.as_ref().unwrap_or(uri), config, timeout)
    }
}

struct Proxy {
    uri: Uri,
    /// Host and port.
    place: String,
    tls: Option<Arc<ClientConfig>>,
    authorization: Option<String>,
}

/// What comes between the socket and HTTP.
struct Secure {
    /// None for http.
    tls: Option<Arc<ClientConfig>>,
    proxy: Option<Proxy>,
}

impl std::fmt::Debug for Secure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // (nothing of the proxy: it may have a sign-in)
        f.write_str("Secure")
    }
}

impl<In: Transport> Connector<In> for Secure {
    type Out = Box<dyn Transport>;

    fn connect(&self, details: &ConnectionDetails, socket: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(socket) = socket else { return Ok(None) };
        let mut way: Box<dyn Transport> = Box::new(socket);
        if let Some(proxy) = &self.proxy {
            if let Some(tls) = &proxy.tls {
                way = Box::new(Tls::begin(tls, &bare_host(&proxy.uri), way, details)?);
            }
            way = tunnel(proxy, way, details)?;
        }
        if let Some(tls) = &self.tls {
            way = Box::new(Tls::begin(tls, &bare_host(details.uri), way, details)?);
        }
        Ok(Some(way))
    }
}

/// Asks the proxy for a connection to the server. (Where Git sends the proxy a request for an http address as it is, this
/// asks for a connection as well.)
fn tunnel(
    proxy: &Proxy,
    way: Box<dyn Transport>,
    details: &ConnectionDetails,
) -> Result<Box<dyn Transport>, ureq::Error> {
    let port = details.uri.port_u16().unwrap_or(if is_https(details.uri) { 443 } else { 80 });
    let server = format!("{}:{port}", details.uri.host().unwrap_or_default());
    let mut way = TransportAdapter::new(way, details.current_time.clone());
    way.set_timeout(details.timeout);
    let mut ask = format!("CONNECT {server} HTTP/1.1\r\nHost: {server}\r\n");
    if let Some(authorization) = &proxy.authorization {
        ask += &format!("Proxy-Authorization: {authorization}\r\n");
    }
    way.write_all(format!("{ask}\r\n").as_bytes())?;
    // (byte by byte out of a buffer: what comes after the head is the server's)
    let (mut head, mut byte) = (Vec::new(), [0u8]);
    while !head.ends_with(b"\r\n\r\n") {
        if way.read(&mut byte)? == 0 || head.len() >= LONGEST_HEAD {
            return Err(ureq::Error::ConnectionFailed);
        }
        head.push(byte[0]);
    }
    let (status, asks) = answer_of(&head);
    if (200..300).contains(&status) {
        return Ok(way.into_inner());
    }
    Err(ureq::Error::Other(Box::new(Refused::Proxy(proxy.place.clone(), status, asks))))
}

/// The status of a proxy's answer (0: there is none) and the names of the ways to sign in.
fn answer_of(head: &[u8]) -> (u16, Vec<String>) {
    let mut lines = head.split(|byte| *byte == b'\n').filter_map(|line| std::str::from_utf8(line).ok());
    let first = lines.next().unwrap_or_default();
    let status = first.starts_with("HTTP/1.").then(|| first.split_whitespace().nth(1)?.parse().ok()).flatten();
    let asks = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("proxy-authenticate"))
        .filter_map(|(_, value)| value.split_whitespace().next())
        .map(|scheme| scheme.trim_end_matches(',').to_string());
    (status.unwrap_or(0), asks.collect())
}

struct Tls {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl std::fmt::Debug for Tls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tls")
    }
}

impl Tls {
    fn begin(
        config: &Arc<ClientConfig>,
        host: &str,
        way: Box<dyn Transport>,
        details: &ConnectionDetails,
    ) -> Result<Tls, ureq::Error> {
        let name = ServerName::try_from(host.to_string()).map_err(|_| ureq::Error::Tls("no name for a certificate"))?;
        let mut conn = ClientConnection::new(config.clone(), name)?;
        let mut sock = TransportAdapter::new(way, details.current_time.clone());
        sock.set_timeout(details.timeout);
        conn.complete_io(&mut sock)?;
        let config = details.config;
        let buffers = LazyBuffers::new(config.input_buffer_size(), config.output_buffer_size());
        Ok(Tls { buffers, stream: StreamOwned { conn, sock } })
    }
}

impl Transport for Tls {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.sock.set_timeout(timeout);
        Ok(self.stream.write_all(&self.buffers.output()[..amount])?)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.sock.set_timeout(timeout);
        let amount = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.sock.get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// Judges the certificate of one server as our Git connections do.
#[derive(Debug)]
struct Verifier {
    git: Git,
    host: String,
    port: u16,
    system: System,
    accepted: Mutex<Option<Vec<u8>>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        between: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let judged = judge(self.git.network(), &mut lock(&self.accepted), &self.host, self.port, certificate);
        match judged {
            Ok(Judged::Trusted) => Ok(ServerCertVerified::assertion()),
            Ok(Judged::AskTheSystem) => {
                self.system.verify_server_cert(certificate, between, name, ocsp, now).map_err(|_| {
                    let (host, der) = (self.host.clone(), certificate.to_vec());
                    Refused::Certificate { host, port: self.port, der }.of_tls()
                })
            }
            Err(changed) => Err(Refused::Changed(changed).of_tls()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, certificate, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, certificate, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// The system alone decides about a proxy: what a person trusted was a server.
#[derive(Debug)]
struct ProxyVerifier {
    host: String,
    system: System,
}

impl ServerCertVerifier for ProxyVerifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        between: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.system
            .verify_server_cert(certificate, between, name, ocsp, now)
            .map_err(|_| Refused::ProxyCertificate(self.host.clone()).of_tls())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, certificate, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, certificate, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}
