use std::future::pending;

use orrery_base::silent_logger;
use orrery_contracts::acp::nd_json_stream;
use orrery_js::json::parse;
use orrery_vectors::{Answer, Case};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

use super::*;

#[derive(serde::Deserialize)]
struct Step {
    line: Option<String>,
    bytes: Option<String>,
    request: Option<String>,
    notify: Option<String>,
    #[serde(default)]
    params: Value,
    close: Option<Value>,
    #[serde(default)]
    end: bool,
}

#[derive(Default)]
struct Heard(RefCell<Vec<Value>>);

impl Heard {
    fn add(&self, what: Value) {
        self.0.borrow_mut().push(what);
    }

    async fn read(&self, path: &str, signal: AbortSignal) -> Result<Value> {
        match path {
            "/ok" => Ok(json!({ "content": "x" })),
            "/nothing" => Ok(Value::Null),
            "/request-error" => Err(RequestError::resource_not_found(Some(path)).into()),
            "/data" => Err(RequestError::new(-32002, "own", Some(json!({ "b": [1, null], "a": 1.5 }))).into()),
            "/json" => Err(OrreryError::plain(r#"{"b":1,"a":[1.0,"é"]}"#)),
            "/text" => Err(OrreryError::plain("plain words")),
            "/empty" => Err(OrreryError::plain("")),
            "/abort" => {
                signal.wait().await;
                Err(AbortReason::Default.to_error())
            }
            "/abort-other" => {
                signal.wait().await;
                Err(OrreryError::plain("stopped"))
            }
            "/abort-late" => {
                signal.wait().await;
                Ok(json!({ "content": "late" }))
            }
            "/not-withdrawn" => Err(AbortReason::Default.to_error()),
            _ => pending().await,
        }
    }
}

#[async_trait(?Send)]
impl Client for Heard {
    fn session_update(&self, notification: SessionNotification) {
        self.add(json!(["update", notification.update.agent_text()]));
    }

    async fn answer(&self, method: &str, params: Option<Value>, signal: AbortSignal) -> Result<Value> {
        match method {
            methods::client::FS_READ_TEXT_FILE => {
                let request = schemas::read_text_file(params)?;
                self.add(json!(["read", request.path]));
                self.read(&request.path, signal).await
            }
            methods::client::FS_WRITE_TEXT_FILE => {
                let request = schemas::write_text_file(params)?;
                self.add(json!(["write", request.path, request.content]));
                Ok(json!({}))
            }
            _ => Err(RequestError::method_not_found(method).into()),
        }
    }
}

/// Until every task has done what it can: nothing here waits for time or another process.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

async fn written(from: &mut DuplexStream) -> Vec<Value> {
    let mut bytes = vec![0; 1 << 20];
    let length = tokio::select! {
        biased;
        length = from.read(&mut bytes) => length.expect("the client's output"),
        () = settle() => 0,
    };
    let text = std::str::from_utf8(&bytes[..length]).expect("text");
    text.split_terminator('\n').map(Value::from).collect()
}

async fn play(case: &Case) -> Answer {
    let steps: Vec<Step> = case.input();
    let (output, mut from_client) = duplex(1 << 20);
    let (to_client, input) = duplex(1 << 20);
    let mut to_client = Some(to_client);
    let heard = Rc::new(Heard::default());
    let stream = nd_json_stream(Box::new(output), Box::new(input));
    let connection = Connection::open(stream, heard.clone(), silent_logger());
    let (closed, hears) = (connection.closed(), heard.clone());
    orrery_base::spawn(async move {
        closed.await;
        hears.add(json!(["closed"]));
    });
    let mut asked = Vec::new();
    for step in steps {
        if let Some(agent) = &mut to_client {
            let line = step.line.map(|line| format!("{line}\n"));
            for text in line.iter().chain(&step.bytes) {
                // The client stops reading once it is closed.
                let _ = agent.write_all(text.as_bytes()).await;
            }
        }
        if step.end {
            to_client = None;
        }
        match step.close {
            Some(Value::String(reason)) => connection.close(Some(OrreryError::plain(reason))),
            Some(_) => connection.close(None),
            None => {}
        }
        if let Some(method) = step.request {
            asked.push(connection.request(&method, step.params));
        } else if let Some(method) = step.notify
            && let (written, hears) = (connection.notify(&method, step.params), heard.clone())
        {
            orrery_base::spawn(async move {
                if let Err(error) = written.await {
                    hears.add(json!([error.message()]));
                }
            });
        }
        settle().await;
    }
    let answers: Vec<Value> = asked
        .iter()
        .map(|answer| match answer.peek() {
            None => Value::Null,
            Some(Ok(result)) => json!({ "result": result }),
            Some(Err(error)) => {
                let mut said = Map::new();
                let request = error.downcast_ref::<RequestError>();
                let name = if request.is_some() { "RequestError" } else { "Error" };
                said.insert("name".to_owned(), name.into());
                if let Some(request) = request {
                    said.insert("code".to_owned(), request.code.into());
                }
                said.insert("message".to_owned(), error.message().into());
                if let Some(data) = request.and_then(|request| request.data.clone()) {
                    said.insert("data".to_owned(), data);
                }
                json!({ "error": said })
            }
        })
        .collect();
    Answer::json(&json!({ "written": written(&mut from_client).await, "heard": *heard.0.borrow(), "answers": answers }))
}

#[test]
fn speaks_as_the_sdk_does() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    orrery_vectors::load("acp/connection.play")
        .check(|case| tokio::task::LocalSet::new().block_on(&runtime, play(case)));
}

/// A stream whose writes fail.
struct Broken;

#[async_trait(?Send)]
impl MessageWriter for Broken {
    async fn write(&self, _message: AnyMessage) -> Result<()> {
        Err(OrreryError::plain("EPIPE"))
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
    async fn abort(&self, _reason: OrreryError) -> Result<()> {
        Ok(())
    }
}

struct Silent;

#[async_trait(?Send)]
impl MessageReader for Silent {
    async fn read(&mut self) -> Result<Option<AnyMessage>> {
        pending().await
    }
}

#[tokio::test]
async fn a_failed_write_closes_the_connection_with_its_error() {
    let work = async {
        let stream = MessageStream {
            readable: Box::new(Silent),
            writable: Rc::new(Broken),
        };
        let connection = Connection::open(stream, Rc::new(Heard::default()), silent_logger());
        let first = connection.request("initialize", json!({}));
        let second = connection.notify("session/cancel", json!({}));
        assert_eq!(first.await.unwrap_err().message(), "EPIPE");
        assert_eq!(second.await.unwrap_err().message(), "EPIPE");
        connection.closed().await;
        let late = connection.request("initialize", json!({}));
        assert_eq!(late.await.unwrap_err().message(), "EPIPE");
    };
    tokio::task::LocalSet::new().run_until(work).await;
}

#[test]
fn reads_a_line_of_json_as_the_agent_wrote_it() {
    let message = parse(r#"{"jsonrpc":"2.0","id":1.0,"result":{"b":1,"a":2}}"#).expect("JSON");
    let Value::Object(message) = message else {
        panic!("not an object")
    };
    let answer = answer_in(&message).expect("a response").expect("a result");
    assert_eq!(js_json::stringify(&answer), r#"{"b":1,"a":2}"#);
}
