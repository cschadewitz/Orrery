//! Files that come back from a delegated run (#2543, incubating flag `remote-files`): its binary deliverables,
//! and the pictures its agents showed. From the cases of packages/cli/test/delegation-files-2543.test.ts that
//! go through a proxy and not over SSH.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, Json, Result, json, system_clock};
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, OpenSessionOptions, PromptOptions, TurnContext, TurnDeliverable, TurnResult,
};
use orrery_core::features::only_features;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_delegation::daemon_session::{MediaMs, OpenDaemonSession, open_daemon_session};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{stringify, to_value};
use orrery_model::{AgentMedia, AgentMediaOmitted, AgentType, LocalHost as LocalSpec, OrreryEventPayload, RunStatus};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{Stores, memory_stores};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{local, until};
use tokio::time::{sleep, timeout};

use crate::worker::{Fault, Parent, Worker, agent};

const ON: &[&str] = &["remote-files"];
const MIB: usize = 1_048_576;

/// A PNG's opening and `size` bytes in all, which repeat nowhere near each other.
fn picture(size: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    let mut bytes: Vec<u8> = std::iter::repeat_with(|| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        (x >> 16) as u8
    })
    .take(size)
    .collect();
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    bytes
}

/// A worker that sends files, and one delegated step that takes a picture and a report from it.
struct Step {
    worker: Rc<Worker>,
    parent: Parent,
    /// What the step takes the picture as.
    picture_type: Option<&'static str>,
    said: Rc<RefCell<String>>,
}

impl Step {
    /// The worker's agent leaves `picture`.
    fn taking(picture: &[u8]) -> Self {
        let worker = Worker::start();
        worker.sends_files();
        worker.picture.replace(Some(picture.to_vec()));
        Step {
            worker,
            parent: Parent::new(),
            picture_type: Some("image/png"),
            said: Rc::default(),
        }
    }

    fn turn(&self, attempt: i64) -> TurnContext {
        let deliverable = |kind: &str, file: &str, media_type: Option<&str>| TurnDeliverable {
            kind: kind.to_owned(),
            name: Some(kind.to_owned()),
            path: self.parent.work.join(&format!("out/{file}")).display().to_string(),
            required: kind == "picture",
            media_type: media_type.map(str::to_owned),
        };
        TurnContext {
            step_run_id: format!("run_1_step{attempt}"),
            attempt,
            deliverables: vec![
                deliverable("picture", "picture.png", self.picture_type),
                deliverable("report", "report.md", None),
            ],
            ..self.parent.turn("run_1")
        }
    }

    async fn attempt(
        &self,
        attempt: i64,
        signal: Option<AbortSignal>,
        change: impl FnOnce(&mut OpenDaemonSession),
    ) -> Result<TurnResult> {
        let session = self.parent.open_with(&self.worker, "remote-task", |options| {
            options.remote_name = "Build box".to_owned();
            change(options);
        });
        let session = session.await.unwrap();
        let said = self.said.clone();
        let listening = session.on_update(Box::new(move |update| {
            said.borrow_mut()
                .push_str(update.summary.text.as_deref().unwrap_or_default());
        }));
        let options = PromptOptions {
            timeout_ms: Some(60_000),
            turn: Some(Rc::new(self.turn(attempt))),
            signal,
            ..PromptOptions::default()
        };
        let done = session.prompt("ignored".into(), options).await;
        session.close().await.unwrap();
        drop(listening);
        done
    }

    async fn run(&self) {
        self.attempt(1, None, |_| {}).await.unwrap();
    }

    fn brought(&self) -> Option<Vec<u8>> {
        std::fs::read(self.parent.work.join("out/picture.png")).ok()
    }

    /// What is in the folder of the deliverables.
    fn folder(&self) -> Vec<String> {
        names(&self.parent.work.join("out"))
    }

    /// How many attempts there is a record of, for reading their files later.
    fn recorded(&self) -> usize {
        names(&self.parent.work.join("receipts/steps")).len()
    }

    fn asked_for_files(&self) -> bool {
        let calls = self.worker.calls.borrow();
        calls.iter().any(|call| call.method.starts_with("files."))
    }

    #[track_caller]
    fn assert_said(&self, part: &str) {
        let said = self.said.borrow();
        assert!(said.contains(part), "{said}\nsays {part:?}");
    }
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.collect();
    names.sort_unstable();
    names
}

/// Where each piece that was asked for begins.
fn offsets(worker: &Worker) -> Vec<usize> {
    let read = worker.sent("files.read").into_iter();
    read.map(|params| params["offset"].as_u64().unwrap() as usize).collect()
}

#[test]
fn brings_a_png_back_with_the_hash_the_worker_recorded_asking_for_each_piece_once() {
    let _on = only_features(ON);
    local(async {
        let png = picture(3 * MIB + 17, 1);
        let step = Step::taking(&png);
        step.run().await;
        assert_eq!(step.recorded(), 1);
        assert_eq!(sha256_hex(step.brought().unwrap()), sha256_hex(&png));
        assert_eq!(step.folder(), ["picture.png", "report.md"]);
        assert_eq!(offsets(&step.worker), [0, MIB, 2 * MIB, 3 * MIB]);
        assert!(!step.said.borrow().contains("not brought back"));
    });
}

#[test]
fn goes_on_after_a_dropped_connection_where_it_stopped_and_does_not_start_again() {
    let _on = only_features(ON);
    local(async {
        let png = picture(4 * MIB, 1);
        let step = Step::taking(&png);
        step.worker.next_piece(2 * MIB, Fault::Drop);
        step.worker.next_piece(2 * MIB, Fault::CutAnswer);
        step.run().await;
        assert_eq!(sha256_hex(step.brought().unwrap()), sha256_hex(&png));
        // The third piece was asked for three times, smaller each time; the first two only once.
        let third = 2 * MIB;
        assert_eq!(
            offsets(&step.worker)[..6],
            [0, MIB, third, third, third, third + MIB / 4]
        );
        let reads = step.worker.sent("files.read");
        let lengths: Vec<Json> = reads[2..5].iter().map(|read| read["length"].clone()).collect();
        assert_eq!(lengths, [json!(MIB), json!(MIB / 2), json!(MIB / 4)]);
        assert!(reads.iter().all(|read| read["contentHash"] == json!(sha256_hex(&png))));
        // It was described once: the same version all along.
        assert_eq!(step.worker.sent("files.stat").len(), 1);
    });
}

#[test]
fn brings_nothing_from_a_daemon_in_the_workers_place_after_a_lost_connection() {
    let _on = only_features(ON);
    local(async {
        for (method, offset) in [("files.stat", None), ("files.read", Some(MIB))] {
            for other in ["workspace", "principal"] {
                let step = Step::taking(&picture(3 * MIB, 1));
                step.worker.is_replaced_at(method, offset, other);
                let error = step.attempt(1, None, |_| {}).await.unwrap_err();
                assert!(error.is(ErrorCode::DelegationRefused), "{method} {other}: {error:?}");
                assert_eq!(json!(error.details().unwrap())["reason"], "scope-changed");
                let sent = step.worker.sent_since_replaced();
                assert!(sent.iter().any(|sent| sent == "hello"), "{sent:?}");
                assert!(!sent.iter().any(|sent| sent.starts_with("files.")), "{sent:?}");
                assert_eq!(step.folder(), [""; 0]);
            }
        }
    });
}

#[test]
fn describes_a_file_again_that_the_worker_says_has_changed_but_not_for_ever() {
    let _on = only_features(ON);
    local(async {
        let png = picture(MIB + 1, 1);
        let step = Step::taking(&png);
        step.worker.next_piece(MIB, Fault::Refuse("FILE_CHANGED", "changed"));
        step.run().await;
        assert_eq!(step.brought().unwrap(), png);
        assert_eq!(step.worker.sent("files.stat").len(), 2);

        let step = Step::taking(&png);
        step.worker
            .every("files.read", Fault::Refuse("FILE_CHANGED", "changed"));
        step.attempt(1, None, |_| {}).await.unwrap_err();
        assert_eq!(step.worker.sent("files.stat").len(), 3);
        assert_eq!(step.folder(), [""; 0]);
    });
}

#[test]
fn refuses_a_file_that_is_not_the_one_the_worker_recorded() {
    let _on = only_features(ON);
    local(async {
        let png = picture(1_000, 1);
        let other = picture(1_000, 2);
        let described = |bytes: &[u8]| {
            json!({ "file": {
                "ref": { "kind": "artifact", "artifactId": "pic_of_run_remote_1" }, "name": "picture",
                "mediaType": "image/png", "size": 1_000, "contentHash": sha256_hex(bytes),
            } })
        };
        // Another file is described; or other bytes come for the right one.
        let piece = json!({
            "contentHash": sha256_hex(&png), "offset": 0, "size": 1_000,
            "data": orrery_js::buffer::to_base64(&other),
        });
        for (method, answer, why) in [
            ("files.stat", described(&other), "digest"),
            ("files.read", piece, "the file is not the one described"),
        ] {
            let step = Step::taking(&png);
            step.worker.every(method, Fault::Answer(answer));
            let error = step.attempt(1, None, |_| {}).await.unwrap_err();
            assert!(error.is(ErrorCode::AgentProtocol), "{error:?}");
            assert_eq!(
                error.message(),
                format!("the remote daemon's copy of artifact picture does not match its record ({why})")
            );
            let details = json!({ "profile": "direct", "artifactId": "pic_of_run_remote_1" });
            assert_eq!(json!(error.details().unwrap()), details);
            assert_eq!(step.folder(), [""; 0]);
        }
    });
}

#[test]
fn takes_text_from_an_older_worker_as_today_with_todays_note_for_the_binary_file_and_what_to_do() {
    let _on = only_features(ON);
    local(async {
        let step = Step {
            worker: Worker::start(),
            ..Step::taking(&[])
        };
        step.worker.picture.replace(Some(picture(1_000, 1)));
        step.run().await;
        assert_eq!(step.folder(), ["report.md"]);
        step.assert_said("Build box: artifact picture was not brought back (binary).\n");
        step.assert_said("The Orrery on Build box does not send files.");
        step.assert_said("turn on `remote-files` there");
        // Nothing the worker does not know was asked of it.
        assert!(!step.asked_for_files());
    });
}

#[test]
fn asks_for_no_file_and_says_only_what_it_said_before_with_the_flag_off_here() {
    let _off = only_features(&[]);
    local(async {
        let step = Step::taking(&picture(1_000, 1));
        step.run().await;
        assert_eq!(step.recorded(), 0);
        assert_eq!(step.folder(), ["report.md"]);
        let note = "Build box: artifact picture was not brought back (binary).\n";
        assert!(step.said.borrow().ends_with(note), "{}", step.said.borrow());
        assert!(!step.asked_for_files());
    });
}

#[test]
fn names_the_worker_and_what_to_do_when_its_credential_may_not_read_the_file() {
    let _on = only_features(ON);
    local(async {
        let step = Step::taking(&picture(1_000, 1));
        let refused = Fault::Refuse("AUTH_FORBIDDEN", "principal p_1 lacks x");
        step.worker.every("files.stat", refused);
        step.run().await;
        assert_eq!(step.folder(), ["report.md"]);
        step.assert_said("credential for Build box may not read files there");
        step.assert_said("orrery remote enroll direct --issue");
        assert!(!step.said.borrow().contains("p_1"));
    });
}

#[test]
fn says_why_the_worker_does_not_send_a_file_it_described() {
    let _on = only_features(ON);
    local(async {
        for (reason, why) in [
            ("protected", "it holds a value its run protects"),
            ("gone", "it does not have the file any more"),
            ("tooLarge", "it is larger than the 256 MiB a daemon sends"),
        ] {
            let step = Step::taking(&picture(1_000, 1));
            let omitted = json!({ "omitted": { "reason": reason, "detail": "in the worker's words" } });
            step.worker.every("files.stat", Fault::Answer(omitted));
            step.run().await;
            assert_eq!(step.folder(), ["report.md"]);
            step.assert_said(&format!("Build box does not send it: {why}."));
            assert!(!step.said.borrow().contains("in the worker's words"));
        }
    });
}

#[test]
fn writes_no_picture_where_the_step_takes_text() {
    let _on = only_features(ON);
    local(async {
        let step = Step {
            picture_type: None,
            ..Step::taking(&picture(1_000, 1))
        };
        step.run().await;
        assert_eq!(step.folder(), ["report.md"]);
        step.assert_said("It is image/png, a binary file, and this step takes text there.");
        assert!(!step.asked_for_files());
    });
}

#[test]
fn stops_at_once_when_the_step_is_cancelled_and_leaves_nothing_behind() {
    let _on = only_features(ON);
    local(async {
        let step = Step::taking(&picture(3 * MIB, 1));
        let stop = AbortController::new();
        step.worker.next_piece(MIB, Fault::Hold);
        let began = Instant::now();
        let cancel = async {
            until(|| offsets(&step.worker).len() == 2).await;
            stop.abort_default();
        };
        let (done, ()) = tokio::join!(step.attempt(1, Some(stop.signal()), |_| {}), cancel);
        assert!(done.unwrap_err().is(ErrorCode::Cancelled));
        assert!(began.elapsed() < Duration::from_secs(20));
        assert_eq!(step.folder(), [""; 0]);
        assert_eq!(offsets(&step.worker), [0, MIB]);
    });
}

#[test]
fn gives_up_on_a_worker_that_stops_answering_and_a_retry_of_the_step_brings_the_file_over() {
    let _on = only_features(ON);
    local(async {
        let png = picture(2 * MIB, 1);
        let step = Step::taking(&png);
        step.worker.every_piece(MIB, Fault::Hold);
        let impatient = |options: &mut OpenDaemonSession| {
            options.file_stall_ms = Some(1_500);
            options.call_timeout_ms = Some(400);
        };
        let error = step.attempt(1, None, impatient).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert_eq!(
            error.message(),
            "Build box stopped sending artifact picture. The remote run is finished; a retry of this step brings its files over again."
        );
        assert_eq!(step.folder(), [""; 0]);
        step.worker.answers_again("files.read");
        step.attempt(2, None, |_| {}).await.unwrap();
        assert_eq!(step.brought().unwrap(), png);
        // The finished run's file, not a second run's.
        assert_eq!(step.worker.sent("runs.admit").len(), 1);
        assert_eq!(step.recorded(), 2);
    });
}

#[test]
fn a_file_that_does_not_come_within_the_turns_time_is_that_timeout() {
    let _on = only_features(ON);
    local(async {
        let step = Step::taking(&picture(1_000, 1));
        step.worker.every("files.stat", Fault::Hold);
        let session = step.parent.open(&step.worker, "remote-task").await;
        let options = PromptOptions {
            timeout_ms: Some(1_200),
            turn: Some(Rc::new(step.turn(1))),
            ..PromptOptions::default()
        };
        let error = session.prompt("ignored".into(), options).await.unwrap_err();
        assert!(error.is(ErrorCode::StepTimeout), "{error:?}");
        assert_eq!(
            error.message(),
            "artifact picture did not come from direct within the turn timeout"
        );
    });
}

#[test]
fn a_session_that_is_closed_ends_the_file_it_was_bringing() {
    let _on = only_features(ON);
    local(async {
        let step = Step::taking(&picture(1_000, 1));
        step.worker.every("files.stat", Fault::Hold);
        let session = step.parent.open(&step.worker, "remote-task").await;
        let options = PromptOptions {
            timeout_ms: Some(60_000),
            turn: Some(Rc::new(step.turn(1))),
            ..PromptOptions::default()
        };
        let close = async {
            until(|| !step.worker.sent("files.stat").is_empty()).await;
            session.close().await.unwrap();
        };
        let both = async { tokio::join!(session.prompt("ignored".into(), options), close) };
        let (done, ()) = timeout(Duration::from_secs(20), both).await.unwrap();
        let error = done.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert_eq!(step.folder(), [""; 0]);
    });
}

// ---------------------------------------------------------------- the pictures its agents showed

/// Opens every agent's session on the worker.
struct Opens {
    worker: Rc<Worker>,
    parent: Parent,
    media_ms: Option<MediaMs>,
}

#[async_trait(?Send)]
impl SessionFactory for Opens {
    async fn open(&self, open: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        open_daemon_session(OpenDaemonSession {
            agent: open.agent,
            host: open.host,
            cwd: open.cwd,
            remote_name: "Build box".to_owned(),
            media_ms: self.media_ms,
            ..self.parent.options(&self.worker, "remote-task")
        })
        .await
    }
}

/// What a parent's run with one delegated step left.
struct Ran {
    status: RunStatus,
    stores: Rc<Stores>,
    media: Vec<AgentMedia>,
    omitted: Vec<AgentMediaOmitted>,
    log: String,
}

const HAND_OVER: &str = r#"
id: hand-over
name: Hand over
start: s
inputSchema:
  fields:
    token: { type: string, sensitive: true, required: false }
nodes:
  s: { type: start }
  hand: { type: agent, agent: { id: remote }, prompt: "make them" }
  e: { type: end }
edges: [{ from: s, to: hand }, { from: hand, to: e }]
"#;

/// A worker whose agent shows `pictures`, each in an update of its own.
fn showing(pictures: &[Vec<u8>]) -> Rc<Worker> {
    let worker = Worker::start();
    worker.sends_files();
    worker.shows.replace(pictures.to_vec());
    worker
}

async fn parent_run(
    worker: &Rc<Worker>,
    media_ms: Option<MediaMs>,
    vars: Json,
    during: impl Future<Output = ()>,
) -> Ran {
    let parent = Parent::new();
    let cwd = parent.work.path().display().to_string();
    let agents = AgentRegistry::new(system_clock());
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    agents.add_host(Rc::new(host)).unwrap();
    let mut remote = agent("remote-task");
    remote.r#type = AgentType::OrreryDaemon;
    agents.add_agent(remote).unwrap();
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(HAND_OVER, "hand-over.yaml").unwrap());
    let mut options = OrchestratorOptions::new(
        memory_stores(None),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Opens {
            worker: worker.clone(),
            parent,
            media_ms,
        }),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(cwd)));
    let orchestrator = Orchestrator::new(options);
    let Json::Object(vars) = vars else {
        panic!("vars are an object")
    };
    let started = StartRunOptions {
        workflow_id: Some("hand-over".to_owned()),
        vars: Some(vars),
        ..StartRunOptions::default()
    };
    let run_id = orchestrator.start_run(started, None).await.unwrap();
    let (state, ()) = tokio::join!(orchestrator.run(&run_id), during);
    let state = state.unwrap();
    let events = orchestrator.stores().events.read(&run_id).await.unwrap();
    let updates = || {
        events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::AgentUpdate(said) => Some(said.update.clone()),
            _ => None,
        })
    };
    Ran {
        status: state.run.status,
        stores: orchestrator.stores().clone(),
        media: updates().filter_map(|update| update.media).flatten().collect(),
        omitted: updates().filter_map(|update| update.media_omitted).flatten().collect(),
        log: stringify(&to_value(&events)),
    }
}

/// The ids the worker's own log has for what its agent showed.
fn theirs(worker: &Worker) -> Vec<String> {
    worker.shown.borrow().iter().map(|(id, _)| id.clone()).collect()
}

#[test]
fn copies_the_pictures_of_the_remote_runs_agents_into_the_parents_store_under_ids_of_its_own() {
    let _on = only_features(ON);
    local(async {
        let pictures = [picture(MIB + 5, 7), picture(900, 8)];
        let worker = showing(&pictures);
        let ran = parent_run(&worker, None, json!({}), async {}).await;
        assert_eq!(ran.status, RunStatus::Completed);
        assert_eq!(ran.omitted, []);
        let kept: Vec<_> = ran.media.iter().map(|media| (&*media.media_type, media.size)).collect();
        assert_eq!(kept, [("image/png", MIB as i64 + 5), ("image/png", 900)]);
        for (bytes, media) in pictures.iter().zip(&ran.media) {
            assert_eq!(media.content_hash, sha256_hex(bytes));
            let store = ran.stores.media.as_ref().unwrap();
            assert!(store.read(&media.content_hash).await.unwrap().unwrap() == *bytes);
        }
        // The parent's log names nothing of the worker's.
        assert_eq!(theirs(&worker).len(), 2);
        for id in theirs(&worker) {
            assert!(!ran.log.contains(&id));
        }
    });
}

#[test]
fn takes_no_picture_from_a_daemon_in_the_workers_place_after_a_lost_connection() {
    let _on = only_features(ON);
    local(async {
        let worker = showing(&[picture(MIB + 5, 7)]);
        worker.is_replaced_at("files.read", Some(MIB), "workspace");
        let ran = parent_run(&worker, None, json!({}), async {}).await;
        assert_eq!(ran.media, []);
        assert_eq!(ran.omitted.len(), 1);
        assert_eq!(ran.omitted[0].reason, "notCopied");
        let sent = worker.sent_since_replaced();
        assert!(sent.iter().any(|sent| sent == "hello"), "{sent:?}");
        assert!(!sent.iter().any(|sent| sent.starts_with("files.")), "{sent:?}");
    });
}

#[test]
fn leaves_out_a_picture_that_holds_a_value_the_parent_run_protects() {
    let _on = only_features(ON);
    local(async {
        let token = "tok-2543-sentinel-of-the-parent";
        let worker = showing(&[[&picture(900, 1)[..], token.as_bytes()].concat()]);
        let ran = parent_run(&worker, None, json!({ "token": token }), async {}).await;
        assert_eq!(ran.status, RunStatus::Completed);
        assert_eq!(ran.media, []);
        let omitted = AgentMediaOmitted {
            reason: "protected".to_owned(),
            detail: "A picture was left out: it holds a value this run protects.".to_owned(),
        };
        assert_eq!(ran.omitted, [omitted]);
        let hash = sha256_hex(&worker.shown.borrow()[0].1);
        assert_eq!(ran.stores.media.as_ref().unwrap().read(&hash).await.unwrap(), None);
        assert!(!ran.log.contains(token));
    });
}

#[test]
fn ends_the_step_within_the_bound_when_pictures_do_not_come_and_says_they_were_left_out() {
    let _on = only_features(ON);
    local(async {
        let pictures: Vec<_> = (1..=6).map(|seed| picture(900, seed)).collect();
        let worker = showing(&pictures);
        let holds = worker.clone();
        worker.as_it_passes("files.stat", move || holds.every("files.stat", Fault::Hold));
        let began = Instant::now();
        // Any one may take a minute; all of them together, once the run has ended, one second.
        let bounds = MediaMs {
            item: 60_000,
            after_end: 1_000,
        };
        let ran = parent_run(&worker, Some(bounds), json!({}), async {}).await;
        assert!(began.elapsed() < Duration::from_secs(30));
        assert_eq!(ran.status, RunStatus::Completed);
        assert_eq!(ran.media.len(), 1);
        let omitted = AgentMediaOmitted {
            reason: "notCopied".to_owned(),
            detail: "A picture was left out: it could not be copied from Build box in time or in one piece.".to_owned(),
        };
        assert_eq!(ran.omitted, vec![omitted; 5]);
        for id in theirs(&worker) {
            assert!(!ran.log.contains(&id));
        }
    });
}

#[test]
fn follows_the_remote_run_on_while_a_picture_is_copied_and_gives_one_copy_only_so_long() {
    let _on = only_features(ON);
    local(async {
        let worker = showing(&[picture(900, 1)]);
        worker.slow.set(true);
        worker.every("files.stat", Fault::Hold);
        let bounds = MediaMs {
            item: 500,
            after_end: 60_000,
        };
        let polled = Cell::new(0);
        let during = async {
            until(|| !worker.sent("files.stat").is_empty()).await;
            let before = worker.sent("runs.events").len();
            until(|| worker.sent("runs.events").len() > before + 3).await;
            polled.set(worker.sent("files.stat").len());
            sleep(Duration::from_millis(5)).await;
            worker.end_run("run_remote_1", "succeeded");
        };
        let ran = parent_run(&worker, Some(bounds), json!({}), during).await;
        assert_eq!(polled.get(), 1);
        assert_eq!(ran.status, RunStatus::Completed);
        assert_eq!(ran.omitted.len(), 1);
        assert_eq!(ran.omitted[0].reason, "notCopied");
    });
}

#[test]
fn says_what_to_do_when_the_worker_does_not_send_pictures() {
    let _on = only_features(ON);
    local(async {
        let worker = Worker::start();
        worker.shows.replace(vec![picture(900, 1)]);
        let ran = parent_run(&worker, None, json!({}), async {}).await;
        assert_eq!(ran.status, RunStatus::Completed);
        assert_eq!(
            ran.omitted[0].detail,
            "A picture was left out: Build box did not send it. The Orrery on Build box does not send files. Update it if it is older than this one, and turn on `remote-files` there."
        );
        assert!(worker.sent("files.stat").is_empty());
    });
}

#[test]
fn names_no_picture_with_the_flag_off_here_as_before() {
    let _off = only_features(&[]);
    local(async {
        let worker = showing(&[picture(900, 1)]);
        let ran = parent_run(&worker, None, json!({}), async {}).await;
        assert_eq!(ran.status, RunStatus::Completed);
        assert!(ran.log.contains("[image]"));
        assert!(!ran.log.contains("\"media"));
        assert!(worker.sent("files.stat").is_empty());
    });
}
