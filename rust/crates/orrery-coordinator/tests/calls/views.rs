//! coordinator-views-recorded-1974.test.ts, with coordinator-views-recording.ts: the recorded real-model
//! run of a coordinator-designed view (#1974), checked against this build. Every spec in it still
//! validates against the current catalog, and every `proposed` still parses and is what the daemon reads
//! from that call today.

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;

use orrery_base::{Json, JsonObject, json};
use orrery_coordinator::views::read_proposal;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::agent_ui_limits::UI_SPEC_VERSION;
use orrery_protocol::agent_ui_spec::{NewerMinor, validate_ui_spec};
use orrery_protocol::{COORDINATOR_PROPOSED_VIEW_KEY, CoordinatorProposedView};
use orrery_schema::Parse;
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};

use crate::gate::{object, with};
use crate::support::typed;

/// Where the recording is kept, under `packages/protocol/fixtures/agent-ui-v1/`.
const RECORDING_FIXTURE: &str = "recorded/coordinator-views-1974.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Via {
    /// The one card the person approved.
    Card,
    /// A call that approval covered.
    Covered,
}

/// A proposal as the daemon read it: for a card, the action's arguments without `proposed`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposalArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_revision: Option<NonZeroU32>,
    spec: Json,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    addresses: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedProposal {
    via: Via,
    /// The revision it saved.
    revision: NonZeroU32,
    args: ProposalArgs,
    /// The daemon's reading, kept loose here and checked against the current schema below, so a
    /// recording made before a schema change fails as a finding, not as an unreadable file.
    proposed: Json,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecVersion {
    major: i64,
    minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Comment {
    #[serde(skip_serializing_if = "Option::is_none")]
    node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    node_kind: Option<String>,
    text: String,
}

/// What the person said and did, as the test wrote it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    ask: String,
    comment: Comment,
    revise: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedTurn {
    outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedCall {
    turn: u32,
    tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    covered: bool,
}

/// What the test checked, as it found it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordedOutcome {
    cards: u32,
    views: u32,
    latest_revision: u32,
    addressed: bool,
    /// Every assertion of the live case held.
    passed: bool,
}

/// What the capped proxy counted, when the run went through it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    calls: u32,
    refused: u32,
    usd: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Recording {
    issue: i64,
    format: i64,
    recorded_at: String,
    model: String,
    spec_version: SpecVersion,
    person: Person,
    turns: Vec<RecordedTurn>,
    tool_calls: Vec<RecordedCall>,
    proposals: Vec<RecordedProposal>,
    outcome: RecordedOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
}

/// A proposal's arguments with the daemon's reading taken out, as `read_proposal` takes them.
fn proposal_args(args: &JsonObject) -> ProposalArgs {
    let known = ["viewId", "expectedRevision", "spec", "note", "addresses"];
    let kept = args.iter().filter(|(key, _)| known.contains(&key.as_str()));
    typed(Json::Object(
        kept.map(|(key, value)| (key.clone(), value.clone())).collect(),
    ))
}

fn read(args: &ProposalArgs) -> CoordinatorProposedView {
    read_proposal(&object(to_value(args))).expect("a spec that validates")
}

/// What is wrong with a recording against the current build, or nothing: it parses, it is a run that
/// passed (one card, then a covered revision 2 that addresses the comment), every spec in it validates
/// against the current catalog, and every `proposed` parses and is what the daemon reads from its call
/// today.
fn recording_problems(value: &Json) -> Vec<String> {
    let recording: Recording = match from_value(value.clone()) {
        Ok(recording) => recording,
        Err(error) => return vec![error.to_string()],
    };
    let mut problems = Vec::new();
    if (recording.issue, recording.format) != (1974, 1) {
        problems.push("another recording's issue or format".to_owned());
    }
    if !recording.outcome.passed {
        problems.push("the recorded run did not pass".to_owned());
    }
    let proposals = &recording.proposals;
    let cards = proposals.iter().filter(|proposal| proposal.via == Via::Card).count();
    if cards != 1 {
        problems.push(format!("expected exactly one card, found {cards}"));
    }
    if proposals.first().map(|proposal| proposal.via) != Some(Via::Card) {
        problems.push("the first proposal is not the card".to_owned());
    }
    let addresses = |proposal: &&RecordedProposal| {
        let named = proposal.args.addresses.as_ref().is_some_and(|named| !named.is_empty());
        proposal.via == Via::Covered && proposal.revision.get() == 2 && named
    };
    if !proposals.iter().any(|proposal| addresses(&proposal)) {
        problems.push("no covered revision 2 that addresses a comment".to_owned());
    }
    for (index, proposal) in proposals.iter().enumerate() {
        let at = format!("proposals[{index}]");
        if let Err(issues) = validate_ui_spec(&proposal.args.spec, NewerMinor::Refuse) {
            let issues: Vec<String> = issues
                .iter()
                .map(|issue| format!("{}: {}", issue.path, issue.code.as_str()))
                .collect();
            problems.push(format!("{at}.args.spec no longer validates: {}", issues.join("; ")));
        }
        let proposed = match CoordinatorProposedView::parse(&proposal.proposed) {
            Ok(proposed) => proposed,
            Err(error) => {
                problems.push(format!("{at}.proposed no longer parses: {error}"));
                continue;
            }
        };
        // Reported above as a spec that no longer validates.
        let Ok(now) = read_proposal(&object(to_value(&proposal.args))) else {
            continue;
        };
        if now != proposed {
            let now = stringify(&now);
            problems.push(format!(
                "{at}.proposed is not what the daemon reads from its call today: {now}"
            ));
        }
    }
    problems
}

fn fixture(name: &str) -> Json {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../packages/protocol/fixtures/agent-ui-v1");
    parse(&fs::read_to_string(fixtures.join(name)).unwrap()).unwrap()
}

#[test]
fn still_validates_against_the_current_catalog_and_the_proposed_view_schema() {
    assert_eq!(recording_problems(&fixture(RECORDING_FIXTURE)), [""; 0]);
    let manifest = fixture("manifest.json");
    let listed = manifest["recorded"].as_array().unwrap();
    assert!(listed.iter().any(|entry| entry["file"] == RECORDING_FIXTURE));
}

mod the_checker {
    use super::*;
    use pretty_assertions::assert_eq;

    fn spec() -> Json {
        parse(UI_EXAMPLE_SPEC).unwrap()
    }

    /// A run that passed. Built in memory to exercise the checker only; never written as a recording.
    fn passing() -> Recording {
        let card = proposal_args(&object(json!({ "spec": spec() })));
        let revised = proposal_args(&object(json!({
            "viewId": "view_01HZZZZZZZZZZZZZZZZZZZZZZZ",
            "expectedRevision": 1,
            "spec": with(spec(), json!({ "title": "Active work, newest first" })),
            "note": "Newest runs first.",
            "addresses": ["fb_01HZZZZZZZZZZZZZZZZZZZZZZZ"],
        })));
        typed(json!({
            "issue": 1974,
            "format": 1,
            "recordedAt": "2026-12-22T00:00:00.000Z",
            "model": "scripted",
            "specVersion": { "major": UI_SPEC_VERSION.major, "minor": UI_SPEC_VERSION.minor },
            "person": {
                "ask": "show me a dashboard of active work",
                "comment": { "nodeId": "active-table", "text": "x" },
                "revise": "y",
            },
            "turns": [{ "outcome": "waiting" }, { "outcome": "completed" }],
            "toolCalls": [
                { "turn": 0, "tool": "propose_ui_view", "outcome": "pending", "covered": false },
                { "turn": 1, "tool": "propose_ui_view", "outcome": "ok", "covered": true },
            ],
            "proposals": [
                { "via": "card", "revision": 1, "args": to_value(&card), "proposed": to_value(&read(&card)) },
                { "via": "covered", "revision": 2, "args": to_value(&revised), "proposed": to_value(&read(&revised)) },
            ],
            "outcome": { "cards": 1, "views": 1, "latestRevision": 2, "addressed": true, "passed": true },
        }))
    }

    fn problems(recording: &Recording) -> Vec<String> {
        recording_problems(&to_value(recording))
    }

    #[track_caller]
    fn assert_finds(recording: &Recording, expected: &[&str]) {
        let found = problems(recording).join("\n");
        for part in expected {
            assert!(found.contains(part), "no {part:?} in {found}");
        }
    }

    #[test]
    fn accepts_a_run_that_passed_and_still_reads_as_recorded() {
        assert_eq!(problems(&passing()), [""; 0]);
    }

    #[test]
    fn drops_the_daemons_reading_from_the_agents_arguments() {
        let mut args = object(json!({ "spec": spec() }));
        let proposed = to_value(&read(&proposal_args(&args)));
        args.insert(COORDINATOR_PROPOSED_VIEW_KEY.to_owned(), proposed);
        assert_eq!(to_value(&proposal_args(&args)), json!({ "spec": spec() }));
    }

    #[test]
    fn finds_a_spec_the_catalog_no_longer_accepts() {
        let mut recording = passing();
        recording.proposals[0].args.spec = with(spec(), json!({ "root": { "id": "root", "kind": "chart" } }));
        assert_finds(
            &recording,
            &["proposals[0].args.spec no longer validates: ", "unknown-kind"],
        );
    }

    #[test]
    fn finds_a_proposed_the_schema_no_longer_parses_or_that_the_daemon_no_longer_reads_from_the_call() {
        let mut extra = passing();
        extra.proposals[0].proposed["extra"] = json!(true);
        assert_finds(&extra, &["proposals[0].proposed no longer parses"]);
        let mut more = passing();
        let components = more.proposals[0].proposed["components"].as_i64().unwrap();
        more.proposals[0].proposed["components"] = json!(components + 1);
        assert_finds(&more, &["proposals[0].proposed is not what the daemon reads"]);
    }

    #[test]
    fn finds_a_run_that_did_not_pass_asked_twice_or_never_addressed_the_comment() {
        let mut recording = passing();
        recording.outcome.passed = false;
        recording.proposals[1].via = Via::Card;
        let found = problems(&recording);
        for expected in [
            "the recorded run did not pass",
            "expected exactly one card, found 2",
            "no covered revision 2 that addresses a comment",
        ] {
            assert!(found.iter().any(|problem| problem == expected), "{found:?}");
        }
    }

    #[test]
    fn refuses_a_file_that_is_not_a_recording() {
        assert_ne!(recording_problems(&json!({ "issue": 1974 })), [""; 0]);
    }
}
