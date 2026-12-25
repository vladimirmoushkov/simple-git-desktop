//! The connection behind [`Http`]: `ureq`, with a connector of our own between the socket and HTTP. The tunnel through a proxy
//! and TLS are made there, so that `ureq` never hears of a proxy (it would look for one in the environment), a proxy's
//! sign-in is in the request to the proxy and in no other, and a certificate that a person trusted counts as it does for a Git
//! connection ([`judge`]). (The transport for TLS follows `ureq`'s own, MIT or Apache-2.0.)
//!
//! `ureq` follows no redirect here and its error texts are never passed on: they may hold an address.

use super::http::{Headers, Http, Method, Request, Response, Route, Trouble, host_of};
use crate::network_auth::origin_of;
use crate::network_certificates::{Judged, judge};
use crate::network_error::refused;
use crate::network_policy::{percent_decode, proxy::ProxyChoice};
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
    /// By the server's origin.
    ways: Arc<Mutex<HashMap<String, Agent>>>,
    is_over: Arc<AtomicBool>,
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

fn end(ways: &Mutex<HashMap<String, Agent>>, is_over: &AtomicBool) {
    // (under the lock: no new one is made between the two)
    let mut ways = lock(ways);
    is_over.store(true, Ordering::SeqCst);
    for (_, agent) in ways.drain() {
        agent.shutdown();
    }
}

impl Net {
    pub(crate) fn new(git: &Git, cancel: &Cancel) -> Net {
        Net::with_system(git, cancel, None)
    }

    pub(super) fn with_system(git: &Git, cancel: &Cancel, system: Option<System>) -> Net {
        let (alive, ended) = mpsc::channel();
        let (ways, is_over) = (Arc::new(Mutex::default()), Arc::new(AtomicBool::new(false)));
        let (theirs, flag, cancel) = (Arc::clone(&ways), Arc::clone(&is_over), cancel.clone());
        std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = ended.recv_timeout(LOOK) {
                if cancel.is_cancelled() {
                    return end(&theirs, &flag);
                }
            }
        });
        Net { git: git.clone(), provider: ring(), system: Mutex::new(system), ways, is_over, _alive: alive }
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

    fn config(&self, verifier: Arc<dyn ServerCertVerifier>) -> Result<Arc<ClientConfig>, Trouble> {
        let builder = ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|_| final_error("TLS is not available"))?;
        Ok(Arc::new(builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth()))
    }

    fn way(&self, route: &Route, uri: &Uri) -> Result<Agent, Trouble> {
        if let Some(known) = lock(&self.ways).get(&route.origin) {
            return Ok(known.clone());
        }
        let host = bare_host(uri);
        let port = uri.port_u16().unwrap_or(if is_https(uri) { 443 } else { 80 });
        let tls = match is_https(uri) {
            true => Some(self.config(Arc::new(Verifier {
                git: self.git.clone(),
                host,
                port,
                system: self.system()?,
                accepted: Mutex::default(),
            }))?),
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
        let mut ways = lock(&self.ways);
        if self.is_over.load(Ordering::SeqCst) {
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
                Some(self.config(Arc::new(verifier))?)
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

    fn told(&self, url: &str, error: &ureq::Error) -> Trouble {
        if self.is_over.load(Ordering::SeqCst) {
            return Trouble::Cancelled;
        }
        if let Some(refused) = Refused::inside(error) {
            return Trouble::Final(refused.said(url));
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
        });
        for (name, value) in &request.headers {
            built = built.header(name.as_str(), value.as_str());
        }
        let not_sent = || final_error(&format!("a header for {} can't be sent", host_of(request.url)));
        let method = request.method;
        let body = request.body.to_vec();
        let built = built.body(body).map_err(|_| not_sent())?;
        // Looking up a name and connecting can't be interrupted. They go on in a thread of their own, which has nothing but
        // the request: the agent is shut down by then, so that it sends nothing any more.
        let (tell, hear) = mpsc::channel();
        std::thread::spawn(move || {
            let answer = match method {
                Method::Post => agent.run(built),
                Method::Get => agent.run(built.map(|_| ())),
            };
            let _ = tell.send(answer);
        });
        let answer = loop {
            match hear.recv_timeout(LOOK) {
                Ok(answer) => break answer,
                Err(RecvTimeoutError::Timeout) if self.is_over.load(Ordering::SeqCst) => {
                    return Err(Trouble::Cancelled);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Trouble::Lost),
            }
        };
        let answer = answer.map_err(|error| self.told(request.url, &error))?;
        let (head, body) = answer.into_parts();
        let headers: Headers = (head.headers.iter())
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
            .collect();
        let body = body.into_with_config().limit(u64::MAX).reader();
        Ok(Response {
            is_from_elsewhere: false,
            kept_back: None,
            status: head.status.as_u16(),
            headers,
            body: Box::new(Content(body)),
        })
    }

    fn stop(&self) {
        end(&self.ways, &self.is_over);
    }
}

/// The body, with a silent server told as [`ErrorKind::TimedOut`].
struct Content(ureq::BodyReader<'static>);

impl Read for Content {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let kind = |error: Error| if is_silence(&error) { ErrorKind::TimedOut } else { ErrorKind::ConnectionReset };
        self.0.read(to).map_err(|error| match error.kind() {
            ErrorKind::Interrupted => error,
            _ => kind(error).into(),
        })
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
