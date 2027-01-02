//! `files.stat` and `files.read` over a store that changes (#2534): the bodies held between two pieces,
//! and walks of made-up calls, as TypeScript answers them (rust/vectors/reads/files-made-up.rec.mjs).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, Subscription, json, node_path};
use orrery_core::util::hash::sha256_bytes;
use orrery_model::{Artifact, OrreryEvent, OrreryEventInput};
use orrery_protocol::errors::wire_error;
use orrery_protocol::{ArtifactFileRef, FileOmitted, FileRef, FilesReadParams};
use orrery_reads::ReadModel;
use orrery_reads::files::FileCall;
use orrery_reads::files::prepared_bodies::{Body, Prepared, PreparedBodies};
use orrery_store::*;
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::Answer;
use serde::Deserialize;

use crate::support::{ReadOnly, stores_over};

fn artifact_ref(id: &str) -> FileRef {
    FileRef::Artifact(ArtifactFileRef {
        artifact_id: id.to_owned(),
    })
}

const RUN: &str = "run_files";
const HIDDEN: &str = "run_hidden";

/// Bytes as `rust/tools/vectors/codec.mjs` writes them.
#[derive(Clone, Deserialize)]
#[serde(from = "Written")]
struct Bytes(Vec<u8>);

#[derive(Deserialize)]
struct Written {
    v: String,
}

impl From<Written> for Bytes {
    fn from(Written { v }: Written) -> Self {
        Bytes(STANDARD.decode(v).unwrap())
    }
}

#[test]
fn bodies_are_held_and_let_go_between_two_pieces() {
    #[derive(Deserialize)]
    struct Input {
        max: usize,
        calls: Vec<Call>,
    }
    #[derive(Deserialize)]
    struct Call {
        key: String,
        revision: String,
        size: usize,
        omitted: Option<String>,
        #[serde(default)]
        fails: bool,
        #[serde(default)]
        forget: bool,
    }
    orrery_vectors::load("reads/files-made-up.prepared").check(|case| {
        let Input { max, calls } = case.input();
        let answers = local(async move {
            let held = PreparedBodies::new(max, 60_000_000);
            let mut answers = Vec::new();
            for call in calls {
                if call.forget {
                    held.forget(&call.key);
                    answers.push(json!(["forgotten", held.held_bytes()]));
                    continue;
                }
                let made = Rc::new(Cell::new(false));
                let version = format!("{} {}", call.key, call.revision);
                let prepare = {
                    let (made, version) = (made.clone(), version.clone());
                    async move || {
                        made.set(true);
                        if call.fails {
                            return Err(OrreryError::new(ErrorCode::ArtifactInvalid, "made to fail"));
                        }
                        Ok(match call.omitted {
                            Some(reason) => Prepared::Omitted(FileOmitted {
                                reason: serde_json::from_value(json!(reason)).unwrap(),
                                detail: version,
                            }),
                            None => Prepared::Body(Body {
                                bytes: vec![0; call.size].into(),
                                content_hash: version,
                                media_type: "text/plain".into(),
                                ..Body::default()
                            }),
                        })
                    }
                };
                let answer = match held.get(&call.key, &call.revision, prepare).await {
                    Ok(Prepared::Omitted(omitted)) => omitted.detail,
                    Ok(Prepared::Body(body)) => body.content_hash,
                    Err(error) => error.code().as_str().to_owned(),
                };
                let made = if made.get() { "made" } else { "held" };
                answers.push(json!([made, answer, held.held_bytes()]));
            }
            answers
        });
        Answer::json(&answers)
    });
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    put: Option<String>,
    body: Option<Bytes>,
    name: Option<String>,
    path: Option<String>,
    media_type: Option<String>,
    size: Option<i64>,
    run: Option<String>,
    stat: Option<String>,
    read: Option<String>,
    offset: Option<i64>,
    length: Option<i64>,
    hash: Option<String>,
    #[serde(default)]
    during: Vec<Step>,
    when: Option<String>,
    /// A protected value: any JSON, `null` not among them.
    protect: Option<Json>,
    lose: Option<String>,
    write: Option<String>,
    with: Option<Bytes>,
}

/// The stores of one walk, which change while a body is read where a step says so.
struct Changing {
    artifacts: Rc<dyn ArtifactStore>,
    execution: Rc<InMemoryExecutionStore>,
    /// Where the bodies are, for a store on disk.
    blobs: Option<String>,
    bodies: HashMap<String, Vec<u8>>,
    during: RefCell<Vec<Step>>,
    reads: Cell<usize>,
    written: Cell<u32>,
}

impl Changing {
    async fn change(&self, step: &Step) {
        let path = |id: &str| {
            let blobs = self.blobs.as_deref().unwrap();
            node_path::join(&[blobs, &sha256_bytes(&self.bodies[id])])
        };
        if let Some(value) = &step.protect {
            let secrets = vec![value.clone()];
            if self.execution.get_inputs(RUN).await.unwrap().is_some() {
                let more = ExecutionSensitivity {
                    sensitive_names: Vec::new(),
                    secrets,
                };
                self.execution.add_sensitivity(RUN, more).await.unwrap();
            } else {
                let inputs = json!({
                    "runId": RUN, "workflowId": "w", "workflowVersion": "1",
                    "vars": {}, "sensitiveNames": [], "secrets": secrets,
                });
                let inputs: ExecutionInputs = serde_json::from_value(inputs).unwrap();
                self.execution.put_inputs(inputs).await.unwrap();
            }
        } else if let Some(id) = &step.lose {
            _ = std::fs::remove_file(path(id));
        } else if let Some(id) = &step.write {
            std::fs::write(path(id), &step.with.as_ref().unwrap().0).unwrap();
            // As the recorder does: the clock of a file system may stand still between two writes.
            self.written.set(self.written.get() + 1);
            let at = f64::from(self.written.get());
            orrery_sys::fs::utimes(path(id), at, at).await.unwrap();
        }
    }
}

#[async_trait(?Send)]
impl ArtifactStore for Changing {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.artifacts.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.artifacts.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.artifacts.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.reads.set(self.reads.get() + 1);
        let now = self.during.take();
        let of = |when: &'static str| now.iter().filter(move |step| step.when.as_deref() == Some(when));
        for step in of("before") {
            self.change(step).await;
        }
        let bytes = self.artifacts.bytes(id).await?;
        for step in of("after") {
            self.change(step).await;
        }
        Ok(bytes)
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.artifacts.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.artifacts.list(query).await
    }
}

/// The logs of runs: one of them may not be read.
struct Events;

#[async_trait(?Send)]
impl EventStore for Events {
    async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
        unimplemented!()
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        if run_id == HIDDEN {
            return Err(OrreryError::new(ErrorCode::RunNotFound, "this history is not readable"));
        }
        Ok(Vec::new())
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        unimplemented!()
    }
    fn subscribe(&self, _: EventListener, _: EventFilter) -> Subscription {
        unimplemented!()
    }
}

fn artifact(id: &str, step: &Step, body: &[u8]) -> Artifact {
    let mut artifact = json!({
        "id": id,
        "kind": "generic",
        "name": step.name,
        "mediaType": step.media_type,
        "contentHash": sha256_bytes(body),
        "size": step.size.unwrap_or(body.len() as i64),
        "version": 1,
        "producedBy": { "runId": step.run.as_deref().unwrap_or(RUN), "stepRunId": "s", "agentId": "claude" },
        "parents": [],
        "data": {},
        "createdAt": "2026-01-05T09:00:00.000Z",
    });
    if let Some(path) = &step.path {
        artifact["path"] = json!(path);
    }
    serde_json::from_value(artifact).unwrap()
}

async fn walk(disk: bool, steps: Vec<Step>) -> Vec<Json> {
    let workspace = disk.then(TempWorkspace::new);
    let dir = workspace
        .as_ref()
        .map(|workspace| workspace.path().to_str().unwrap().to_owned());
    let stores = Rc::new(Changing {
        artifacts: match &dir {
            Some(dir) => Rc::new(FileArtifactStore::new(dir, None)),
            None => Rc::new(InMemoryArtifactStore::default()),
        },
        execution: Rc::new(InMemoryExecutionStore::new()),
        blobs: dir.as_deref().map(|dir| node_path::join(&[dir, "artifacts", "blobs"])),
        bodies: steps
            .iter()
            .filter_map(|step| Some((step.put.clone()?, step.body.clone()?.0)))
            .collect(),
        during: RefCell::default(),
        reads: Cell::default(),
        written: Cell::default(),
    });
    let clock = FakeClock::new();
    let artifacts: Rc<dyn ArtifactStore> = stores.clone();
    let execution: Rc<dyn ExecutionStore> = stores.execution.clone();
    let over = Stores {
        artifacts,
        execution,
        ..stores_over(Rc::new(Events), &clock)
    };
    let files = ReadModel::new(Rc::new(ReadOnly::over(over, &clock)), None).files;
    let mut described = HashMap::new();
    let mut answers = Vec::new();
    for step in steps {
        *stores.during.borrow_mut() = step.during.clone();
        stores.reads.set(0);
        let answer: Result<Json> = async {
            if let Some(id) = &step.put {
                let body = step.body.clone().unwrap().0;
                stores.put(artifact(id, &step, &body), body).await?;
                Ok(Json::Null)
            } else if let Some(id) = &step.stat {
                let found = files.stat(artifact_ref(id), FileCall::default()).await?;
                if let Some(file) = &found.file {
                    described.insert(id.clone(), file.content_hash.clone());
                }
                Ok(json!(found))
            } else if let Some(id) = &step.read {
                let hash = step.hash.clone().or_else(|| described.get(id).cloned());
                let read = FilesReadParams {
                    r#ref: artifact_ref(id),
                    content_hash: hash.unwrap_or_else(|| "0".repeat(64)),
                    offset: step.offset.unwrap(),
                    length: step.length.unwrap(),
                };
                Ok(json!(files.read(read, FileCall::default()).await?))
            } else {
                stores.change(&step).await;
                Ok(Json::Null)
            }
        }
        .await;
        let answer = answer.unwrap_or_else(|error| {
            let error = wire_error(&error);
            let mut says = error.message;
            if let Some(dir) = &dir {
                says = says.replace(dir.as_str(), "<dir>");
            }
            let mut answer = json!({ "error": error.code, "says": says });
            if let Some(details) = error.details {
                answer["details"] = json!(details);
            }
            answer
        });
        if !answer.is_null() {
            answers.push(json!([answer, stores.reads.get()]));
        }
    }
    answers
}

#[test]
fn a_file_is_sent_as_it_is_now_or_not_at_all() {
    #[derive(Deserialize)]
    struct Input {
        disk: bool,
        steps: Vec<Step>,
    }
    orrery_vectors::load("reads/files-made-up.walk").check_values(|case| {
        let Input { disk, steps } = case.input();
        Answer::json(&local(walk(disk, steps)))
    });
}
