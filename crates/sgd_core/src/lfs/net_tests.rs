//! The connection for large files against servers and proxies on 127.0.0.1, with certificates made here. What a server or a
//! proxy was sent is written down, so that a test sees what went nowhere as well.

use super::endpoint::Endpoint;
use super::http::*;
use super::net::Net;
use crate::network_auth::{CredentialStore, StoredCredential, origin_of};
use crate::network_policy::proxy::ProxyChoice;
use crate::{Cancel, Git};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROXY_PASSWORD: &str = "not-a-real-proxy-password";
/// `ann` and that password, as Basic has them.
const PROXY_PAIR: &str = "YW5uOm5vdC1hLXJlYWwtcHJveHktcGFzc3dvcmQ=";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-net-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        git2::Repository::init_bare(&folder).unwrap();
        Folder(folder)
    }

    /// A certificate for `localhost` and 127.0.0.1 that nobody vouches for. Made as `tests/native_transport/harness.rs` makes
    /// its own: by the `openssl` on the search path, with a file of settings and options that LibreSSL takes too. None: there
    /// is no such program, and this is not the run that has to have one.
    fn certificate(&self, name: &str) -> Option<(Vec<u8>, Arc<ServerConfig>)> {
        self.certificate_with(name, rustls::DEFAULT_VERSIONS)
    }

    /// The server speaks these versions of TLS.
    fn certificate_with(
        &self,
        name: &str,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> Option<(Vec<u8>, Arc<ServerConfig>)> {
        let program = openssl()?;
        let at = |end: &str| self.0.join(format!("{name}.{end}")).to_str().unwrap().to_string();
        let openssl = |arguments: &[&str]| {
            let output = Command::new(&program).args(arguments).output().expect("openssl");
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        };
        let (key, cert, key_der, cert_der, settings) = (at("key"), at("pem"), at("key.der"), at("der"), at("cnf"));
        let text = "[req]\ndistinguished_name=name\nx509_extensions=server\n[name]\n[server]\n\
                    subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\n\
                    extendedKeyUsage=serverAuth\n";
        std::fs::write(&settings, text).unwrap();
        openssl(&[
            "req",
            "-config",
            &settings,
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=localhost",
            "-keyout",
            &key,
            "-out",
            &cert,
        ]);
        openssl(&["pkcs8", "-topk8", "-nocrypt", "-in", &key, "-outform", "DER", "-out", &key_der]);
        openssl(&["x509", "-in", &cert, "-outform", "DER", "-out", &cert_der]);
        let der = std::fs::read(cert_der).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(std::fs::read(key_der).unwrap()));
        let config = ServerConfig::builder_with_provider(super::net::ring())
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(der.clone())], key)
            .unwrap();
        Some((der, Arc::new(config)))
    }
}

/// Where the network tests are on, as on GitHub, the program has to be there. Elsewhere its absence is said.
fn openssl() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::env::split_paths(&path).flat_map(|at| [at.join("openssl.exe"), at.join("openssl")]);
    let found = places.find(|at| at.is_file());
    if found.is_none() {
        let is_on = std::env::var("SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS").is_ok_and(|value| value == "1");
        assert!(!is_on, "openssl is needed to make a test certificate");
        let name = std::thread::current().name().unwrap_or("?").to_string();
        let _ = std::io::stderr().write_all(format!("NOT RUN: sgd_core::{name} (there is no openssl)\n").as_bytes());
    }
    found
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Heads = Arc<Mutex<Vec<String>>>;

struct Peer {
    port: u16,
    heads: Heads,
}

impl Peer {
    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

fn head_of(stream: &mut dyn Stream) -> Option<String> {
    let (mut head, mut byte) = (Vec::new(), [0u8]);
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    // (a connection that is closed with something unread in it may lose the answer)
    let length = head.lines().filter_map(|line| line.split_once(':'));
    let length = length.filter(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let length = length.filter_map(|(_, value)| value.trim().parse::<usize>().ok()).next().unwrap_or(0);
    stream.read_exact(&mut vec![0; length]).ok()?;
    Some(head)
}

/// Listens; each connection is wrapped in TLS with the next of `tls` (the last one stays) and given to `serve`.
fn peer(
    tls: Vec<Arc<ServerConfig>>,
    serve: impl Fn(String, Box<dyn Stream>, TcpStream) + Send + Sync + 'static,
) -> Peer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads: Heads = Arc::default();
    let (kept, serve) = (heads.clone(), Arc::new(serve));
    std::thread::spawn(move || {
        for (at, socket) in listener.incoming().flatten().enumerate() {
            let config = tls.get(at).or(tls.last()).cloned();
            let (kept, serve) = (kept.clone(), serve.clone());
            std::thread::spawn(move || {
                let raw = socket.try_clone().unwrap();
                let mut stream: Box<dyn Stream> = match config {
                    Some(config) => Box::new(StreamOwned::new(ServerConnection::new(config).unwrap(), socket)),
                    None => Box::new(socket),
                };
                if let Some(head) = head_of(&mut stream) {
                    kept.lock().unwrap().push(head.clone());
                    serve(head, stream, raw);
                }
            });
        }
    });
    Peer { port, heads }
}

/// Gives each request the same answer and ends the connection.
fn server(tls: Vec<Arc<ServerConfig>>, status: &str, headers: &str) -> Peer {
    let answer = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 2\r\nConnection: close\r\n\r\nok");
    peer(tls, move |_, mut stream, _| {
        let _ = stream.write_all(answer.as_bytes());
        let _ = stream.flush();
    })
}

/// A proxy that connects to 127.0.0.1 at the port it is asked for, whatever the name.
fn proxy() -> Peer {
    proxy_with(b"", 0)
}

/// For `through_a_proxy_only_the_server_answers`.
fn proxy_with(more: &'static [u8], late: u64) -> Peer {
    peer(vec![], move |head, mut stream, raw| {
        let place = head.split_whitespace().nth(1).unwrap().to_string();
        let port = place.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
        let mut there = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let answer: &[u8] = b"HTTP/1.1 200 OK\r\n\r\n";
        if late == 0 {
            stream.write_all(&[answer, more].concat()).unwrap();
        } else {
            stream.write_all(answer).unwrap();
            std::thread::sleep(Duration::from_millis(late));
            stream.write_all(more).unwrap();
        }
        let mut from = there.try_clone().unwrap();
        let mut back = raw.try_clone().unwrap();
        std::thread::spawn(move || std::io::copy(&mut from, &mut back));
        let mut raw = raw;
        let _ = std::io::copy(&mut raw, &mut there);
    })
}

#[derive(Debug)]
struct Empty;

impl CredentialStore for Empty {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }
}

/// (the variables of this process count for nothing: the ones for a proxy are empty here)
fn git(home: &Path) -> Git {
    let mut variables = vec![
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    for name in ["http_proxy", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY"] {
        variables.push((name.to_string(), String::new()));
    }
    let git = Git::native(variables);
    git.set_credential_store(Arc::new(Empty));
    git.set_network_timeouts(Duration::from_secs(20), Duration::from_secs(20));
    git
}

fn get(net: &Net, url: &str, proxy: ProxyChoice) -> Result<(u16, String), Trouble> {
    let route = Route { origin: origin_of(url).unwrap(), proxy, least_tls: None };
    let mut response =
        net.send(&route, &Request { method: Method::Get, url, headers: vec![], body: Body::Text(&[]) })?;
    let mut text = String::new();
    response.body.read_to_string(&mut text).unwrap();
    Ok((response.status, text))
}

fn error_of(answer: Result<(u16, String), Trouble>) -> anyhow::Error {
    match answer {
        Err(Trouble::Final(error)) => error,
        other => panic!("{other:?}"),
    }
}

/// Where the person allows only TLS 1.3, a server that has 1.2 is asked nothing, and the message names the setting.
#[test]
fn an_older_tls_that_is_not_allowed_is_not_used() {
    use crate::network_policy::protections::LeastTls;
    let folder = Folder::new("least-tls");
    let git = git(&folder.0);
    for (version, limits) in [
        (&rustls::version::TLS12, [(0, true), (2, true), (3, false)]),
        (&rustls::version::TLS13, [(0, true), (2, true), (3, true)]),
    ] {
        let Some((der, tls)) = folder.certificate_with("one", &[version]) else { return };
        for (minor, goes) in limits {
            let here = server(vec![tls.clone()], "200 OK", "");
            git.trust_certificate("localhost", here.port, &der);
            let url = format!("https://localhost:{}/a", here.port);
            let least_tls = Some(LeastTls { setting: "http.sslVersion".to_string(), minor });
            let route = Route { origin: origin_of(&url).unwrap(), proxy: ProxyChoice::Direct, least_tls };
            let request = Request { method: Method::Get, url: &url, headers: vec![], body: Body::Text(&[]) };
            let answer =
                Net::new(&git, &Cancel::new()).send(&route, &request).map(|answer| (answer.status, String::new()));
            assert_eq!(answer.is_ok(), goes, "{version:?}, 1.{minor}");
            assert_eq!(here.heads().len(), usize::from(goes));
            if !goes {
                let said = format!("{:#}", error_of(answer));
                assert!(said.contains("http.sslVersion allows no version of TLS before 1.3"), "{said}");
            }
        }
    }
}

/// A server that has only versions before 1.2 says so with an alert, or answers in its own version. No setting is
/// named then.
#[test]
fn a_server_with_an_older_tls_only_is_named_as_such() {
    let folder = Folder::new("older-tls");
    let git = git(&folder.0);
    // (a fatal alert of the kind `protocol_version`; a `ServerHello` of TLS 1.1 with a random number of zeros)
    let hello = [&[22, 3, 2, 0, 42, 2, 0, 0, 38, 3, 2][..], &[0; 32], &[0, 0xc0, 0x13, 0]].concat();
    for answer in [vec![21, 3, 1, 0, 2, 2, 70], hello] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("https://localhost:{}/a", listener.local_addr().unwrap().port());
        let asked = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut head = [0; 5];
            client.read_exact(&mut head).unwrap();
            let mut hello = vec![0; usize::from(u16::from_be_bytes([head[3], head[4]]))];
            client.read_exact(&mut hello).unwrap();
            client.write_all(&answer).unwrap();
            let _ = client.read_to_end(&mut Vec::new());
        });
        let said = format!("{:#}", error_of(get(&Net::new(&git, &Cancel::new()), &url, ProxyChoice::Direct)));
        assert!(said.contains("no version of TLS in common: Simple Git Desktop takes 1.2 and later"), "{said}");
        asked.join().unwrap();
    }
}

/// Another port, another name of the same computer, and another certificate are another matter.
#[test]
fn a_trusted_certificate_counts_for_its_host_and_port_only() {
    let folder = Folder::new("trusted");
    let git = git(&folder.0);
    let Some((der, tls)) = folder.certificate("one") else { return };
    let (here, there) = (server(vec![tls.clone()], "200 OK", ""), server(vec![tls], "200 OK", ""));
    let url = format!("https://localhost:{}/a", here.port);
    let error = error_of(get(&Net::new(&git, &Cancel::new()), &url, ProxyChoice::Direct));
    let refused = crate::untrusted_certificate(&error).expect("one for the person to look at");
    assert_eq!((refused.host.as_str(), refused.port, &refused.der), ("localhost", here.port, &der));
    assert!(here.heads().is_empty(), "nothing was asked");

    git.trust_certificate("localhost", here.port, &der);
    let net = Net::new(&git, &Cancel::new());
    assert_eq!(get(&net, &url, ProxyChoice::Direct).unwrap(), (200, "ok".to_string()));
    for (url, port) in [
        (format!("https://localhost:{}/a", there.port), there.port),
        (format!("https://127.0.0.1:{}/a", here.port), here.port),
    ] {
        let error = error_of(get(&net, &url, ProxyChoice::Direct));
        assert_eq!(crate::untrusted_certificate(&error).map(|refused| refused.port), Some(port), "{url}: {error:#}");
    }
    assert_eq!((here.heads().len(), there.heads().len()), (1, 0));
}

#[test]
fn another_certificate_in_the_same_operation_is_refused() {
    let folder = Folder::new("changed");
    let git = git(&folder.0);
    let (Some((first, one)), Some((second, two))) = (folder.certificate("one"), folder.certificate("two")) else {
        return;
    };
    let here = server(vec![one, two], "200 OK", "");
    git.trust_certificate("localhost", here.port, &first);
    let net = Net::new(&git, &Cancel::new());
    let url = format!("https://localhost:{}/a", here.port);
    assert!(get(&net, &url, ProxyChoice::Direct).is_ok());
    // (the second one is trusted as well by now: it is the change that counts)
    git.trust_certificate("localhost", here.port, &second);
    let error = error_of(get(&net, &url, ProxyChoice::Direct));
    assert!(crate::certificate_changed(&error).is_some(), "{error:#}");
    assert_eq!(here.heads().len(), 1);
}

#[test]
fn a_certificate_trusted_for_a_server_does_not_count_for_a_proxy() {
    let folder = Folder::new("proxy-tls");
    let git = git(&folder.0);
    let Some((der, tls)) = folder.certificate("one") else { return };
    let between = server(vec![tls], "200 OK", "");
    let there = server(vec![], "200 OK", "");
    git.trust_certificate("localhost", between.port, &der);
    let choice = ProxyChoice::Url(format!("https://ann:{PROXY_PASSWORD}@localhost:{}", between.port));
    let url = format!("http://server.test:{}/a", there.port);
    let error = error_of(get(&Net::new(&git, &Cancel::new()), &url, choice));
    let said = format!("{error:#}");
    assert!(said.contains(&format!("proxy localhost:{}", between.port)) && !said.contains(PROXY_PASSWORD), "{said}");
    assert!(crate::untrusted_certificate(&error).is_none(), "there is nothing to trust in the dialog");
    assert!(between.heads().is_empty() && there.heads().is_empty());
}

fn endpoint(url: String) -> Endpoint {
    Endpoint { origin: origin_of(&url).unwrap(), url, user_info: None, asked_by_repository: false, ssh: None }
}

fn batch(git: &Git, folder: &Path, endpoint: &Endpoint, net: &Net) -> Result<Vec<u8>, String> {
    let file = folder.join("config");
    let config = || Ok(git2::Config::open(&file)?);
    let client = Client::new(git, &config, "origin", endpoint, net).map_err(|error| format!("{error:#}"))?;
    client.batch("{}").map_err(|failed| match failed {
        NoBatch::Failed(failed) => format!("{:#}", failed.error),
        NoBatch::Trouble(Trouble::Final(error)) => format!("{error:#}"),
        NoBatch::Trouble(other) => format!("{other:?}"),
    })
}

#[test]
fn a_redirect_from_https_to_http_is_refused_before_it_is_followed() {
    let folder = Folder::new("downgrade");
    let git = git(&folder.0);
    let Some((der, tls)) = folder.certificate("one") else { return };
    let there = server(vec![], "200 OK", "");
    let here = server(vec![tls], "307 Temporary Redirect", &format!("Location: http://127.0.0.1:{}/b\r\n", there.port));
    git.trust_certificate("localhost", here.port, &der);
    let endpoint = endpoint(format!("https://localhost:{}/r.git/info/lfs", here.port));
    let said = batch(&git, &folder.0, &endpoint, &Net::new(&git, &Cancel::new())).unwrap_err();
    assert!(said.contains("without encryption"), "{said}");
    assert_eq!((here.heads().len(), there.heads().len()), (1, 0));
}

/// The first server is reached through a proxy with a sign-in, the one it leads to is not.
#[test]
fn the_sign_in_of_a_proxy_goes_to_that_proxy_only() {
    let folder = Folder::new("proxy-sign-in");
    let git = git(&folder.0);
    let between = proxy();
    let there = server(vec![], "200 OK", "Content-Type: application/vnd.git-lfs+json\r\n");
    let here = server(vec![], "307 Temporary Redirect", &format!("Location: http://127.0.0.1:{}/b\r\n", there.port));
    let mut config = git2::Config::open(&folder.0.join("config")).unwrap();
    let of_the_first = format!("http.http://server.test:{}/.proxy", here.port);
    config.set_str(&of_the_first, &format!("http://ann:{PROXY_PASSWORD}@127.0.0.1:{}", between.port)).unwrap();
    let endpoint = endpoint(format!("http://server.test:{}/r.git/info/lfs", here.port));
    batch(&git, &folder.0, &endpoint, &Net::new(&git, &Cancel::new())).unwrap();
    let (asked, first, second) = (between.heads(), here.heads(), there.heads());
    assert_eq!((asked.len(), first.len(), second.len()), (1, 1, 1));
    assert!(asked[0].starts_with(&format!("CONNECT server.test:{} ", here.port)) && asked[0].contains(PROXY_PAIR));
    for head in first.iter().chain(&second) {
        assert!(!head.contains(PROXY_PAIR) && !head.to_lowercase().contains("proxy-"), "{head}");
    }
}

/// Behind a proxy an answer is the server's, or the connection is lost.
#[test]
fn through_a_proxy_only_the_server_answers() {
    let folder = Folder::new("proxy-answers");
    let git = git(&folder.0);
    let Some((der, tls)) = folder.certificate("one") else { return };
    let here = server(vec![tls], "200 OK", "Content-Type: application/vnd.git-lfs+json\r\n");
    git.trust_certificate("localhost", here.port, &der);
    let address = format!("https://localhost:{}/a", here.port);
    let through = |proxy: &Peer| {
        get(&Net::new(&git, &Cancel::new()), &address, ProxyChoice::Url(format!("http://127.0.0.1:{}", proxy.port)))
    };
    for late in [0, 60] {
        let more = b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.git-lfs+json\r\nContent-Length: 2\r\n\r\n{}";
        let between = proxy_with(more, late);
        let answer = through(&between);
        assert!(matches!(answer, Err(Trouble::Lost)), "{late} ms: {answer:?}");
        assert_eq!((between.heads().len(), here.heads().len()), (1, 0));
    }
    assert!(through(&proxy()).is_ok());
    assert_eq!(here.heads().len(), 1);
}

#[test]
fn a_proxy_that_refuses_is_named_without_its_sign_in() {
    let folder = Folder::new("proxy-refuses");
    let git = git(&folder.0);
    for (status, headers, words) in [
        ("407 No", "Proxy-Authenticate: NTLM\r\nProxy-Authenticate: Negotiate\r\n", "Windows or Kerberos"),
        ("407 No", "Proxy-Authenticate: Basic realm=\"x\"\r\n", "user name and password"),
        ("403 No", "", "CONNECT"),
    ] {
        let between = server(vec![], status, headers);
        let choice = ProxyChoice::Url(format!("http://ann:{PROXY_PASSWORD}@127.0.0.1:{}", between.port));
        let error = error_of(get(&Net::new(&git, &Cancel::new()), "https://server.test/a?token=abc", choice));
        let said = format!("{error:#} {error:?}");
        assert!(said.contains(words) && said.contains(&format!("127.0.0.1:{}", between.port)), "{said}");
        assert!(![PROXY_PASSWORD, PROXY_PAIR, "ann", "token"].iter().any(|secret| said.contains(secret)), "{said}");
        assert!(crate::network_refused(&error).is_some());
    }
}

/// Each request is told why its own connection was not made: not what an earlier one met, nor one beside it.
#[test]
fn a_refusal_of_a_proxy_is_told_to_the_request_that_met_it_and_to_no_other() {
    let folder = Folder::new("own-word");
    let git = git(&folder.0);
    // (the first is turned away, the second hears nothing before the connection ends)
    let count = std::sync::atomic::AtomicUsize::new(0);
    let between = peer(vec![], move |_, mut stream, _| {
        if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            stream.write_all(b"HTTP/1.1 503 No\r\n\r\n").unwrap();
        }
    });
    let choice = |port: u16| ProxyChoice::Url(format!("http://127.0.0.1:{port}"));
    let net = Net::new(&git, &Cancel::new());
    let said = format!("{:#}", error_of(get(&net, "http://server.test/a", choice(between.port))));
    assert!(said.contains("HTTP 503"), "{said}");
    let second = get(&net, "http://server.test/a", choice(between.port));
    assert!(matches!(second, Err(Trouble::Lost)), "{second:?}");

    // Two at the same time: the proxy waits for both and then answers each in its own way.
    let both = std::sync::Barrier::new(2);
    let count = std::sync::atomic::AtomicUsize::new(0);
    let between = peer(vec![], move |_, mut stream, _| {
        let at = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        both.wait();
        let answer = if at.is_multiple_of(2) { "HTTP/1.1 503 No\r\n\r\n" } else { "HTTP/1.1 502 No\r\n\r\n" };
        stream.write_all(answer.as_bytes()).unwrap();
    });
    for _ in 0..30 {
        let ask = || format!("{:#}", error_of(get(&net, "http://other.test/a", choice(between.port))));
        let told = std::thread::scope(|scope| {
            let (one, two) = (scope.spawn(ask), scope.spawn(ask));
            [one.join().unwrap(), two.join().unwrap()]
        });
        for status in ["HTTP 503", "HTTP 502"] {
            assert_eq!(told.iter().filter(|said| said.contains(status)).count(), 1, "{told:?}");
        }
    }
}

#[test]
fn an_address_with_a_sign_in_is_asked_for_nothing_and_not_shown() {
    let folder = Folder::new("userinfo");
    let git = git(&folder.0);
    let here = server(vec![], "200 OK", "");
    let url = format!("http://ann:{PROXY_PASSWORD}@127.0.0.1:{}/a", here.port);
    let error = error_of(get(&Net::new(&git, &Cancel::new()), &url, ProxyChoice::Direct));
    let said = format!("{error:#} {error:?}");
    assert!(said.contains("127.0.0.1") && !said.contains(PROXY_PASSWORD) && !said.contains("ann"), "{said}");
    assert!(here.heads().is_empty());
}

/// The child: asks `SGD_LFS_NET` directly, whatever proxy the variables of the process name.
#[test]
fn direct_child() {
    let Ok(url) = std::env::var("SGD_LFS_NET") else { return };
    let folder = Folder::new("direct-child");
    let answer = get(&Net::new(&git(&folder.0), &Cancel::new()), &url, ProxyChoice::Direct);
    assert_eq!(answer.unwrap(), (200, "ok".to_string()));
}

#[test]
fn a_proxy_in_the_environment_is_not_used_when_none_was_chosen() {
    let (between, here) = (proxy(), server(vec![], "200 OK", ""));
    let address = format!("http://127.0.0.1:{}", between.port);
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "lfs::net_tests::direct_child", "--nocapture"]);
    child.env("SGD_LFS_NET", format!("http://127.0.0.1:{}/a", here.port)).env_remove("no_proxy").env_remove("NO_PROXY");
    for name in ["http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"] {
        child.env(name, &address);
    }
    let output = child.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert_eq!((between.heads().len(), here.heads().len()), (0, 1));
}

/// What a silent server has said before.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Said {
    Nothing,
    HalfTheBody,
    HalfARecord,
}

fn ask(net: &Net, url: &str, proxy: ProxyChoice) -> Result<Response, Trouble> {
    let route = Route { origin: origin_of(url).unwrap(), proxy, least_tls: None };
    net.send(&route, &Request { method: Method::Get, url, headers: vec![], body: Body::Text(&[]) })
}

/// How long the person waited, after the Cancel, for the end of a request that is cancelled 400 ms after it came, with a server that says `said` and
/// nothing more.
fn cancelled_after(
    git: &Git,
    tls: Option<&(Vec<u8>, Arc<ServerConfig>)>,
    through: Option<&Peer>,
    said: Said,
    wakes: bool,
) -> Duration {
    let here = peer(tls.iter().map(|(_, config)| config.clone()).collect(), move |_, mut stream, mut raw| {
        if said != Said::Nothing {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").unwrap();
            stream.flush().unwrap();
        }
        if said == Said::HalfARecord {
            // (the head of a record of 64 bytes, and three of them)
            raw.write_all(&[23, 3, 3, 0, 64, 1, 2, 3]).unwrap();
        }
        std::thread::sleep(Duration::from_secs(15));
    });
    if let Some((der, _)) = tls {
        git.trust_certificate("localhost", here.port, der);
    }
    let cancel = Cancel::new();
    let net = Net::new(git, &cancel);
    let net = if wakes { net } else { net.closing_wakes_nobody() };
    let url = format!("{}://localhost:{}/a", if tls.is_some() { "https" } else { "http" }, here.port);
    let (asked, heads) = (cancel.clone(), here.heads.clone());
    let cancelled = std::thread::spawn(move || {
        // (400 ms after the server was asked, which can take its time on a busy computer)
        let end = Instant::now() + Duration::from_secs(30);
        while heads.lock().unwrap().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(400));
        asked.cancel();
        Instant::now()
    });
    match ask(
        &net,
        &url,
        through.map_or(ProxyChoice::Direct, |proxy| ProxyChoice::Url(format!("http://127.0.0.1:{}", proxy.port))),
    ) {
        Ok(mut response) => {
            let mut body = Vec::new();
            let error = response.body.read_to_end(&mut body).expect_err("cancelled");
            // (what came before the Cancel is there)
            assert_eq!((error.kind(), &body[..]), (std::io::ErrorKind::ConnectionReset, &b"abc"[..]), "{said:?}");
        }
        Err(trouble) => assert!(said == Said::Nothing && matches!(trouble, Trouble::Cancelled), "{trouble:?}"),
    }
    assert_eq!(here.heads().len(), 1, "the premise: the server was asked");
    cancelled.join().unwrap().elapsed()
}

/// Before the answer, in the middle of the body, and in the middle of a record of TLS; also where closing the connection
/// wakes nobody who reads from it.
#[test]
fn a_cancel_ends_a_silent_server_at_once() {
    let folder = Folder::new("silent");
    let git = git(&folder.0);
    let between = proxy();
    let mut rows = vec![None];
    rows.extend(folder.certificate("silent").map(Some));
    for tls in &rows {
        for through in [None, Some(&between)] {
            for said in [Said::Nothing, Said::HalfTheBody, Said::HalfARecord] {
                if said == Said::HalfARecord && tls.is_none() {
                    continue;
                }
                for wakes in [true, false] {
                    let took = cancelled_after(&git, tls.as_ref(), through, said, wakes);
                    let row = format!("tls {}, proxy {}, {said:?}, wakes {wakes}", tls.is_some(), through.is_some());
                    assert!(took < Duration::from_secs(5), "{row}: {took:?}");
                }
            }
        }
    }
}

/// Each byte comes sooner than the server may be silent, all of them together do not.
#[test]
fn a_slow_server_is_heard_to_the_end_and_a_silent_one_is_told_as_silent() {
    let folder = Folder::new("slow");
    let git = git(&folder.0);
    git.set_network_timeouts(Duration::from_secs(20), Duration::from_millis(1_500));
    let here = peer(vec![], |head, mut stream, _| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n").unwrap();
        for byte in if head.contains("/slow") { &b"0123456789"[..] } else { b"012" } {
            stream.write_all(&[*byte]).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }
        std::thread::sleep(Duration::from_secs(8));
    });
    let net = Net::new(&git, &Cancel::new());
    let url = |name: &str| format!("http://127.0.0.1:{}/{name}", here.port);
    assert_eq!(get(&net, &url("slow"), ProxyChoice::Direct).unwrap(), (200, "0123456789".to_string()));

    let mut response = ask(&net, &url("silent"), ProxyChoice::Direct).unwrap();
    let (begun, mut body) = (Instant::now(), Vec::new());
    let error = response.body.read_to_end(&mut body).expect_err("silent");
    assert_eq!((error.kind(), &body[..]), (std::io::ErrorKind::TimedOut, &b"012"[..]));
    let took = begun.elapsed();
    assert!(took > Duration::from_millis(1_400) && took < Duration::from_secs(6), "{took:?}");
}

/// Whoever reads and goes away without the end or an error has not told the end.
#[test]
fn a_body_ends_only_when_its_end_is_told() {
    let folder = Folder::new("untold");
    let net = Net::new(&git(&folder.0), &Cancel::new());
    let mut body = Vec::new();
    let error = net.body_without_an_end(b"abc").read_to_end(&mut body).expect_err("no end");
    assert_eq!((error.kind(), &body[..]), (std::io::ErrorKind::ConnectionReset, &b"abc"[..]));
    // and a server that goes away in the middle
    let here = peer(vec![], |_, mut stream, _| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").unwrap();
    });
    let mut response = ask(&net, &format!("http://127.0.0.1:{}/a", here.port), ProxyChoice::Direct).unwrap();
    let mut body = Vec::new();
    let error = response.body.read_to_end(&mut body).expect_err("too early");
    assert_eq!((error.kind(), &body[..]), (std::io::ErrorKind::ConnectionReset, &b"abc"[..]));
}

const LONG: usize = 200_000_000;

/// A server of one endless body for each connection: how much of it went out, and how many connections there were.
fn endless() -> (Peer, Arc<Mutex<Vec<usize>>>) {
    let sent: Arc<Mutex<Vec<usize>>> = Arc::default();
    let kept = sent.clone();
    let here = peer(vec![], move |_, mut stream, _| {
        let at = {
            let mut sent = kept.lock().unwrap();
            sent.push(0);
            sent.len() - 1
        };
        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {LONG}\r\n\r\n").as_bytes());
        while kept.lock().unwrap()[at] < LONG && stream.write_all(&[7; 64 * 1024]).is_ok() {
            kept.lock().unwrap()[at] += 64 * 1024;
        }
    });
    (here, sent)
}

/// (the systems at both ends keep some megabytes of a connection)
#[test]
fn a_body_that_nobody_reads_does_not_fill_the_memory() {
    let folder = Folder::new("unread");
    let (here, sent) = endless();
    let net = Net::new(&git(&folder.0), &Cancel::new());
    let mut response = ask(&net, &format!("http://127.0.0.1:{}/a", here.port), ProxyChoice::Direct).unwrap();
    response.body.read_exact(&mut [0; 10]).unwrap();
    // (on a busy computer the systems take their time to fill what they keep)
    let end = Instant::now() + Duration::from_secs(60);
    let mut first = 0;
    loop {
        let now = sent.lock().unwrap()[0];
        if now == first && now > 0 {
            break;
        }
        assert!(now < LONG && Instant::now() < end, "the server does not wait: {now}");
        first = now;
        std::thread::sleep(Duration::from_millis(1_500));
    }
    assert!(first < LONG / 4, "{first}");
}

/// The connection is closed and not used again: what comes next in it is the rest of the old answer.
#[test]
fn a_body_that_is_dropped_ends_its_connection() {
    let folder = Folder::new("dropped");
    let (here, sent) = endless();
    let net = Net::new(&git(&folder.0), &Cancel::new());
    let url = format!("http://127.0.0.1:{}/a", here.port);
    for round in 1..=2 {
        let mut response = ask(&net, &url, ProxyChoice::Direct).unwrap();
        response.body.read_exact(&mut [0; 10]).unwrap();
        drop(response);
        let begun = Instant::now();
        // (the server's thread ends with an error, and lets go of the list)
        while Arc::strong_count(&here.heads) > 2 && begun.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(begun.elapsed() < Duration::from_secs(5), "the server still sends");
        let sent = sent.lock().unwrap();
        assert!(sent.len() == round && sent[round - 1] < LONG / 4, "{sent:?}");
    }
}

/// More than all pieces that wait for each other, read in portions of another size; and small bodies.
#[test]
fn a_body_arrives_whole_and_its_connection_serves_the_next_request() {
    let folder = Folder::new("whole");
    let content: Arc<Vec<u8>> = Arc::new((0..5_000_011u32).map(|at| (at % 251) as u8).collect());
    let (connections, theirs) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), content.clone());
    let count = connections.clone();
    let here = peer(vec![], move |head, mut stream, _| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut head = Some(head);
        while let Some(asked) = head {
            let body = if asked.contains("/long") { &theirs[..] } else { &theirs[..1_000] };
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            head = head_of(&mut stream);
        }
    });
    let net = Net::new(&git(&folder.0), &Cancel::new());
    for at in 0..22 {
        let is_long = at % 10 == 0;
        let url = format!("http://127.0.0.1:{}/{}", here.port, if is_long { "long" } else { "short" });
        let mut response = ask(&net, &url, ProxyChoice::Direct).unwrap();
        let (mut body, mut portion) = (Vec::new(), vec![0u8; 100_003]);
        loop {
            match response.body.read(&mut portion).unwrap() {
                0 => break,
                some => body.extend_from_slice(&portion[..some]),
            }
        }
        assert_eq!(response.body.read(&mut portion).unwrap(), 0, "the end stays the end");
        assert!(body == content[..if is_long { content.len() } else { 1_000 }]);
    }
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// What the connection gets of a content is what the reader gives. One that ends in an error ends the request: the server was
/// told a length that never comes, and nothing else is sent in its place.
#[test]
fn a_content_goes_out_whole_or_its_request_never_ends() {
    let folder = Folder::new("sends");
    let content: Arc<Vec<u8>> = Arc::new((0..3_000_017u32).map(|at| (at % 251) as u8).collect());
    let (tell, came) = std::sync::mpsc::channel();
    let tell = Mutex::new(tell);
    // (`head_of` reads the body as well; here it is looked at)
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut all = Vec::new();
            let mut piece = vec![0; 65_536];
            let end = loop {
                if let Some(at) = all.windows(4).position(|end| end == b"\r\n\r\n") {
                    break at + 4;
                }
                let read = socket.read(&mut piece).unwrap();
                all.extend_from_slice(&piece[..read]);
            };
            let head = String::from_utf8(all[..end].to_vec()).unwrap().to_ascii_lowercase();
            let length: usize = head.split("content-length: ").nth(1).unwrap().lines().next().unwrap().parse().unwrap();
            let mut body = all.split_off(end);
            while body.len() < length {
                match socket.read(&mut piece) {
                    Ok(read) if read > 0 => body.extend_from_slice(&piece[..read]),
                    _ => break,
                }
            }
            let _ = socket.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            tell.lock().unwrap().send((head, body)).unwrap();
        }
    });
    struct Breaks(std::io::Cursor<Vec<u8>>);
    impl Read for Breaks {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(to)? {
                0 => Err(std::io::ErrorKind::InvalidData.into()),
                some => Ok(some),
            }
        }
    }
    let url = format!("http://127.0.0.1:{port}/up");
    let route = Route { origin: origin_of(&url).unwrap(), proxy: ProxyChoice::Direct, least_tls: None };
    for length in [content.len(), 0] {
        for is_whole in [true, false] {
            if length == 0 && !is_whole {
                continue;
            }
            let net = Net::new(&git(&folder.0), &Cancel::new());
            let given = content[..length].to_vec();
            let open = || -> std::io::Result<Box<dyn Read + Send>> {
                Ok(match is_whole {
                    true => Box::new(std::io::Cursor::new(given.clone())),
                    false => Box::new(Breaks(std::io::Cursor::new(given[..length - 1].to_vec()))),
                })
            };
            let headers = vec![("Content-Length".to_string(), length.to_string())];
            let body = Body::Content(&open);
            let answer = net.send(&route, &Request { method: Method::Put, url: &url, headers, body });
            net.stop();
            let (head, body) = came.recv_timeout(Duration::from_secs(20)).unwrap();
            assert!(head.starts_with("put /up ") && !head.contains("transfer-encoding"), "{head}");
            assert_eq!(answer.is_ok_and(|answer| answer.status == 201), is_whole);
            assert!(if is_whole { body == given } else { body.len() < length }, "{} of {length}", body.len());
        }
    }
}

/// A listener whose queue is full does not take our connection. The person cancels, and only then there is room: the thread
/// that still connects sends nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_connection_that_comes_after_the_cancel_is_sent_nothing() {
    use std::os::fd::AsRawFd;
    let folder = Folder::new("late");
    let git = git(&folder.0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: the descriptor is open; the call only makes the queue of the listener shorter.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let address = listener.local_addr().unwrap();
    let _first = TcpStream::connect(address).unwrap();
    let cancel = Cancel::new();
    let net = Net::new(&git, &cancel);
    let asked = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        asked.cancel();
    });
    let begun = Instant::now();
    let answer = get(&net, &format!("http://{address}/a"), ProxyChoice::Direct);
    assert!(matches!(answer, Err(Trouble::Cancelled)), "{answer:?}");
    assert!(begun.elapsed() < Duration::from_secs(5));
    drop(listener.accept().unwrap());
    listener.set_nonblocking(true).unwrap();
    let (mut sent, mut came) = (Vec::new(), 0);
    while begun.elapsed() < Duration::from_secs(8) {
        if let Ok((mut late, _)) = listener.accept() {
            came += 1;
            late.set_nonblocking(false).unwrap();
            late.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
            let _ = late.read_to_end(&mut sent);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(came > 0, "the connection did not come: the test shows nothing");
    assert!(sent.is_empty(), "{}", String::from_utf8_lossy(&sent));
}

#[test]
fn an_address_is_sent_only_to_the_server_that_was_checked() {
    let origin = |url: &str| crate::network_auth::origin_of(url).unwrap();
    for url in ["https://a.test/x y?q=1", "https://A.test:443/x", "https://a.test:/x", "http://[::1]:8080/x"] {
        assert!(super::net::on_the_wire(&origin(url), url).is_some(), "{url}");
    }
    for other in ["https://b.test/x", "https://a.test:444/x", "http://a.test/x", "https://ann@a.test/x"] {
        assert!(super::net::on_the_wire("https://a.test", other).is_none(), "{other}");
        assert!(super::net::on_the_wire(&origin("https://a.test/"), other).is_none(), "{other}");
    }
}
