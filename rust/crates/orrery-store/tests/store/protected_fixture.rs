//! A run's protected records on files, and what may happen to them.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::{buffer, json as js};
use orrery_model::OrreryEventInput;
use orrery_store::{
    ExecutionInputs, ExecutionPayloadReference, ExecutionSensitivity, ExecutionStore, FileExecutionStore,
};
use orrery_sys::fs::{WriteOptions, sync as fs};
use orrery_sys::protected_file::write_private_json;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, typed};

pub const SECRET: &str = "synthetic-only-private-value-7187";
pub const KEY: &str = ".execution-key";
/// Looked for before every read of the key: a store switched to SQLite keeps it there.
pub const OTHER_KEY: &str = ".execution-key.sqlite";

pub const UNREADABLE: &str = "protected execution record or key is missing, invalid or unreadable";
pub const INVALID: &str = "protected execution record is missing or invalid";
pub const UNWRITTEN: &str = "protected execution record or key could not be written safely";

pub fn inputs(run_id: &str) -> ExecutionInputs {
    typed(json!({
        "runId": run_id,
        "workflowId": "private",
        "workflowVersion": "1",
        "vars": { "secret": SECRET, "nested": { "count": 2 } },
        "sensitiveNames": ["secret"],
        "secrets": [SECRET],
    }))
}

pub fn sensitivity(name: &str, secret: &str) -> ExecutionSensitivity {
    typed(json!({ "sensitiveNames": [name], "secrets": [secret] }))
}

pub fn vars_set(run_id: &str, vars: Json) -> OrreryEventInput {
    typed(json!({ "type": "vars.set", "runId": run_id, "payload": { "vars": vars } }))
}

pub fn reference(run_id: &str, r#ref: &str, r#type: &str) -> ExecutionPayloadReference {
    ExecutionPayloadReference {
        run_id: run_id.to_owned(),
        r#ref: r#ref.to_owned(),
        r#type: r#type.to_owned(),
    }
}

pub struct Protected {
    pub root: TempDir,
    pub store: FileExecutionStore,
}

impl Protected {
    pub fn empty() -> Self {
        let root = TempDir::new();
        let store = FileExecutionStore::new(root.path());
        Protected { root, store }
    }

    /// The run `run`, and `count` payloads of it: `event-0`, `event-1` and on.
    pub async fn new(count: usize) -> Self {
        let own = Self::empty();
        own.store.put_inputs(inputs("run")).await.unwrap();
        for own_ref in own.references(count) {
            let vars = json!({ "ref": own_ref.r#ref, "secret": SECRET });
            let input = vars_set("run", vars);
            own.store.put_payload(&own_ref.r#ref, input).await.unwrap();
        }
        own
    }

    pub fn dir(&self) -> String {
        self.root.join("private-execution")
    }

    pub fn path(&self, name: &str) -> String {
        node_path::join(&[&self.dir(), name])
    }

    pub fn references(&self, count: usize) -> Vec<ExecutionPayloadReference> {
        let reference = |n| reference("run", &format!("event-{n}"), "vars.set");
        (0..count).map(reference).collect()
    }

    pub async fn read(&self, count: usize) -> Result<Vec<Json>> {
        self.store.get_payloads(self.references(count)).await
    }

    /// The file of the overlay that was added last.
    pub fn overlay(&self) -> String {
        let names = fs::readdir(self.dir()).unwrap();
        let name = names.iter().find(|name| name.contains(".sensitivity.")).unwrap();
        self.path(name)
    }

    /// Put another record in the place of `name`, sealed with the same key.
    pub async fn reseal(&self, name: &str, record: Json) {
        fs::unlink(self.path(name)).unwrap();
        assert!(write_private_json(&self.dir(), name, &record).await.unwrap());
    }
}

/// What [`Protected::read`] gives when nothing is wrong.
pub fn expected(count: usize) -> Vec<Json> {
    let payload = |n| json!({ "vars": { "ref": format!("event-{n}"), "secret": SECRET } });
    (0..count).map(payload).collect()
}

/// Change one bit where the file is, so that it stays the same file and size.
pub fn flip(path: &str, at: usize) {
    let mut bytes = fs::read_file(path).unwrap();
    bytes[at] ^= 1;
    fs::write_file(path, bytes).unwrap();
}

/// Change the first byte of what is sealed, and keep the envelope whole.
pub fn tamper(path: &str) {
    let mut envelope = js::parse(&fs::read_text(path).unwrap()).unwrap();
    let mut bytes = buffer::from_base64(envelope["ciphertext"].as_str().unwrap());
    bytes[0] ^= 1;
    envelope["ciphertext"] = json!(buffer::to_base64(&bytes));
    fs::write_file(path, js::stringify(&envelope) + "\n").unwrap();
}

/// Another file with the same bytes, where `path` was.
pub fn replace(path: &str, beside: &str) {
    let bytes = fs::read_file(path).unwrap();
    fs::write_file_with(beside, bytes, WriteOptions::mode(0o600)).unwrap();
    fs::rename(beside, path).unwrap();
}

pub fn copy_directory(from: &str, to: &str) {
    fs::mkdir_mode(to, 0o700).unwrap();
    for name in fs::readdir(from).unwrap() {
        let to = node_path::join(&[to, &name]);
        fs::copy_file(node_path::join(&[from, &name]), to, true).unwrap();
    }
}

/// A refusal in one of the fixed messages, which carries nothing of what was protected.
#[track_caller]
pub fn refused<T>(result: Result<T>, message: &str) -> OrreryError {
    let Err(error) = result else {
        panic!("this must be refused: {message}");
    };
    assert!(error.is(ErrorCode::RunState), "{error:?}");
    assert_eq!(error.message(), message);
    let projection = json!({ "diagnostics": { "protectedState": "unavailable" } });
    let projected = [UNREADABLE, INVALID].contains(&message);
    assert_eq!(
        error.details().map(|details| json!(details)),
        projected.then_some(projection)
    );
    assert!(error.cause().is_none());
    assert!(!format!("{error} {error:?}").contains(SECRET));
    error
}
