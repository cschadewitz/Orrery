//! Identifier helpers.
//!
//! Orrery identifiers are opaque strings with a readable prefix so that a log line or a JSON dump
//! can be understood at a glance (`run_01J...`, `art_01J...`). They are ULID-like: time-ordered and
//! random, without an external dependency.

use sha2::{Digest as _, Sha256};

/// Crockford base32.
const ENCODING: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn letter(byte: u8) -> char {
    char::from(ENCODING[usize::from(byte % 32)])
}

fn encode_time(mut ms: u64, out: &mut String) {
    let mut digits = ['0'; 10];
    for digit in digits.iter_mut().rev() {
        *digit = letter((ms % 32) as u8);
        ms /= 32;
    }
    out.extend(digits);
}

fn encode_random(out: &mut String) {
    let mut bytes = [0u8; 16];
    // The operating system's generator does not fail on a system the daemon runs on, and an id made
    // of anything else must never be used: capability tokens are ids too.
    #[allow(clippy::expect_used)]
    getrandom::fill(&mut bytes).expect("the operating system gives random bytes");
    out.extend(bytes.map(letter));
}

fn now_ms() -> u64 {
    use orrery_base::Clock as _;
    u64::try_from(orrery_base::SystemClock.now()).unwrap_or(0)
}

/// Time-ordered unique id for now.
pub fn ulid() -> String {
    ulid_at(now_ms())
}

/// Time-ordered unique id for `now`, in milliseconds since the Unix epoch.
pub fn ulid_at(now: u64) -> String {
    let mut out = String::with_capacity(26);
    encode_time(now, &mut out);
    encode_random(&mut out);
    out
}

macro_rules! id_prefixes {
    ($($(#[$doc:meta])* $name:ident => $text:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum IdPrefix {
            $($(#[$doc])* $name,)*
        }

        impl IdPrefix {
            pub const ALL: &'static [IdPrefix] = &[$(IdPrefix::$name,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(IdPrefix::$name => $text,)*
                }
            }
        }
    };
}

id_prefixes! {
    Request => "req",
    WorkItem => "wi",
    WorkflowDefinition => "wf",
    Run => "run",
    StepRun => "step",
    Artifact => "art",
    Event => "evt",
    AgentSession => "sess",
    /// Orchestrator instance; the holder of a run lease.
    Orchestrator => "orc",
    PromptTemplate => "tpl",
    AgentHost => "host",
    /// HumanInput request.
    HumanInput => "hi",
    Plan => "plan",
    Dependency => "dep",
    Risk => "risk",
    Decision => "dec",
    /// Plan journal event.
    PlanEvent => "pev",
    /// Memory entry.
    Memory => "mem",
    /// Memory journal event.
    MemoryEvent => "mev",
    /// Coordinator thread.
    CoordinatorThread => "thr",
    /// Coordinator journal event.
    CoordinatorEvent => "cev",
    /// Coordinator turn.
    CoordinatorTurn => "turn",
    /// Coordinator tool call.
    CoordinatorCall => "call",
    /// Coordinator action.
    CoordinatorAction => "act",
    /// Coordinator mandate.
    CoordinatorMandate => "mnd",
    /// Agent-designed view (#1966).
    UiView => "view",
    /// View journal event.
    UiViewEvent => "vev",
    /// Coordinator watch.
    CoordinatorWatch => "wch",
    /// Coordinator watch fire.
    CoordinatorFire => "fire",
    /// Peer collaboration scope (ADR 0013).
    PeerScope => "psc",
    /// Peer participant.
    PeerParticipant => "ppt",
    /// Peer message.
    PeerMessage => "msg",
    /// Peer delivery claim.
    PeerClaim => "pcl",
    /// Peer participant capability token.
    PeerToken => "ptk",
    /// Eval experiment (#2464).
    Experiment => "exp",
    /// A picture or recording an agent returned (#2536).
    Media => "med",
    /// Session capability token, of any subject kind (#1855).
    SessionToken => "stk",
}

pub fn new_id(prefix: IdPrefix) -> String {
    format!("{}_{}", prefix.as_str(), ulid())
}

pub fn new_id_at(prefix: IdPrefix, now: u64) -> String {
    format!("{}_{}", prefix.as_str(), ulid_at(now))
}

/// Deterministic id for a record that is unique by key within a scope (a risk's key within a plan,
/// say). The same parts always yield the same id, so two concurrent creators converge on one record
/// instead of writing two.
pub fn keyed_id(prefix: IdPrefix, parts: &[&str]) -> String {
    let digest = Sha256::digest(orrery_js::string::to_utf8(&parts.join("\0")).as_bytes());
    let mut out = format!("{}_", prefix.as_str());
    out.extend(digest.iter().take(26).map(|byte| letter(*byte)));
    out
}

pub fn has_prefix(id: &str, prefix: IdPrefix) -> bool {
    id.strip_prefix(prefix.as_str())
        .is_some_and(|rest| rest.starts_with('_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_ulid_starts_with_its_time() {
        assert!(ulid_at(0).starts_with("0000000000"));
        assert!(ulid_at(1_767_225_600_000).starts_with("01KDVDNA00"));
        assert_eq!(ulid().len(), 26);
        assert_ne!(ulid_at(5), ulid_at(5));
    }

    #[test]
    fn a_keyed_id_depends_only_on_its_parts() {
        assert_eq!(
            keyed_id(IdPrefix::Risk, &["plan_1", "slow"]),
            "risk_ZE979TXVZ97R1J7HQ91VNV6HZE"
        );
        // Half an emoji hashes as U+FFFD, as in Node.
        assert_eq!(
            keyed_id(IdPrefix::Decision, &["é", "\u{10f83d}"]),
            "dec_00GHQTQQAF9ZSZGX3CGBP926FD"
        );
        assert_ne!(
            keyed_id(IdPrefix::Risk, &["plan_1", "slow"]),
            keyed_id(IdPrefix::Risk, &["plan_1s", "low"])
        );
        assert!(has_prefix(&new_id(IdPrefix::Run), IdPrefix::Run));
        assert!(!has_prefix("runner_1", IdPrefix::Run));
    }
}
