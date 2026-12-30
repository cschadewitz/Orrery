//! Whether a server is the one it says it is, as Node decides it.

use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};
use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::prelude::{ASN1Time, FromDer, X509Certificate};

use crate::Trusted;

/// How a client speaks TLS as Node does: 1.2 or later, and always asking who the server is.
pub fn client_config(trusted: &Trusted) -> Result<ClientConfig, rustls::Error> {
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let servers = Servers::new(trusted, provider.clone())?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(servers))
        .with_no_client_auth())
}

/// Rustls's own check of a server, and what Node accepts beside it: a certificate that signs itself and that
/// somebody named as trusted. Rustls takes no authority for a server, and most of these say they are one:
/// `openssl req -x509` makes them so.
#[derive(Debug)]
struct Servers {
    /// `None` where no authority is trusted at all, as when the machine's list cannot be read: rustls makes
    /// no check of that, and Node refuses the servers one by one.
    chains: Option<Arc<WebPkiServerVerifier>>,
    named: Vec<CertificateDer<'static>>,
    signatures: WebPkiSupportedAlgorithms,
}

impl Servers {
    fn new(trusted: &Trusted, provider: Arc<CryptoProvider>) -> Result<Self, rustls::Error> {
        let signatures = provider.signature_verification_algorithms;
        let authorities = trusted.authorities.clone();
        let chains = (!authorities.is_empty())
            .then(|| WebPkiServerVerifier::builder_with_provider(authorities, provider).build())
            .transpose()
            .map_err(|error| rustls::Error::General(error.to_string()))?;
        Ok(Servers {
            chains,
            named: trusted.certificates.clone(),
            signatures,
        })
    }
}

impl ServerCertVerifier for Servers {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let checked = match &self.chains {
            Some(chains) => chains.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now),
            None => Err(CertificateError::UnknownIssuer.into()),
        };
        checked.or_else(|refused| {
            // The very certificate: another with the same name or key was not named.
            let named = self.named.contains(end_entity);
            if named && vouches_for_itself(end_entity, server_name, now) == Some(true) {
                return Ok(ServerCertVerified::assertion());
            }
            Err(refused)
        })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.signatures)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.signatures)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.signatures.supported_schemes()
    }
}

/// Whether `der` needs nobody else to be trusted as the server `name` now. `None` if it cannot be read.
fn vouches_for_itself(der: &CertificateDer<'_>, name: &ServerName<'_>, now: UnixTime) -> Option<bool> {
    let (rest, certificate) = X509Certificate::from_der(der).ok()?;
    let now = ASN1Time::from_timestamp(i64::try_from(now.as_secs()).ok()?).ok()?;
    let alone = rest.is_empty() && certificate.issuer().as_raw() == certificate.subject().as_raw();
    Some(alone && certificate.validity().is_valid_at(now) && serves(&certificate)? && is_for(der, &certificate, name)?)
}

/// Whether it may be used by a server, by all it says of its use.
fn serves(certificate: &X509Certificate<'_>) -> Option<bool> {
    let keys = certificate.key_usage().ok()?.is_none_or(|usage| {
        usage.value.digital_signature() || usage.value.key_encipherment() || usage.value.key_agreement()
    });
    let purposes = certificate.extended_key_usage().ok()?;
    let known = certificate.extensions().iter().all(|extension| {
        use ParsedExtension::{ParseError, Unparsed, UnsupportedExtension};
        match extension.parsed_extension() {
            UnsupportedExtension { .. } | ParseError { .. } | Unparsed => !extension.critical,
            ParsedExtension::NSCertType(kinds) => kinds.ssl_server(),
            _ => true,
        }
    });
    Some(keys && known && purposes.is_none_or(|purposes| purposes.value.server_auth))
}

/// Whether it names that server. One without any DNS name may do so by its common name, as few still do.
fn is_for(der: &CertificateDer<'_>, certificate: &X509Certificate<'_>, name: &ServerName<'_>) -> Option<bool> {
    let ServerName::DnsName(host) = name else {
        let parsed = ParsedCertificate::try_from(der).ok()?;
        return Some(rustls::client::verify_server_name(&parsed, name).is_ok());
    };
    let alternatives = certificate.subject_alternative_name().ok()?;
    let alternatives = alternatives.iter().flat_map(|names| &names.value.general_names);
    let mut names: Vec<_> = alternatives
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(*name),
            _ => None,
        })
        .collect();
    if names.is_empty() {
        let common = certificate.subject().iter_common_name();
        names.extend(common.filter_map(|name| name.as_str().ok()));
    }
    Some(names.into_iter().any(|name| covers(name, host.as_ref())))
}

/// Whether the name in a certificate, which may have one `*` in its first part, is `host`'s: `check` in Node's
/// `lib/tls.js`.
fn covers(name: &str, host: &str) -> bool {
    let parts = |name: &str| -> Vec<String> {
        let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
        name.split('.').map(str::to_owned).collect()
    };
    let (name, host) = (parts(name), parts(host));
    let plain = |part: &String| !part.is_empty() && part.bytes().all(|byte| (0x21..0x80).contains(&byte));
    if name.len() != host.len() || !name.iter().all(plain) || name[1..] != host[1..] {
        return false;
    }
    // What stands for letters beyond ASCII is taken as it is written.
    match name[0].split_once('*') {
        Some((before, after)) if !name[0].contains("xn--") => {
            !after.contains('*')
                && name.len() > 2
                && before.len() + after.len() <= host[0].len()
                && host[0].starts_with(before)
                && host[0].ends_with(after)
        }
        _ => name[0] == host[0],
    }
}

#[cfg(test)]
mod tests;
