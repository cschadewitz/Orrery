//! The certificates that a connection trusts: those Node does.

use std::sync::{Arc, OnceLock};

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::node_options::{Env, switched_on};

/// Which of its lists Node starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lists {
    /// Mozilla's, which Node is built with and this program is too.
    bundled: bool,
    /// The machine's own.
    system: bool,
}

impl Lists {
    /// As the environment asks for them. The machine's list is not trusted unless it says so: a company's
    /// proxy that reads the traffic, for one, is on that list.
    fn asked(env: impl Env) -> Self {
        let only_system = switched_on(&env, "use-openssl-ca", None);
        let also_system = switched_on(&env, "use-system-ca", Some("NODE_USE_SYSTEM_CA"));
        Lists {
            bundled: !only_system,
            system: only_system || also_system,
        }
    }

    fn read(self) -> Trusted {
        // A list that cannot be read adds nothing: what only it vouches for is then refused.
        let system = self.system.then(rustls_native_certs::load_native_certs);
        let mut trusted = Trusted::only(system.map(|found| found.certs).unwrap_or_default());
        if self.bundled {
            let bundled = webpki_roots::TLS_SERVER_ROOTS.iter().cloned();
            Arc::make_mut(&mut trusted.authorities).extend(bundled);
        }
        trusted
    }
}

/// What a connection trusts.
#[derive(Clone, Debug)]
pub struct Trusted {
    pub(crate) authorities: Arc<RootCertStore>,
    /// Each of them that somebody named, whole: a server may show one of these as its own.
    pub(crate) certificates: Vec<CertificateDer<'static>>,
}

impl Trusted {
    /// Those certificates and no others. One that cannot be read is left out.
    pub fn only(certificates: Vec<CertificateDer<'static>>) -> Self {
        let mut authorities = RootCertStore::empty();
        authorities.add_parsable_certificates(certificates.iter().cloned());
        Self {
            authorities: Arc::new(authorities),
            certificates,
        }
    }

    /// Node's own list, and the certificates of `NODE_EXTRA_CA_CERTS`. The first call may read them from disk.
    pub fn by_default() -> &'static Self {
        static DEFAULT: OnceLock<Trusted> = OnceLock::new();
        DEFAULT.get_or_init(|| {
            let mut trusted = Lists::asked(|name| std::env::var(name).ok()).read();
            if let Some(path) = std::env::var_os("NODE_EXTRA_CA_CERTS")
                && let Ok(certificates) = CertificateDer::pem_file_iter(path)
            {
                let extra: Vec<_> = certificates.flatten().collect();
                Arc::make_mut(&mut trusted.authorities).add_parsable_certificates(extra.iter().cloned());
                trusted.certificates.extend(extra);
            }
            trusted
        })
    }
}

/// The authorities among [`Trusted::by_default`].
pub fn trusted_roots() -> Arc<RootCertStore> {
    Trusted::by_default().authorities.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machines_own_authorities_count_only_where_the_environment_says_so() {
        let asked = |variables: &[(&str, &str)]| {
            let lists = Lists::asked(|name| {
                let found = variables.iter().find(|(variable, _)| *variable == name);
                found.map(|(_, value)| (*value).to_owned())
            });
            (lists.bundled, lists.system)
        };
        // As Node 24 answers `tls.getCACertificates("default")` under each.
        assert_eq!(asked(&[]), (true, false));
        assert_eq!(asked(&[("SSL_CERT_FILE", "/ca.pem")]), (true, false));
        assert_eq!(asked(&[("NODE_USE_SYSTEM_CA", "1")]), (true, true));
        assert_eq!(asked(&[("NODE_USE_SYSTEM_CA", "true")]), (true, false));
        assert_eq!(
            asked(&[("NODE_OPTIONS", "--no-warnings --use-system-ca")]),
            (true, true)
        );
        assert_eq!(asked(&[("NODE_OPTIONS", "--use-openssl-ca")]), (false, true));
        let refused = [("NODE_USE_SYSTEM_CA", "1"), ("NODE_OPTIONS", "--no-use-system-ca")];
        assert_eq!(asked(&refused), (true, false));
    }

    #[test]
    fn the_list_nobody_changed_is_the_one_in_this_program() {
        let lists = Lists::asked(|_| None);
        assert_eq!(lists.read().authorities.roots, webpki_roots::TLS_SERVER_ROOTS);
    }
}
