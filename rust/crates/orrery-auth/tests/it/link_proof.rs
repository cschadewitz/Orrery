//! `packages/daemon/test/link-proof-2011.test.ts`: the parts that need no daemon. The route's own
//! tests are orrery-server's.

use std::rc::Rc;

use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::link_proof::{LinkProofInput, LinkProver, link_proof, link_proof_key, link_proof_nonce};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::{IncomingRequest, TokenAuthOptions};
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, TransportGate};
use orrery_js::buffer::to_base64url;
use pretty_assertions::{assert_eq, assert_ne};

use crate::support::{NoResources, reasons, run};

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";

/// A dashboard credential, as a hub's enrollment has the member issue it: its id and its secret.
async fn issued(credentials: &CredentialStore) -> (String, String) {
    let options = IssueOptions {
        principal: "dashboard-hub".to_owned(),
        preset: Some(PresetName::Dashboard),
        ..IssueOptions::default()
    };
    let token = credentials.issue(options).await.unwrap().token;
    let mut parts = token.split('.').skip(1).map(str::to_owned);
    (parts.next().unwrap(), parts.next().unwrap())
}

#[test]
fn decides_the_peer_from_the_sockets_own_address_ipv4_mapped_and_ipv6_loopback_included() {
    let audit = Rc::new(MemoryAuditSink::default());
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        trusted_proxies: vec!["127.0.0.9".to_owned()],
        ..TokenAuthOptions::new(
            Rc::new(CredentialStore::in_memory().unwrap()),
            OwnershipStore::in_memory(),
            Rc::new(NoResources),
        )
    });
    let authorizer = Authorizer::new(AuthorizerOptions {
        audit: Some(audit.clone()),
        ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
    });
    let gate = TransportGate::new(auth, "127.0.0.1", authorizer).unwrap();
    let admits = |peer: Option<&str>, headers: &[(&str, &str)]| {
        let request = IncomingRequest::new("POST", "/link/proof", headers.iter().copied(), peer.map(str::to_owned));
        gate.admit_loopback_peer(&request, AuditTransport::Http).is_ok()
    };
    for peer in ["127.0.0.1", "127.8.9.10", "::1", "::ffff:127.0.0.1"] {
        assert!(admits(Some(peer), &[]), "{peer}");
    }
    // Headers say nothing about the peer: a forwarded loopback address does not make one.
    let claims = [("x-forwarded-for", "127.0.0.1"), ("host", "127.0.0.1")];
    for peer in [
        Some("192.0.2.9"),
        Some("::ffff:10.0.0.1"),
        Some("2001:db8::1"),
        Some("0.0.0.0"),
        Some("::"),
        None,
    ] {
        assert!(!admits(peer, &claims), "{peer:?}");
    }
    assert!(!admits(Some("127.0.0.9"), &[]));
    let mut expected = vec!["link-proof-peer-not-loopback"; 6];
    expected.push("link-proof-peer-is-proxy");
    assert_eq!(reasons(&audit), expected);
}

#[test]
fn is_keyed_per_credential_and_per_store_and_never_returns_the_key() {
    run(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let (id, secret) = issued(&credentials).await;
        let (other, _) = issued(&credentials).await;
        let nonce = link_proof_nonce().unwrap();
        let proof = credentials.link_proof(&id, &nonce, WORKSPACE);
        let key = link_proof_key(&secret);
        let input = LinkProofInput {
            credential_id: &id,
            nonce: &nonce,
            workspace_id: WORKSPACE,
        };
        assert_eq!(proof, link_proof(&key, input));
        assert_ne!(proof, to_base64url(&key));
        // Every input changes it.
        let another = link_proof_nonce().unwrap();
        assert_ne!(credentials.link_proof(&id, &another, WORKSPACE), proof);
        assert_ne!(credentials.link_proof(&id, &nonce, OTHER_WORKSPACE), proof);
        assert_ne!(credentials.link_proof(&other, &nonce, WORKSPACE), proof);
        // Another store, holding a credential under the same id's shape, cannot answer for this one.
        let elsewhere = CredentialStore::in_memory().unwrap();
        let unheld = elsewhere.link_proof(&id, &nonce, WORKSPACE);
        assert_ne!(unheld, proof);
        assert_eq!(unheld, elsewhere.link_proof(&id, &nonce, WORKSPACE));
        let third = CredentialStore::in_memory().unwrap();
        assert_ne!(third.link_proof(&id, &nonce, WORKSPACE), unheld);
    });
}
