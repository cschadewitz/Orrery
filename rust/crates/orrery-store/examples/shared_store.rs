//! The Rust process of rust/conformance/shared-store.mjs, which runs it beside TypeScript processes on
//! one store. The same jobs, under the same names, are in rust/conformance/shared-store/writer.mjs.

use std::io::{BufRead as _, Write as _, stdin, stdout};
use std::time::Duration;

use orrery_base::{ErrorCode, Json, Result, Work, json, node_path};
use orrery_js::json as js;
use orrery_store::{
    ConditionalWriteResult, Lease, LeaseRequest, MemoryAppendOptions, Stores, active_store_switch, begin_store_switch,
    file_stores, hold_store_writer, live_store_writers, owns_claim, owns_lease, with_ownership,
};
use orrery_sys::fs::sync;
use serde::de::DeserializeOwned;

const RUN: &str = "run_01JEXAMP1E0000000000000000";
const AT: &str = "2026-12-01T00:00:00.000Z";

fn typed<T: DeserializeOwned>(value: Json) -> T {
    js::from_value(value).unwrap()
}

fn say(value: &Json) {
    println!("{}", js::stringify(value));
    stdout().flush().unwrap();
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

struct Writer {
    dir: String,
    name: String,
    rounds: i64,
    stores: Stores,
}

impl Writer {
    /// What only one process may do at a time: fails when another one is in it.
    async fn alone(&self, what: &str) -> Result<()> {
        let marker = node_path::join(&[&self.dir, "..", &format!("{what}.inside")]);
        let inside = std::fs::OpenOptions::new().write(true).create_new(true).open(&marker);
        inside.unwrap_or_else(|error| panic!("{} is not alone in {what}: {error}", self.name));
        pause(1).await;
        sync::unlink(&marker)?;
        Ok(())
    }

    async fn append(&self, n: i64) -> i64 {
        let text = format!("{}:{n}", self.name);
        let event = json!({
            "type": "agent.update",
            "runId": RUN,
            "payload": {
                "stepRunId": "step_1",
                "sessionId": "sess_1",
                "update": { "kind": "agent_message_chunk", "text": text },
            },
        });
        self.stores.events.append(typed(event)).await.unwrap().seq
    }

    async fn appends(&self) -> Json {
        let mut seqs = Vec::new();
        for n in 0..self.rounds {
            seqs.push(self.append(n).await);
            let id = format!("{}-{n}", self.name);
            let linked = json!({
                "type": "request.linked",
                "planId": "plan_1",
                "origin": { "kind": "api" },
                "payload": { "requestId": id },
            });
            self.stores.plan.journal.append(typed(linked)).await.unwrap();
            let added =
                json!({ "type": "memory.added", "origin": { "kind": "agent" }, "payload": { "entry": entry(&id) } });
            self.remember(&added).await;
        }
        json!(seqs)
    }

    /// Memory gives up when others keep getting ahead of it, and says to try again.
    async fn remember(&self, added: &Json) {
        let memory = self.stores.memory.as_ref().unwrap();
        loop {
            let options = MemoryAppendOptions::default();
            match memory.append("ws-1", typed(added.clone()), options).await {
                Ok(_) => return,
                Err(error) if error.is(ErrorCode::RetryConflict) => {}
                Err(error) => panic!("{error}"),
            }
        }
    }

    async fn documents(&self) -> Json {
        let requests = &self.stores.requests;
        let versioned = requests.versioned().unwrap();
        let mut conflicts = 0;
        for n in 0..self.rounds {
            requests
                .put(typed(request(&format!("{}-{n}", self.name), "")))
                .await
                .unwrap();
            loop {
                let current = versioned.get_versioned("counter").await.unwrap().unwrap();
                let mut next = current.doc;
                next.body = (next.body.parse::<i64>().unwrap() + 1).to_string();
                match versioned.put_if_version(next, Some(&current.version)).await.unwrap() {
                    ConditionalWriteResult::Written(_) => break,
                    ConditionalWriteResult::Conflict { .. } => conflicts += 1,
                }
            }
        }
        json!(conflicts)
    }

    async fn claims(&self) -> Json {
        let claims = &self.stores.claims;
        let mut lost = 0;
        for n in 0..self.rounds {
            let item = format!("item-{}", n % 3);
            loop {
                let claim = json!({ "workItemId": item, "runId": self.name, "branch": "b", "at": AT });
                if owns_claim(&claims.claim(typed(claim)).await.unwrap(), &self.name, "b") {
                    break;
                }
                lost += 1;
                pause(1).await;
            }
            self.alone(&item).await.unwrap();
            claims.release(&item, &self.name, None).await.unwrap();
        }
        json!(lost)
    }

    async fn acquire(&self, resource: &str) -> Lease {
        let request = LeaseRequest {
            resource: resource.to_owned(),
            holder: self.name.clone(),
            ttl_ms: Some(60_000),
            note: None,
        };
        self.stores.leases.acquire(request).await.unwrap()
    }

    async fn leases(&self) -> Json {
        let leases = &self.stores.leases;
        let mut lost = 0;
        for n in 0..self.rounds {
            let resource = format!("run:{}", n % 3);
            let lease = loop {
                let lease = self.acquire(&resource).await;
                if owns_lease(&lease, &self.name) {
                    break lease;
                }
                lost += 1;
                pause(1).await;
            };
            let what = format!("lease-{}", n % 3);
            with_ownership(&**leases, &lease, async || self.alone(&what).await)
                .await
                .unwrap();
            let renewed = leases.renew(&lease).await.unwrap().expect("the lease is still held");
            leases.release(&renewed).await.unwrap();
        }
        json!(lost)
    }

    /// Hold a lease, its lock and a claim's lock until killed.
    async fn hold(&self) -> Json {
        let lease = self.acquire("run:held").await;
        let claim = json!({ "workItemId": "item-held", "runId": "run-held", "branch": "b", "at": AT });
        self.stores.claims.claim(typed(claim)).await.unwrap();
        let _writer = hold_store_writer(&self.dir, "0.11.0", "held").unwrap();
        let held = async || {
            let forever: Work<'_> = Box::new(|| {
                say(&json!("held"));
                Box::pin(std::future::pending())
            });
            self.stores.claims.release("item-held", "run-held", Some(forever)).await
        };
        with_ownership(&*self.stores.leases, &lease, held).await.unwrap();
        json!(null)
    }

    /// Take over what a killed process held.
    async fn take(&self) -> Json {
        let lease = self.acquire("run:held").await;
        let owned = owns_lease(&lease, &self.name);
        self.stores.claims.release("item-held", "run-held", None).await.unwrap();
        self.stores.leases.release(&lease).await.unwrap();
        json!({ "owned": owned, "writers": live_store_writers(&self.dir).unwrap().len() })
    }

    async fn append_until_killed(&self) -> Json {
        let mut n = 0;
        loop {
            self.append(n).await;
            if n == 5 {
                say(&json!("running"));
            }
            n += 1;
        }
    }

    /// Register as a writer, or announce a switch, until the other process has looked.
    async fn register(&self) -> Json {
        let writer = hold_store_writer(&self.dir, "0.11.0", "daemon").unwrap();
        say(&json!("registered"));
        line();
        writer.release().unwrap();
        let switch = begin_store_switch(&self.dir, "0.11.0").unwrap();
        say(&json!("switching"));
        line();
        switch.end().unwrap();
        json!("done")
    }

    async fn look(&self) -> Json {
        let mut seen = js::to_value(&live_store_writers(&self.dir).unwrap());
        let refused = hold_store_writer(&self.dir, "0.11.0", "look").map(|writer| writer.release().unwrap());
        let switch = js::to_value(&active_store_switch(&self.dir));
        for writer in seen.as_array_mut().unwrap() {
            writer.as_object_mut().unwrap().shift_remove("at");
        }
        json!({ "writers": seen, "switching": !switch.is_null(), "refused": refused.err().map(|error| error.message().to_owned()) })
    }

    async fn read(&self) -> Json {
        let stores = &self.stores;
        let sorted = |mut list: Vec<Json>| {
            list.sort_by_key(js::stringify);
            Json::Array(list)
        };
        let memory = stores.memory.as_ref().unwrap();
        json!({
            "events": js::to_value(&stores.events.read(RUN).await.unwrap()),
            "plan": js::to_value(&stores.plan.journal.read("plan_1").await.unwrap()),
            "memory": js::to_value(&memory.read("ws-1").await.unwrap()),
            "requests": js::to_value(&stores.requests.list().await.unwrap()),
            "claims": sorted(stores.claims.list().await.unwrap().iter().map(js::to_value).collect()),
            "leases": sorted(stores.leases.list().await.unwrap().iter().map(js::to_value).collect()),
        })
    }
}

fn request(id: &str, body: &str) -> Json {
    json!({
        "id": id, "title": "A request", "body": body, "source": { "kind": "api" }, "labels": [], "status": "new",
        "workItemIds": [], "runIds": [], "createdAt": AT, "updatedAt": AT,
    })
}

fn entry(id: &str) -> Json {
    json!({
        "id": format!("mem_{id}"), "kind": "convention", "owner": { "kind": "shared" }, "place": { "kind": "everywhere" },
        "text": id, "why": "why", "sources": [{ "kind": "run", "ref": RUN }], "trust": "inferred", "level": "L1",
        "status": "proposed", "visibility": "private", "validFrom": AT, "supersedes": [], "copies": [],
        "origin": { "kind": "agent" }, "createdAt": AT, "updatedAt": AT,
    })
}

fn line() {
    stdin().lock().read_line(&mut String::new()).unwrap();
}

#[tokio::main(flavor = "local")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [job, dir, name, rounds] = args.as_slice() else {
        panic!("usage: shared_store <job> <store directory> <name> <rounds>");
    };
    let writer = Writer {
        dir: dir.clone(),
        name: name.clone(),
        rounds: rounds.parse().unwrap(),
        stores: file_stores(dir, None, None).unwrap(),
    };
    // All of them start together.
    say(&json!("ready"));
    line();
    let answer = match job.as_str() {
        "appends" => writer.appends().await,
        "documents" => writer.documents().await,
        "claims" => writer.claims().await,
        "leases" => writer.leases().await,
        "hold" => writer.hold().await,
        "take" => writer.take().await,
        "append-until-killed" => writer.append_until_killed().await,
        "register" => writer.register().await,
        "look" => writer.look().await,
        "read" => writer.read().await,
        other => panic!("unknown job {other}"),
    };
    say(&answer);
}
