//! What a connection of each kind of caller is answered, sent and never sent, against the TypeScript
//! daemon's: `rust/vectors/server/sockets.rec.mjs`.

use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_vectors::{load, recorded_here};
use serde::Deserialize;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::configuration::Given;
use crate::moves::{Happening, happen};
use crate::reads::{difference, report};
use crate::support::{Arrived, Client, request, run};
use crate::world::{Opened, Opening, World, open};

#[derive(Deserialize)]
struct Script {
    caller: String,
    /// Over the workspace of `configuration`.
    #[serde(default)]
    workspace: bool,
    #[serde(rename = "revalidateMs")]
    revalidate_ms: Option<u64>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    ask: Option<(String, Json)>,
    /// A configuration that the owner writes meanwhile.
    config: Option<String>,
    /// The owner has the saved configuration be in force meanwhile.
    #[serde(default)]
    apply: bool,
    /// An agent that the owner pings meanwhile.
    ping: Option<String>,
    #[serde(flatten)]
    what: Happening,
}

/// How long a frame may take that the TypeScript sent, and how long nothing must come after the last. As in the
/// recorder, longer than output is held together, or a frame takes to pass the gate.
const PATIENCE: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(150);

/// One connection, and what came over it since it was last looked at.
struct Connection {
    client: Client,
    asked: i64,
    answer: Option<Json>,
    ended: Option<Json>,
    over: bool,
}

impl Connection {
    /// Waits for one more frame, or for the end. False when neither came in time.
    async fn hear(&mut self, wait: Duration) -> bool {
        if self.over {
            return false;
        }
        match timeout(wait, self.client.next()).await {
            Err(_) => return false,
            Ok(Arrived::Notification) => {}
            Ok(Arrived::Response(answer)) => self.answer = Some(answer),
            Ok(Arrived::Closed(frame)) => {
                self.ended = Some(json!(frame));
                self.over = true;
            }
        }
        true
    }

    /// Waits for a while in which nothing came, and which itself was on time: on a busy machine a late one says
    /// nothing, and what is late would be told of the next step.
    async fn quiet(&mut self) {
        let mut waits = 0;
        while waits < 20 {
            let since = Instant::now();
            if self.hear(QUIET).await {
                continue;
            }
            if since.elapsed() < QUIET * 3 / 2 {
                return;
            }
            waits += 1;
        }
    }
}

async fn write_config(opened: &Opened, owner: &str, text: &str) -> Json {
    let read = opened
        .call_as(Some(owner), "config.get", &json!({ "flatSchema": false }))
        .await;
    let revision = &read["result"]["config"]["revision"];
    let params = json!({ "document": "config", "expectedRevision": revision, "text": text });
    let set = opened.call_as(Some(owner), "config.set", &params).await;
    let written = set.get("result").map(|result| result["written"].clone());
    written.unwrap_or_else(|| set["error"]["code"].clone())
}

async fn apply_config(opened: &Opened, owner: &str) -> Json {
    let read = opened
        .call_as(Some(owner), "config.get", &json!({ "flatSchema": false }))
        .await;
    let params = json!({
        "expectedRevision": read["result"]["config"]["revision"],
        "expectedGeneration": read["result"]["generation"]["activeGeneration"],
    });
    let applied = opened.call_as(Some(owner), "config.apply", &params).await;
    applied["result"]["outcome"].clone()
}

async fn play(world: &World, script: Script, recorded: &[Json]) -> Vec<Json> {
    let opening = Opening {
        control: true,
        workspace: script.workspace.then(|| Given::recorded().files),
        revalidate_ms: script.revalidate_ms,
        ..Opening::default()
    };
    let opened = open(world, &script.caller, opening).await;
    let owner = opened
        .credentials
        .issue(world.callers["owner"].options())
        .await
        .unwrap();
    let mut connection = Connection {
        client: Client::open_as(&opened.daemon, &opened.issued.token).await,
        asked: 0,
        answer: None,
        ended: None,
        over: false,
    };
    let mut told = Vec::new();
    for (step, recorded) in script.steps.into_iter().zip(recorded) {
        let mut tells = json!({});
        opened.events.take();
        let mut asked = None;
        let by_owner = step.config.is_some() || step.apply || step.ping.is_some();
        if let Some((method, params)) = step.ask {
            connection.asked += 1;
            let mut envelope = request(connection.asked, &method, params);
            if let Some(id) = envelope["params"].get_mut("subscriptionId") {
                *id = json!(opened.subscription_id(id.as_str().unwrap()));
            }
            if !connection.over {
                connection.client.send(Message::text(stringify(&envelope))).await;
                while connection.answer.is_none() && connection.hear(PATIENCE).await {}
            }
            if let Some(mut answer) = connection.answer.take() {
                assert_eq!(answer["id"], json!(connection.asked));
                opened.settle(&mut answer, "");
                for part in ["result", "error"] {
                    if let Some(part_of) = answer.get(part) {
                        tells[part] = part_of.clone();
                    }
                }
            }
            asked = Some(method);
        } else if let Some(text) = step.config {
            tells["written"] = write_config(&opened, &owner.token, &text).await;
        } else if step.apply {
            tells["outcome"] = apply_config(&opened, &owner.token).await;
        } else if let Some(agent) = step.ping {
            let params = json!({ "agentId": agent });
            opened.call_as(Some(&owner.token), "agents.ping", &params).await;
        } else {
            happen(&opened, step.what);
        }
        // Everything the TypeScript sent, and then nothing more.
        let count = |of: &Json| of.get("heard").and_then(Json::as_array).map_or(0, Vec::len);
        let ends = recorded.get("ended").is_some();
        while (connection.client.notifications.len() < count(recorded) || (ends && connection.ended.is_none()))
            && connection.hear(PATIENCE).await
        {}
        let since = Instant::now();
        let read = recorded
            .get("read")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        while opened.events.asked() != read && since.elapsed() < PATIENCE {
            connection.hear(Duration::from_millis(1)).await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        connection.quiet().await;
        let heard = std::mem::take(&mut connection.client.notifications);
        if !heard.is_empty() {
            let mut heard: Json = heard
                .iter()
                .map(|message| json!([message["method"], message["params"]]))
                .collect();
            opened.settle(&mut heard, "");
            tells["heard"] = heard;
        }
        if let Some(ended) = connection.ended.take() {
            tells["ended"] = ended;
        }
        let audited = opened.records(asked.as_deref());
        if !audited.is_empty() && !by_owner {
            tells["audited"] = json!(audited);
        }
        let read = opened.events.take();
        if !read.is_empty() {
            tells["read"] = Json::Object(read);
        }
        told.push(tells);
    }
    opened.close().await;
    told
}

#[test]
fn a_connection_hears_and_is_refused_the_same() {
    // The files that changed are named with their paths.
    if !recorded_here("server/sockets") {
        return;
    }
    let world = World::recorded();
    let vectors = load("server/sockets.scripts");
    // Each has a daemon of its own, so all of them wait at once.
    let plays = vectors.cases().iter().map(|case| async {
        let recorded: Vec<Json> = case.answer.output();
        let script: Json = case.input();
        let told = play(&world, case.input(), &recorded).await;
        let mut differences = Vec::new();
        for (index, (recorded, told)) in recorded.iter().zip(&told).enumerate() {
            if recorded != told {
                let step = stringify(&script["steps"][index]);
                differences.push(format!("{}: {step}\n{}", case.name, difference(recorded, told)));
            }
        }
        differences
    });
    let differences = run(futures_util::future::join_all(plays)).concat();
    report(&differences);
}
