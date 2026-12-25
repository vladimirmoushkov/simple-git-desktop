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
            .with_safe_default_protocol_versions()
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
    peer(vec![], |head, mut stream, raw| {
        let place = head.split_whitespace().nth(1).unwrap().to_string();
        let port = place.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
        let mut there = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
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

    fn list(&self, _: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        Ok(Vec::new())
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
    let route = Route { origin: origin_of(url).unwrap(), proxy };
    let mut response = net.send(&route, &Request { method: Method::Get, url, headers: vec![], body: &[] })?;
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
    Endpoint { origin: origin_of(&url).unwrap(), url, user_info: None, asked_by_repository: false, by_ssh: false }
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

/// The server takes the request and says nothing, before its answer or in the middle of it.
#[test]
fn a_cancel_ends_a_silent_server_at_once() {
    let folder = Folder::new("silent");
    let git = git(&folder.0);
    for start in ["", "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"] {
        let here = peer(vec![], move |_, mut stream, _| {
            stream.write_all(start.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_secs(15));
        });
        let cancel = Cancel::new();
        let net = Net::new(&git, &cancel);
        let url = format!("http://127.0.0.1:{}/a", here.port);
        let route = Route { origin: origin_of(&url).unwrap(), proxy: ProxyChoice::Direct };
        let asked = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            asked.cancel();
        });
        let begun = Instant::now();
        let answer = net.send(&route, &Request { method: Method::Get, url: &url, headers: vec![], body: &[] });
        match answer {
            Ok(mut response) => assert!(response.body.read_to_end(&mut Vec::new()).is_err()),
            Err(trouble) => assert!(matches!(trouble, Trouble::Cancelled), "{trouble:?}"),
        }
        assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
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
