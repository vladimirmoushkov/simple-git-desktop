//! What a person's word about a certificate counts for: the same for a Git connection and for one for large files.

use crate::network_auth::NetworkSettings;
use crate::network_error::CertificateChanged;
use crate::network_ssh::fingerprint;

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
