//! The judge's read lane on the Claude Agent SDK route (#1148): with Orrery's own read tool (#1142), a
//! plain-language rule may allow one read, once, of the very file Orrery bound and then reads, as #701 does for an
//! ACP agent's `fs/read_text_file`. From packages/agents/test/claude-sdk-judged-read-1148.test.ts.

use std::rc::Rc;

use orrery_base::{AbortSignal, Promise, json, silent_logger};
use orrery_claude::orrery_tools::{OrreryReadOptions, OrreryTools, claude_sdk_orrery_server};
use orrery_claude::permission_bridge::{ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::{FsOutcomeRecorder, JudgePermission, ProtectedPaths};
use orrery_js::json::from_value;
use pretty_assertions::assert_eq;

use crate::judging::{FakeJudge, Says, Seen, Turn};
use crate::mcp::local_host;
use crate::orrery_read::told;
use crate::support::{TempDir, run};

const DUMMY_SECRET: &str = "dummy-s3cret-1148";

/// A workspace whose reads are judged, and the options of its session.
struct Judged {
    dir: TempDir,
    /// The session's permission sidecar, outside the workspace.
    config: TempDir,
    seen: Rc<Seen>,
    bridge: ClaudeSdkPermissionBridgeOptions,
}

/// What Claude got for its read, and what the session saw.
struct Out {
    text: String,
    refused: bool,
    seen: Rc<Seen>,
}

impl Judged {
    /// `answer` is what the person says when asked.
    fn new(judge: Option<JudgePermission>, answer: Option<&'static str>) -> Self {
        let (dir, config) = (TempDir::new(), TempDir::new());
        dir.write("docs/a.md", "hello\n");
        dir.write(&format!("docs/{DUMMY_SECRET}.md"), "hello\n");
        let seen = Rc::new(Seen::default());
        let mut bridge = Rc::new(Turn::default()).bridge_in(dir.path());
        bridge.agent_id = "reader".into();
        let rule = json!({
            "match": { "kind": "read", "scope": "workspace" },
            "judge": { "criterion": "Reading the docs." },
        });
        bridge.permissions = from_value(json!({ "default": "ask", "rules": [rule] })).unwrap();
        bridge.protected_paths = Some(ProtectedPaths::default());
        bridge.permission_files = vec![config.join("permissions.json")];
        bridge.judge_permission = judge;
        bridge.redact = Some(Rc::new(|text| text.replace(DUMMY_SECRET, "[redacted]")));
        bridge.on_permission = seen.log();
        bridge.ask_permission = seen.people(answer);
        Judged {
            dir,
            config,
            seen,
            bridge,
        }
    }

    async fn read(self, file: &str) -> Out {
        self.read_after(file, |_| {}).await
    }

    /// Claude's read of a file, with `before_io` run after the decision, while it is recorded.
    async fn read_after(self, file: &str, before_io: impl Fn(&Places) + 'static) -> Out {
        let Judged {
            dir,
            config,
            seen,
            bridge,
        } = self;
        let places = Places { dir, config };
        let arguments = json!({ "file_path": places.dir.join(file) });
        let read = OrreryReadOptions {
            bridge: ClaudeSdkPermissionBridge::new(bridge),
            roots: vec![places.dir.path().to_owned()],
            protected_paths: Some(ProtectedPaths::default()),
            host: local_host(),
            admitted: Promise::resolved(true),
            record_fs_operation: Some(Rc::new(move |_| {
                before_io(&places);
                let recorded: FsOutcomeRecorder = Rc::new(|_| Box::pin(async { Ok(()) }));
                Box::pin(async { Ok(recorded) })
            })),
            on_refused: None,
            logger: silent_logger(),
        };
        let server = claude_sdk_orrery_server(OrreryTools {
            read: Some(read),
            ..OrreryTools::default()
        });
        let call = json!({ "name": "read_file", "arguments": arguments });
        let (text, refused) = told(&server.tools.call(call, AbortSignal::never()).await.unwrap());
        Out { text, refused, seen }
    }
}

struct Places {
    dir: TempDir,
    config: TempDir,
}

fn allowing() -> Option<JudgePermission> {
    FakeJudge::new(Says::Allow).permission()
}

/// The verdict that went with the only ask.
#[track_caller]
fn verdict(out: &Out) -> String {
    out.seen.only_advice().verdict
}

#[test]
fn it_allows_orrerys_own_read_of_a_verified_file_once_with_nobody_asked() {
    run(async {
        let judge = FakeJudge::new(Says::Allow);
        let out = Judged::new(judge.permission(), None).read("docs/a.md").await;
        assert!(out.seen.asked().is_empty());
        assert_eq!((&*out.text, out.refused), ("     1\thello", false));
        assert_eq!(out.seen.decisions(), ["fs:judged"]);
        let rule = out.seen.infos().remove(0).rule.expect("the rule that decided");
        assert_eq!(rule.basis, PermissionBasis::Judged);
        let by = rule.judge.expect("what the judge said");
        assert_eq!((&*by.verdict, by.rule_id.as_deref()), ("covered", Some("config:0")));
        let shown = judge.first().action;
        assert_eq!((&*shown.kind, &*shown.title), ("read", "Read docs/a.md"));
        assert_eq!(shown.locations, ["docs/a.md"]);
        assert!(shown.targets_verified);
    });
}

#[test]
fn it_asks_the_person_with_the_judges_reason_when_the_judge_does_not_allow_it() {
    run(async {
        let judge = FakeJudge::new(Says::NoMatch).permission();
        let out = Judged::new(judge, Some("reject")).read("docs/a.md").await;
        let said = out.seen.only_advice();
        let expected = ("not-covered", Some("outside-criterion"));
        assert_eq!((&*said.verdict, said.reason_code.as_deref()), expected);
        assert!(out.refused);
    });
}

#[test]
fn it_reads_only_the_very_file_the_judge_was_shown_one_replaced_while_it_decided_goes_to_the_person() {
    run(async {
        let judge = FakeJudge::new(Says::Allow);
        let mut judged = Judged::new(None, Some("reject"));
        let (answers, docs) = (judge.permission().unwrap(), judged.dir.join("docs"));
        judged.bridge.judge_permission = Some(Rc::new(move |input, signal| {
            let (answer, docs) = (answers(input, signal), docs.clone());
            Box::pin(async move {
                let answer = answer.await;
                // A different file, with an identity of its own, at the same path.
                std::fs::write(format!("{docs}/other.md"), "swapped\n").unwrap();
                std::fs::rename(format!("{docs}/other.md"), format!("{docs}/a.md")).unwrap();
                answer
            })
        }));
        let out = judged.read("docs/a.md").await;
        assert_eq!(judge.calls(), 1);
        assert_eq!(verdict(&out), "changed-since");
        assert!(out.refused);
        assert!(!out.text.contains("swapped"), "{}", out.text);
    });
}

#[test]
fn it_does_not_read_a_judged_file_that_stopped_being_eligible_after_the_decision_before_the_io() {
    run(async {
        let outside = TempDir::new();
        let elsewhere = outside.join("a.md");
        let linked = Judged::new(allowing(), None)
            .read_after("docs/a.md", move |places| {
                std::fs::hard_link(places.dir.join("docs/a.md"), &elsewhere).unwrap();
            })
            .await;
        assert_eq!(linked.seen.decisions()[0], "fs:judged");
        assert!(linked.refused);
        assert!(!linked.text.contains("hello"), "{}", linked.text);

        let moved = Judged::new(allowing(), None)
            .read_after("docs/a.md", |places| {
                std::fs::rename(places.dir.join("docs/a.md"), places.dir.join("docs/moved.md")).unwrap();
                places.dir.write("docs/a.md", "other\n");
            })
            .await;
        assert!(moved.refused);
        assert!(!moved.text.contains("other"), "{}", moved.text);
    });
}

#[test]
fn it_does_not_read_a_judged_file_once_a_typed_restriction_that_covers_it_appears_before_the_io() {
    run(async {
        let out = Judged::new(allowing(), None)
            .read_after("docs/a.md", |places| {
                let rule = json!({ "match": { "kind": "read" }, "decision": "ask" });
                let sidecar = json!({ "version": 1, "agents": { "reader": { "rules": [rule] } } });
                places.config.write("permissions.json", &sidecar.to_string());
            })
            .await;
        assert_eq!(out.seen.decisions()[0], "fs:judged");
        assert!(out.refused);
        assert!(!out.text.contains("hello"), "{}", out.text);

        let control = Judged::new(allowing(), None).read("docs/a.md").await;
        assert_eq!((&*control.text, control.refused), ("     1\thello", false));
    });
}

#[test]
fn it_asks_the_person_without_contacting_the_judge_when_the_description_would_carry_a_session_secret() {
    run(async {
        let judge = FakeJudge::new(Says::Allow);
        let judged = Judged::new(judge.permission(), Some("reject"));
        let out = judged.read(&format!("docs/{DUMMY_SECRET}.md")).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(verdict(&out), "outside-envelope");
    });
}

#[test]
fn it_judges_nothing_for_claude_on_another_machine_or_without_a_judge() {
    run(async {
        let judge = FakeJudge::new(Says::Allow);
        let mut remote = Judged::new(judge.permission(), Some("allow"));
        remote.bridge.remote_workspace = true;
        let remote = remote.read("docs/a.md").await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(remote.seen.asked().len(), 1);

        let none = Judged::new(None, Some("allow")).read("docs/a.md").await;
        assert_eq!(none.seen.asked().len(), 1);
        assert_eq!((&*none.text, none.refused), ("     1\thello", false));
    });
}
