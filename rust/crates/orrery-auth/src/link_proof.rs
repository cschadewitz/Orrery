//! The workspace proof (#2011, protocol 2.95, orrery-protocol's remotes): how a daemon that
//! holds a credential on this one learns that this is the workspace that issued it, before it
//! sends the credential.
//!
//! A pinned ssh host key says which machine answered, not which workspace the daemon on its port
//! serves. Until now the holder learned that from the daemon's first credentialed answer, so a
//! different store behind the same host key and port was sent the bearer before it was refused.
//! This exchange carries no credential. The holder names the credential's public id and a nonce;
//! the daemon answers an HMAC over them and its own workspace id, keyed with the SHA-256 of the
//! credential's secret half, which is all the daemon keeps of it and which the holder can
//! compute. The holder compares that with the value for the workspace it enrolled. A daemon of
//! another workspace, or one that does not hold the credential's record, cannot produce it.
//!
//! What an uncredentialed caller gets from it is nothing it can read:
//!
//! - The answer never names the workspace. It is a pseudo-random value under a key the caller
//!   does not have; guessing the key is guessing 256 random bits.
//! - Its response does not say whether a credential exists. An id this daemon does not hold, and
//!   a credentials file it cannot read, are answered under a key drawn when the store was made,
//!   in the same response shape. That is a matching shape, not matching timing: no claim is made
//!   that the two take the same time.
//! - It changes nothing and grants nothing. The key is not the credential: `/rpc` still takes
//!   only the token, whose secret half the daemon never had.
//!
//! A revoked or expired credential is still proven. The daemon holding its record is the
//! workspace that issued it, which is all this says; the credential itself is then refused as
//! any revoked one is.
//!
//! Who may ask, and how often (orrery-server): only a peer whose socket address is loopback, and not
//! a trusted proxy, on the TCP listener, whatever that listener is bound to; and at most
//! `LINK_PROOF_ANSWERS_PER_MINUTE` a minute across every asker, reserved before the credential
//! store is read. Past either, the request is refused and the store is not read.
//!
//! What it does not prove: that nothing sits between the two daemons on the member's own
//! machine. A process there that took the daemon's port and forwards to the daemon passes the
//! proof along with everything else, as it would for any local client of that port. The ssh pin
//! is what says the machine is the enrolled one.

use std::future::Future;

use hmac::{Hmac, KeyInit as _, Mac as _};
use orrery_base::{Json, Result};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::private_file;
use crate::transport::IncomingRequest;

/// Where one daemon asks another for the proof.
pub const LINK_PROOF_PATH: &str = "/link/proof";
/// The header naming the credential's public id.
pub const LINK_PROOF_CREDENTIAL_HEADER: &str = "orrery-link-credential";
pub const LINK_PROOF_NONCE_HEADER: &str = "orrery-link-nonce";
/// The first line of what a proof is computed over.
pub const LINK_PROOF_CONTEXT: &str = "orrery-link-proof-v1";

/// The proofs this daemon answers in a minute, across every asker: a hub asks one for each
/// connection it opens to a member, so a few a minute is the expected load. Past it the request
/// is refused with 429 before the credential store is read. The answer itself is synchronous once
/// the headers are in, so no two are ever in progress at once.
pub const LINK_PROOF_ANSWERS_PER_MINUTE: usize = 60;

/// What a proof is computed over, beside the key.
#[derive(Clone, Copy, Debug)]
pub struct LinkProofInput<'a> {
    pub credential_id: &'a str,
    pub nonce: &'a str,
    pub workspace_id: &'a str,
}

/// The proof key of a token's secret half: its SHA-256, which is what the issuing daemon keeps.
/// The holder computes it from the token; the issuer reads it from its record.
pub fn link_proof_key(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// The proof itself. The id and the nonce cannot hold a newline and the workspace id comes last,
/// so no two inputs join to the same text.
pub fn link_proof(key: &[u8], input: LinkProofInput<'_>) -> String {
    let LinkProofInput {
        credential_id,
        nonce,
        workspace_id,
    } = input;
    // HMAC takes a key of any length.
    #[allow(clippy::expect_used)]
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    let text = format!("{LINK_PROOF_CONTEXT}\n{credential_id}\n{nonce}\n{workspace_id}");
    mac.update(orrery_js::string::to_utf8(&text).as_bytes());
    orrery_js::buffer::to_base64url(&mac.finalize().into_bytes())
}

/// A nonce for one proof request: 32 random bytes.
pub fn link_proof_nonce() -> Result<String> {
    Ok(orrery_js::buffer::to_base64url(&private_file::random::<32>()?))
}

/// What this daemon needs to answer: the proof for one of its credentials, by public id.
pub trait LinkProver {
    /// Never the key, and the same shape for an id it does not hold.
    fn link_proof(&self, credential_id: &str, nonce: &str, workspace_id: &str) -> String;
}

fn base64url(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// This daemon's answer to a proof request, from its headers alone: no body is read. The caller
/// has already held the request to its listener's rules (`TransportGate::admit_transport`).
///
/// A request with an `Origin` is refused, with 403: only another daemon asks this, never a page. A
/// request that names no well-formed id and nonce is a bad request, 400, and says only that. Else the
/// proof, for a 200 with `{ proof }`.
pub fn answer_link_proof(
    request: &IncomingRequest,
    prover: &dyn LinkProver,
    workspace_id: &str,
) -> std::result::Result<String, u16> {
    if request.header("origin").is_some() {
        return Err(403);
    }
    let id = request
        .header(LINK_PROOF_CREDENTIAL_HEADER)
        .filter(|id| base64url(id, 12));
    let nonce = request
        .header(LINK_PROOF_NONCE_HEADER)
        .filter(|nonce| base64url(nonce, 43));
    match (id, nonce) {
        (Some(id), Some(nonce)) => Ok(prover.link_proof(id, nonce, workspace_id)),
        _ => Err(400),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkProofOutcome {
    /// The daemon proved it is the enrolled workspace and holds the credential's record.
    Proven,
    /// It answered a proof, and not the enrolled workspace's for this credential.
    Mismatch,
    /// It did not answer a proof at all: an earlier release, or one without the flag.
    Unanswered { status: u16 },
}

/// Ask the daemon on a connection to prove it is `workspace_id` and holds `token`'s record, without
/// sending the token: only its public id and a fresh nonce leave this process. The caller sends
/// the credential on that connection only when this says `Proven`.
///
/// `ask` makes one uncredentialed request on the connection, to a path with these headers, and gives
/// the status and body that came back.
pub async fn ask_link_proof<F>(
    ask: impl FnOnce(&'static str, Vec<(&'static str, String)>) -> F,
    token: &str,
    workspace_id: &str,
) -> Result<LinkProofOutcome>
where
    F: Future<Output = Result<(u16, Json)>>,
{
    let mut halves = token.split('.').skip(1);
    let credential_id = halves.next().unwrap_or_default();
    let secret = halves.next().unwrap_or_default();
    let nonce = link_proof_nonce()?;
    let headers = vec![
        (LINK_PROOF_CREDENTIAL_HEADER, credential_id.to_owned()),
        (LINK_PROOF_NONCE_HEADER, nonce.clone()),
    ];
    let (status, body) = ask(LINK_PROOF_PATH, headers).await?;
    // `{ proof }` and nothing else, or it is not an answer.
    let proof = match &body {
        Json::Object(fields) if status == 200 && fields.len() == 1 => fields.get("proof").and_then(Json::as_str),
        _ => None,
    };
    let Some(proof) = proof.filter(|proof| base64url(proof, 43)) else {
        return Ok(LinkProofOutcome::Unanswered { status });
    };
    let input = LinkProofInput {
        credential_id,
        nonce: &nonce,
        workspace_id,
    };
    let expected = link_proof(&link_proof_key(secret), input);
    let same = bool::from(proof.as_bytes().ct_eq(expected.as_bytes()));
    Ok(if same {
        LinkProofOutcome::Proven
    } else {
        LinkProofOutcome::Mismatch
    })
}
