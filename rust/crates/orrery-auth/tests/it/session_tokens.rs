//! `packages/daemon/test/session-tokens-1855.test.ts` and `session-token-boundary-1855.test.ts`: the
//! token store. The endpoint's tests are orrery-server's. A participant here is what orrery-ui's
//! `peer_participant_subject` makes of its binding, and its end what `peer_token_lifecycle` does.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditTransport, MemoryAuditSink};
use orrery_auth::session_tokens::{
    SessionSubject, SessionTokenClaims, SessionTokenHooks, SessionTokenIssue, SessionTokenOptions, SessionTokenRequest,
    SessionTokenRevocation, SessionTokenStore, SubjectRevocation, session_token_audit,
};
use orrery_base::FakeClock;
use orrery_base::clock::iso_from_ms;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::session_tools::SessionToolsetName;
use pretty_assertions::assert_eq;

use crate::support::{code, run};

const PARTICIPANT: &str = "ppt_0000000000000000000000000A";
/// 2026-12-10T00:00:00Z.
const NOW: i64 = 1_796_860_800_000;

fn participant(generation: i64) -> SessionSubject {
    let attributes = [
        ("scopeId", "run_ROOT"),
        ("runId", "run_ROOT"),
        ("stepRunId", "step_2"),
        ("can", "send"),
    ];
    let attributes = attributes.map(|(name, value)| (name.to_owned(), value.to_owned()));
    SessionSubject {
        kind: "peer-participant".to_owned(),
        id: PARTICIPANT.to_owned(),
        generation,
        attributes: Some(IndexMap::from(attributes)),
    }
}

fn issue(tokens: &SessionTokenStore, generation: i64) -> SessionTokenIssue {
    tokens
        .issue(SessionTokenRequest {
            toolset: SessionToolsetName::Peers,
            subject: participant(generation),
            pending: generation == 0,
        })
        .unwrap()
}

fn verify(tokens: &SessionTokenStore, secret: &str) -> Result<SessionTokenClaims, String> {
    tokens
        .verify(secret, SessionToolsetName::Peers, false)
        .map_err(|error| code(&error))
}

fn refused() -> Result<SessionTokenClaims, String> {
    Err("AUTH_INVALID".to_owned())
}

/// The participant took this generation, so its older tokens end.
fn advanced(tokens: &SessionTokenStore, generation: i64) {
    tokens.revoke_subject(SubjectRevocation {
        kind: "peer-participant",
        id: PARTICIPANT,
        below: Some(generation),
        reason: SessionTokenRevocation::GenerationAdvanced,
    });
}

/// The participant closed, so all of its tokens end.
fn closed(tokens: &SessionTokenStore) {
    tokens.revoke_subject(SubjectRevocation {
        kind: "peer-participant",
        id: PARTICIPANT,
        below: None,
        reason: SessionTokenRevocation::SubjectEnded,
    });
}

/// Every revocation: the token's generation and why.
fn recording() -> (Rc<RefCell<Vec<String>>>, SessionTokenStore) {
    let revoked = Rc::<RefCell<Vec<String>>>::default();
    let seen = revoked.clone();
    let hooks = SessionTokenHooks {
        on_revoke: Some(Rc::new(move |claims, reason| {
            seen.borrow_mut()
                .push(format!("{}:{}", claims.subject.generation, reason.as_str()));
        })),
        ..SessionTokenHooks::default()
    };
    let store = SessionTokenStore::new(SessionTokenOptions {
        hooks,
        ..SessionTokenOptions::default()
    });
    (revoked, store)
}

#[test]
fn verifies_a_live_token_for_its_toolset_only_and_keeps_no_secret() {
    let clock = Rc::new(FakeClock::at(NOW));
    let tokens = SessionTokenStore::new(SessionTokenOptions {
        clock: clock.clone(),
        ttl_ms: 1_000,
        ..SessionTokenOptions::default()
    });
    let SessionTokenIssue { claims, secret } = issue(&tokens, 2);
    assert!(secret.starts_with("orsess1."));
    assert_eq!(verify(&tokens, &secret), Ok(claims.clone()));
    let hidden = secret.split('.').nth(2).unwrap();
    assert!(!format!("{claims:?}").contains(hidden));
    // Tampered, truncated or a principal credential: the same refusal.
    let last = if secret.ends_with('A') { "B" } else { "A" };
    let tampered = format!("{}{last}", &secret[..secret.len() - 1]);
    for bad in [&tampered, &secret[..20], "orca1.x.y", ""] {
        assert_eq!(verify(&tokens, bad), refused(), "{bad}");
    }
    clock.advance(999);
    let renewed = tokens.renew(&claims.token_id).unwrap();
    assert_eq!(renewed.expires_at, iso_from_ms(NOW + 999 + 1_000));
    clock.advance(1_000);
    assert_eq!(verify(&tokens, &secret), refused());
    assert_eq!(tokens.size(), 0);
}

#[test]
fn refuses_a_subject_kind_its_toolset_does_not_serve() {
    let tokens = SessionTokenStore::default();
    let error = tokens.issue(SessionTokenRequest {
        toolset: SessionToolsetName::Peers,
        subject: SessionSubject {
            kind: "coordinator-session".to_owned(),
            id: "x".to_owned(),
            generation: 1,
            attributes: None,
        },
        pending: false,
    });
    assert!(error.unwrap_err().message().contains("does not serve"));
}

#[test]
fn revokes_a_participants_older_generations_when_it_advances_and_all_of_them_when_it_closes() {
    let (revoked, tokens) = recording();
    let first = issue(&tokens, 1).secret;
    advanced(&tokens, 2);
    assert_eq!(verify(&tokens, &first), refused());
    let second = issue(&tokens, 2).secret;
    assert!(verify(&tokens, &second).is_ok());
    closed(&tokens);
    assert_eq!(verify(&tokens, &second), refused());
    assert_eq!(*revoked.borrow(), ["1:generation-advanced", "2:subject-ended"]);
}

#[test]
fn a_provisional_token_works_only_once_bound_to_the_generation_the_open_reserved() {
    let tokens = SessionTokenStore::default();
    let SessionTokenIssue { claims, secret } = issue(&tokens, 0);
    assert_eq!(verify(&tokens, &secret), refused());
    // An advance of the participant meanwhile does not revoke it: it names no generation yet.
    advanced(&tokens, 5);
    let bound = tokens.bind(&claims.token_id, 5).unwrap().unwrap();
    assert_eq!((bound.subject.generation, bound.provisional), (5, false));
    assert_eq!(verify(&tokens, &secret).unwrap().subject.generation, 5);
    assert_eq!(tokens.bind(&claims.token_id, 6).unwrap(), None);
    // Bound, it is revoked as any other: the next generation ends it.
    advanced(&tokens, 6);
    assert_eq!(verify(&tokens, &secret), refused());
}

#[test]
fn revokes_a_provisional_token_once_when_the_open_fails_or_is_cancelled() {
    let (revoked, tokens) = recording();
    let token = issue(&tokens, 0).claims.token_id;
    assert!(tokens.revoke(&token, SessionTokenRevocation::SubjectEnded));
    assert!(!tokens.revoke(&token, SessionTokenRevocation::SubjectEnded));
    assert_eq!(tokens.size(), 0);
    assert_eq!(*revoked.borrow(), ["0:subject-ended"]);
    assert_eq!(tokens.bind(&token, 2).unwrap(), None);
}

#[test]
fn says_when_a_token_was_served_and_that_it_was_not_within_the_wait_or_was_revoked() {
    run(async {
        tokio::time::pause();
        let tokens = SessionTokenStore::default();
        let listed = issue(&tokens, 0).claims.token_id;
        let served = tokens.when_served(&listed, Duration::from_secs(1));
        tokens.mark_served(&listed);
        assert!(served.await);
        assert!(tokens.when_served(&listed, Duration::ZERO).await);
        // Never listed: not confirmed within the wait; and revoked meanwhile: not confirmed either.
        let quiet = issue(&tokens, 0).claims.token_id;
        assert!(!tokens.when_served(&quiet, Duration::from_millis(500)).await);
        let dropped = tokens.when_served(&quiet, Duration::from_secs(10));
        tokens.revoke(&quiet, SessionTokenRevocation::SubjectEnded);
        assert!(!dropped.await);
    });
}

#[test]
fn gives_a_call_on_a_token_that_is_already_gone_an_aborted_fence() {
    let tokens = SessionTokenStore::default();
    let claims = issue(&tokens, 2).claims;
    let fence = tokens.fence(&claims.token_id);
    assert!(!fence.signal().aborted());
    tokens.revoke(&claims.token_id, SessionTokenRevocation::OwnerRevoked);
    assert!(fence.signal().aborted());
    assert!(tokens.fence(&claims.token_id).signal().aborted());
    assert!(!tokens.is_live(&claims));
}

#[test]
fn records_each_tokens_issue_binding_and_end_by_id_and_reason_never_its_secret() {
    let audit = Rc::new(MemoryAuditSink::default());
    let tokens = SessionTokenStore::new(SessionTokenOptions {
        hooks: session_token_audit(audit.clone()),
        ..SessionTokenOptions::default()
    });
    let SessionTokenIssue { claims, secret } = issue(&tokens, 0);
    assert!(tokens.bind(&claims.token_id, 2).unwrap().is_some());
    advanced(&tokens, 3);
    let other = issue(&tokens, 0).claims.token_id;
    tokens.revoke(&other, SessionTokenRevocation::SubjectEnded);
    issue(&tokens, 3);
    tokens.revoke_all(SessionTokenRevocation::DaemonStopped);
    let records = audit.records.borrow();
    let said: Vec<_> = records
        .iter()
        .map(|record| {
            let target = record.target.as_ref().unwrap();
            assert_eq!(target["subject"], PARTICIPANT);
            (
                record.operation.as_deref().unwrap(),
                target["generation"].as_str(),
                record.reason.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("session.token.issue", "0", None),
            ("session.token.bind", "2", None),
            ("session.token.revoke", "2", Some("generation-advanced")),
            ("session.token.issue", "0", None),
            ("session.token.revoke", "0", Some("subject-ended")),
            ("session.token.issue", "3", None),
            ("session.token.revoke", "3", Some("daemon-stopped")),
        ]
    );
    let first = records[0].target.as_ref().unwrap();
    assert_eq!(first["toolset"], "peers");
    assert_eq!(first["subjectKind"], "peer-participant");
    assert_eq!(first["provisional"], "true");
    for record in records.iter() {
        assert_eq!(record.event, AuditEvent::SessionToken);
        assert_eq!(record.transport, AuditTransport::Engine);
        assert_eq!(record.outcome, AuditOutcome::Succeeded);
        let text = stringify(&to_value(record));
        assert!(!text.contains(secret.split('.').nth(2).unwrap()));
    }
}
