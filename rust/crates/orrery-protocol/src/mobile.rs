//! packages/protocol/src/mobile.ts: what a phone signs, the packets' strict decoding, and the checks
//! of its schemas.

use indexmap::IndexMap;
use orrery_js::json::Value;
use orrery_js::string;
use orrery_schema::{Function, Schema};

use crate::read_projections::{
    ProjectionDecodeResult, ProjectionRefusal, ProjectionRejectReason, omitted_is_empty, out_of_bounds,
    projection_member, projection_other_major, seq_needs_its_run,
};

pub use crate::generated::mobile::*;

orrery_schema::string_enum! {
    /// What a failed mobile read answers with: a fixed code, one fixed message, and whether to try
    /// again.
    pub enum MobileErrorCode {
        AuthRequired = "AUTH_REQUIRED",
        AuthInvalid = "AUTH_INVALID",
        AuthForbidden = "AUTH_FORBIDDEN",
        ProtocolMessage = "PROTOCOL_MESSAGE",
        RunNotFound = "RUN_NOT_FOUND",
        ArtifactMissing = "ARTIFACT_MISSING",
        MobileUnavailable = "MOBILE_UNAVAILABLE",
        /// This enrollment asked too often (protocol 2.122). Wait, then ask again.
        MobileRateLimited = "MOBILE_RATE_LIMITED",
    }
}

impl MobileErrorCode {
    /// `MOBILE_ERROR_RETRYABLE[code]`.
    pub fn retryable(self) -> bool {
        matches!(self, Self::MobileUnavailable | Self::MobileRateLimited)
    }

    /// `MOBILE_ERROR_MESSAGES[code]`. Fixed words: safe to log, and never shown as content.
    pub fn message(self) -> &'static str {
        match self {
            Self::AuthRequired => "authentication required",
            Self::AuthInvalid => "invalid credentials",
            Self::AuthForbidden => "not permitted",
            Self::ProtocolMessage => "invalid request",
            Self::RunNotFound => "run not found",
            Self::ArtifactMissing => "artifact not found",
            Self::MobileUnavailable => "the mobile read is unavailable; try again",
            Self::MobileRateLimited => "too many requests; try again later",
        }
    }
}

pub struct MobileRenewal<'a> {
    pub enrollment_id: &'a str,
    pub workspace_id: &'a str,
    pub credential_id: &'a str,
    pub nonce: &'a str,
}

/// The exact text a device signs to renew its credential, with the key it enrolled. The first
/// line differs from both pairing messages, so neither of their signatures renews anything. The
/// nonce is the daemon's, fresh for each challenge and good for one answer; the credential id is
/// the one being replaced, so a proof made for one credential does not renew its successor.
pub fn mobile_renew_proof_message(renewal: &MobileRenewal<'_>) -> String {
    [
        "orrery-mobile-renew-v1",
        renewal.enrollment_id,
        renewal.workspace_id,
        renewal.credential_id,
        renewal.nonce,
    ]
    .join("\n")
}

/// The fixed consequence sentences a presentation shows (protocol 2.124). Only `{runId}`,
/// `{workflowId}`, `{optionId}` and (2.172) `{stepName}` are filled in, each an id the command or its
/// phone gate names anyway: never a question, an option's label, a title or anything a run wrote. A
/// client may render the text itself from the key and the target, and must show nothing else as the
/// consequence.
///
/// `AnswerContinue` and `AnswerStop` (2.172) are a phone gate's two answers. Like every phone answer
/// they record the answer and do not resume the run: a device holds no authority to run work, so the
/// run takes the gate's edge when it is resumed on the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileConsequence {
    AnswerRecordOnly,
    AnswerContinue,
    AnswerStop,
    CancelRun,
    LaunchWorkflow,
}

impl MobileConsequence {
    pub const ALL: [Self; 5] = [
        Self::AnswerRecordOnly,
        Self::AnswerContinue,
        Self::AnswerStop,
        Self::CancelRun,
        Self::LaunchWorkflow,
    ];

    /// The key in `MOBILE_CONSEQUENCES`.
    pub fn key(self) -> &'static str {
        match self {
            Self::AnswerRecordOnly => "ANSWER_RECORD_ONLY",
            Self::AnswerContinue => "ANSWER_CONTINUE",
            Self::AnswerStop => "ANSWER_STOP",
            Self::CancelRun => "CANCEL_RUN",
            Self::LaunchWorkflow => "LAUNCH_WORKFLOW",
        }
    }

    fn template(self) -> &'static str {
        match self {
            Self::AnswerRecordOnly => {
                "Record option {optionId} as the answer to the decision waiting in run {runId}. This records the answer only: the run continues when it is resumed on desktop."
            }
            Self::AnswerContinue => {
                "Answer Continue for {stepName} in run {runId} of {workflowId}. When the run is resumed in Orrery on your desktop, it continues past {stepName}."
            }
            Self::AnswerStop => {
                "Answer Stop the run for {stepName} in run {runId} of {workflowId}. When the run is resumed in Orrery on your desktop, it stops at {stepName} and does not finish."
            }
            Self::CancelRun => {
                "Cancel run {runId} and the runs it is waiting on. Work in progress stops. The result shows as requested until the run confirms it."
            }
            Self::LaunchWorkflow => {
                "Start a new run of workflow {workflowId} at the revision your catalog pins, with no launch inputs. It runs as you on this host."
            }
        }
    }

    /// The template with its placeholders filled from `values`. A missing value stays as written.
    pub fn text(self, values: &IndexMap<String, String>) -> String {
        let mut text = String::new();
        let mut rest = self.template();
        // Filled in one pass, so a value that looks like a placeholder is text.
        while let Some((before, after)) = rest.split_once('{') {
            text.push_str(before);
            let Some((field, after)) = after.split_once('}') else {
                text.push('{');
                rest = after;
                continue;
            };
            match values.get(field) {
                Some(value) => text.push_str(value),
                None => text.push_str(&format!("{{{field}}}")),
            }
            rest = after;
        }
        text.push_str(rest);
        text
    }
}

pub struct MobileSignedCommand<'a> {
    pub workspace_id: &'a str,
    pub enrollment_id: &'a str,
    pub command_id: &'a str,
    pub kind: &'a str,
    pub presentation_revision: &'a str,
    pub nonce: &'a str,
    pub target: &'a IndexMap<String, String>,
    pub payload: &'a IndexMap<String, String>,
}

/// The exact bytes (UTF-8) the confirmation key signs for one command: fixed lines joined by `\n`,
/// no trailing newline. The first line is unlike every other message a device key signs, so no
/// pairing or renewal signature is ever a command's. Then the workspace, the enrollment, the
/// command id, the kind, the presentation revision and the daemon's nonce, then one line per
/// member of `target` and of `payload`, each `target.<name> <value>` or `payload.<name> <value>`,
/// ordered by name (names are ASCII, so every language sorts them alike). No value holds a control
/// character, so no line can be read as two.
pub fn mobile_command_signing_message(command: &MobileSignedCommand<'_>) -> String {
    let mut lines = vec![
        "orrery-mobile-command-v1".to_owned(),
        format!("workspace {}", command.workspace_id),
        format!("enrollment {}", command.enrollment_id),
        format!("command {}", command.command_id),
        format!("kind {}", command.kind),
        format!("revision {}", command.presentation_revision),
        format!("nonce {}", command.nonce),
    ];
    for (prefix, fields) in [("target", command.target), ("payload", command.payload)] {
        let mut members: Vec<_> = fields.iter().collect();
        members.sort_unstable();
        lines.extend(
            members
                .into_iter()
                .map(|(name, value)| format!("{prefix}.{name} {value}")),
        );
    }
    lines.join("\n")
}

orrery_schema::string_enum! {
    /// What a packet carries (`MOBILE_PACKET_KINDS`).
    pub enum MobilePacketKind {
        Session = "session",
        Runs = "runs",
        Attention = "attention",
        Artifact = "artifact",
    }
}

impl MobilePacketKind {
    fn schema(self) -> &'static Schema {
        match self {
            Self::Session => &MOBILE_SESSION_PACKET_SCHEMA,
            Self::Runs => &MOBILE_RUNS_PACKET_SCHEMA,
            Self::Attention => &MOBILE_ATTENTION_PACKET_SCHEMA,
            Self::Artifact => &MOBILE_ARTIFACT_PACKET_SCHEMA,
        }
    }
}

/// Validate one decoded packet. With `expected`, a well-formed packet of another kind is refused
/// as `unexpected-kind`: the answer to `mobile.runs` is `runs` and nothing else. The value
/// returned holds only the fields this contract names.
///
/// Passing says the packet is well formed. It does not say it may be shown: the caller still
/// compares `context` with its enrollment and the ids in `data` with what it asked for.
pub fn parse_mobile_packet(value: &Value, expected: Option<MobilePacketKind>) -> ProjectionDecodeResult<Value> {
    if let Some(bounds) = out_of_bounds(value, 0, MOBILE_MAX_DEPTH) {
        return Err(bounds.into());
    }
    let schema = projection_member(Some(value), "schema");
    if projection_other_major(projection_member(schema, "major"), MOBILE_SCHEMA_MAJOR) {
        return Err(ProjectionRejectReason::SchemaMajor.into());
    }
    let Some(kind) = projection_member(Some(value), "kind").and_then(Value::as_str) else {
        return Err(ProjectionRefusal {
            reason: ProjectionRejectReason::Invalid,
            path: Some("kind".to_owned()),
        });
    };
    let Some(kind) = MobilePacketKind::parse(kind) else {
        return Err(ProjectionRejectReason::UnknownKind.into());
    };
    if expected.is_some_and(|expected| kind != expected) {
        return Err(ProjectionRejectReason::UnexpectedKind.into());
    }
    let data = projection_member(Some(value), "data");
    let protocol = projection_member(data, "protocol");
    if kind == MobilePacketKind::Session
        && projection_other_major(projection_member(protocol, "major"), MOBILE_PROTOCOL_MAJOR)
    {
        return Err(ProjectionRejectReason::ProtocolMajor.into());
    }
    let text = projection_member(data, "text").and_then(Value::as_str);
    if kind == MobilePacketKind::Artifact && text.is_some_and(|text| string::byte_len(text) as i64 > MOBILE_TEXT_BYTES)
    {
        return Err(ProjectionRejectReason::TextTooLarge.into());
    }
    Ok(kind.schema().safe_parse(value)?)
}

/// Validate the `params` of a `mobile.invalidated` notification. A refusal is not a reason to
/// ignore the notification: a phone that cannot read one rereads everything.
pub fn parse_mobile_invalidated(value: &Value) -> ProjectionDecodeResult<Value> {
    if let Some(bounds) = out_of_bounds(value, 0, MOBILE_MAX_DEPTH) {
        return Err(bounds.into());
    }
    Ok(MOBILE_INVALIDATED_PARAMS_SCHEMA.safe_parse(value)?)
}

/// `actionable` says exactly whether the presentation holds `member`.
fn is_actionable_with(presentation: &Value, member: &str) -> bool {
    presentation["actionable"] == presentation.get(member).is_some()
}

/// A phone gate comes only with an actionable answer of one of its two options.
fn answers_its_phone_gate(shown: &Value) -> bool {
    let Some(gate) = shown.get("phoneGate") else {
        return true;
    };
    let option = &shown["payload"]["optionId"];
    shown["kind"] == "answer"
        && shown["actionable"] == true
        && (*option == gate["continueOptionId"] || *option == gate["stopOptionId"])
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/mobile.ts#MobileFilesSchema",
        "0c05d1e114819ffb",
        |files| omitted_is_empty(&files["completeness"], &files["items"]),
    ),
    Function::is("protocol/src/mobile.ts#MobileRunSchema", "0eb631813e12022c", |run| {
        omitted_is_empty(&run["detailCompleteness"]["artifacts"], &run["artifacts"])
    }),
    Function::is("protocol/src/mobile.ts#MobileRunSchema.2", "087402f23262ad44", |run| {
        omitted_is_empty(&run["detailCompleteness"]["steps"], &run["steps"])
    }),
    Function::is(
        "protocol/src/mobile.ts#MobileAttentionItemSchema",
        "5aa99556e37e7d11",
        |item| omitted_is_empty(&item["evidence"]["completeness"], &item["evidence"]["artifactIds"]),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileGenericAttentionItemSchema",
        "2af8f84b220dfd6b",
        |source| {
            !source
                .as_str()
                .is_some_and(|source| MOBILE_ATTENTION_SOURCES.contains(&source))
        },
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileArtifactDataSchema",
        "c3d92d45a4e1b1fb",
        |artifact| (artifact["state"] == "available") == artifact.get("text").is_some(),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileInvalidatedParamsSchema",
        "ee5f2287e698ab83",
        |params| params.get("runId").is_none() || params["collection"] != "session",
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileInvalidatedParamsSchema.2",
        "14826140bd8ac890",
        seq_needs_its_run,
    ),
    Function::is("protocol/src/mobile.ts#commandValue", "70a2e114a9e7cc06", |value| {
        value
            .as_str()
            .is_some_and(|value| !value.contains(|char: char| char < ' ' || char == '\u{7f}'))
    }),
    Function::is("protocol/src/mobile.ts#commandFields", "79b9da3e9968ddcc", |fields| {
        fields.as_object().is_some_and(|fields| fields.len() <= 8)
    }),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema",
        "eff28eb545aa0766",
        answers_its_phone_gate,
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema.2",
        "ad4c1e2eb540e73a",
        |shown| omitted_is_empty(&shown["evidence"]["completeness"], &shown["evidence"]["artifactIds"]),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema.3",
        "0cbcee8d1b833733",
        |shown| shown["actionable"] == shown.get("blocked").is_none(),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema.4",
        "290f80a38b8b0f2e",
        |shown| is_actionable_with(shown, "nonce") && is_actionable_with(shown, "expiresAt"),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobilePhoneGateSchema",
        "3c473e7cd73acde2",
        |gate| gate["continueOptionId"] != gate["stopOptionId"],
    ),
    Function::is(
        "protocol/src/mobile.ts#MobilePhoneGateSchema.2",
        "b3cb797e432bacb3",
        |name| {
            name.as_str()
                .is_some_and(|name| name.chars().count() as i64 <= MOBILE_PHONE_GATE_STEP_NAME_LENGTH)
        },
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileAttentionItemSchema.2",
        "ef6e704c56772fe5",
        |item| item.get("phoneGate").is_none() || (item["source"] == "gate" && item["lifetime"] == "durable"),
    ),
];
