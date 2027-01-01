//! What a person's word about a certificate counts for: the same for a Git connection and for one for large files.

use crate::network_auth::NetworkSettings;
use crate::network_error::CertificateChanged;
use crate::network_ssh::fingerprint;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub(crate) enum Judged {
    /// The person trusted exactly this one, for this host and port.
    Trusted,
    /// The system decides. What it refuses, for whatever reason, is an `UntrustedCertificate` for the person to look at.
    AskTheSystem,
}

/// One certificate per operation: the first accepted one is the only one. A server (or something in between) that shows
/// another after that gets nothing, whatever it is signed by. Only a certificate the person trusted is held to: the system
/// vouches for every other one itself.
pub(crate) fn judge(
    network: &NetworkSettings,
    accepted: &mut Option<Vec<u8>>,
    host: &str,
    port: u16,
    der: &[u8],
) -> Result<Judged, CertificateChanged> {
    if let Some(accepted) = accepted.as_ref()
        && accepted != der
    {
        return Err(CertificateChanged {
            host: host.to_ascii_lowercase(),
            port,
            accepted: fingerprint(accepted),
            presented: fingerprint(der),
        });
    }
    if network.is_certificate_trusted(host, port, der) {
        *accepted = Some(der.to_vec());
        return Ok(Judged::Trusted);
    }
    Ok(Judged::AskTheSystem)
}

/// The SHA-256 of a certificate (DER).
// id-lint: the digest of a certificate
pub(crate) type Hash = [u8; 32];

pub(crate) fn hash_of(der: &[u8]) -> Hash {
    Sha256::digest(der).into()
}

/// A certificate that the person accepted for one host and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Accepted {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) hash: Hash,
}

/// The accepted certificates that turned out not to be the server's any more, in this run of the app.
pub(crate) type PassedOver = Arc<Mutex<Vec<Accepted>>>;

/// What an operation knows of accepted certificates before its first request. On Windows libgit2 asks for it (patch 157 of
/// `third_party/libgit2-sys/README.md`): it compares each connection with that certificate before a request is sent there.
/// On Linux and macOS [`judge`] is asked at that moment already.
#[derive(Default)]
pub(crate) struct Known {
    /// The port of the remote's address: what [`judge`] goes by for the whole operation, also after a redirect.
    port: u16,
    /// As the settings are when the operation begins; a change counts from the next one.
    accepted: Vec<Accepted>,
    passed_over: PassedOver,
    /// The one that [`judge`] has said yes to in this operation: from then on it is the only one.
    held: Option<Accepted>,
}

impl Known {
    pub(crate) fn new(port: u16, accepted: Vec<Accepted>, passed_over: PassedOver) -> Known {
        Known { port, accepted, passed_over, held: None }
    }

    /// Before the first request to a server: the certificate that the person accepted there.
    pub(crate) fn of(&self, host: &str) -> Option<Hash> {
        let is_its = |one: &&Accepted| one.host.eq_ignore_ascii_case(host) && one.port == self.port;
        if let Some(held) = &self.held {
            return Some(held).filter(is_its).map(|held| held.hash);
        }
        let one = self.accepted.iter().find(is_its)?;
        let is_passed_over = self.passed_over.lock().ok()?.contains(one);
        (!is_passed_over).then_some(one.hash)
    }

    /// [`judge`] has said yes to this one (DER).
    pub(crate) fn hold(&mut self, host: &str, der: &[u8]) {
        self.held = Some(Accepted { host: host.to_ascii_lowercase(), port: self.port, hash: hash_of(der) });
    }

    /// The server showed another one than `hash`, and nothing was sent. Whether the operation may begin again as if none had
    /// been accepted: not once it has gone by one ([`judge`] is asked right after the first request is sent, before its
    /// answer is read). The next operations begin like that at once, until the person accepts a certificate there.
    pub(crate) fn begins_again_without(&self, host: &str, hash: Hash) -> bool {
        if self.held.is_some() {
            return false;
        }
        let Ok(mut all) = self.passed_over.lock() else { return false };
        let one = Accepted { host: host.to_ascii_lowercase(), port: self.port, hash };
        if !all.contains(&one) {
            all.push(one);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(port: u16, rows: &[(&str, u16, &[u8])], passed_over: &PassedOver) -> Known {
        let accepted =
            rows.iter().map(|(host, port, der)| Accepted { host: host.to_string(), port: *port, hash: hash_of(der) });
        Known::new(port, accepted.collect(), passed_over.clone())
    }

    #[test]
    fn a_certificate_is_known_for_its_own_host_and_port() {
        let rows: &[(&str, u16, &[u8])] = &[("one.test", 443, b"a"), ("two.test", 8443, b"b"), ("one.test", 80, b"c")];
        let known = |port| known(port, rows, &PassedOver::default());
        assert_eq!((known(443).of("One.test"), known(443).of("two.test")), (Some(hash_of(b"a")), None));
        assert_eq!((known(8443).of("one.test"), known(8443).of("two.test")), (None, Some(hash_of(b"b"))));
        // (an http address that leads to the https server of the same name: the person was asked about port 80)
        assert_eq!(known(80).of("one.test"), Some(hash_of(b"c")));
        assert_eq!(Known::default().of("one.test"), None);
    }

    #[test]
    fn what_an_operation_has_gone_by_is_the_only_one_and_another_ends_it() {
        let passed_over = PassedOver::default();
        let mut known = known(443, &[("one.test", 443, b"a"), ("two.test", 443, b"b")], &passed_over);
        known.hold("One.test", b"a");
        assert!(!known.begins_again_without("one.test", hash_of(b"a")), "there is no way back");
        assert!(passed_over.lock().unwrap().is_empty());
        assert_eq!(known.of("one.test"), Some(hash_of(b"a")), "a new session of the same operation");
        assert_eq!(known.of("two.test"), None, "one certificate for an operation");
        assert!(!known.begins_again_without("two.test", hash_of(b"b")), "nor at another server");
    }

    #[test]
    fn another_certificate_at_first_is_begun_without_the_accepted_one_until_the_person_accepts_one() {
        let passed_over = PassedOver::default();
        let first = known(443, &[("one.test", 443, b"a"), ("two.test", 443, b"a")], &passed_over);
        assert!(first.begins_again_without("One.test", hash_of(b"a")));
        assert_eq!(first.of("one.test"), None, "in the same operation");
        assert_eq!(first.of("two.test"), Some(hash_of(b"a")), "the same certificate at another server");
        assert_eq!(known(443, &[("one.test", 443, b"a")], &passed_over).of("one.test"), None, "in the next one");
        let accepted = known(443, &[("one.test", 443, b"b")], &passed_over);
        assert_eq!(accepted.of("one.test"), Some(hash_of(b"b")), "another one that is accepted counts at once");
    }
}
