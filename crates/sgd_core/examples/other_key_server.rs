//! Probe, not for joining: a server over TLS that shows a certificate and has another key than the certificate's, for look_probe.rs. (Python
//! and OpenSSL refuse such a pair.)
//!
//! `other_key_server <certificate> <key>`: says what happens in the lines of look_server.py.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
struct Always(Arc<CertifiedKey>);

impl ResolvesServerCert for Always {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

fn say(number: usize, what: &str) {
    println!("{:.6} {number} {what}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64());
    std::io::stdout().flush().unwrap();
}

fn main() {
    let words: Vec<String> = std::env::args().collect();
    let certificate = CertificateDer::from_pem_file(&words[1]).unwrap();
    let key = PrivateKeyDer::from_pem_file(&words[2]).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pair = CertifiedKey::new(vec![certificate], rustls::crypto::ring::sign::any_supported_type(&key).unwrap());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Always(Arc::new(pair))));
    let config = Arc::new(config);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    println!("READY {}", listener.local_addr().unwrap().port());
    for (at, connection) in listener.incoming().enumerate() {
        let (config, number) = (config.clone(), at + 1);
        std::thread::spawn(move || {
            let mut plain = connection.unwrap();
            say(number, &format!("accepted {}", plain.peer_addr().unwrap().port()));
            let mut tls = rustls::ServerConnection::new(config).unwrap();
            let shaken = tls.complete_io(&mut plain).map(|_| ());
            say(number, &format!("the handshake: {}", if shaken.is_ok() { "whole" } else { "ended" }));
            let (mut count, mut bytes) = (0, [0; 4096]);
            if shaken.is_ok() {
                let mut stream = rustls::Stream::new(&mut tls, &mut plain);
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut bytes) {
                        Ok(0) | Err(_) => break,
                        Ok(got) => (count, _) = (count + got, head.extend_from_slice(&bytes[..got])),
                    }
                }
                if count > 0 {
                    say(number, "request");
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n");
                    let _ = stream.write_all(&[b'x'; 1000]);
                    let _ = stream.flush();
                }
            }
            say(number, &format!("end, {count} bytes in all"));
        });
    }
}
