//! `JournalPeerService` against what the TypeScript answers to the same made-up lists of calls
//! (rust/vectors/peers/service.rec.mjs, which says how a call is written down).

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, Clock, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, Subscription, json};
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::peers::*;
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::*;
use orrery_peers::*;
use orrery_store::{InMemoryMailboxJournal, MailboxAppendOptions, MailboxAppendResult, MailboxDecide, MailboxJournal};
use orrery_testkit::{local_paused, settle};
use orrery_vectors::Answer;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::time::{Duration, Instant, sleep};

use super::support::{T0, limits_of, start};

/// The walk's time: what Tokio's stopped clock says has passed, and how far the clock was set.
struct WalkClock {
    began: Instant,
    shifted: Cell<i64>,
}

impl Clock for WalkClock {
    fn now(&self) -> i64 {
        T0 + i64::try_from(self.began.elapsed().as_millis()).unwrap() + self.shifted.get()
    }
}

/// The journal under the service, with the random half of every new message's and claim's id made
/// from the place it takes, as in the recorder.
struct NamedJournal {
    inner: InMemoryMailboxJournal,
    names: Rc<RefCell<HashMap<String, String>>>,
    /// Fail as a journal that cannot be read.
    broken: Cell<bool>,
}

impl NamedJournal {
    /// Let calls made at once take turns, as a promise does and a store on disk.
    async fn reach(&self) -> Result<()> {
        tokio::task::yield_now().await;
        match self.broken.get() {
            true => Err(OrreryError::plain("the journal cannot be read")),
            false => Ok(()),
        }
    }
}

#[async_trait(?Send)]
impl MailboxJournal for NamedJournal {
    fn durable(&self) -> bool {
        self.inner.durable()
    }

    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult> {
        self.reach().await?;
        let (names, scope) = (self.names.clone(), scope_id.to_owned());
        let named = move |state: &PeerScopeState| {
            let name = |id: &mut String| {
                let made = keyed_id(IdPrefix::PeerMessage, &[&scope, &state.next_seq.to_string()]);
                let named = format!("{}{}", &id[..14], &made[4..20]);
                names.borrow_mut().insert(std::mem::replace(id, named.clone()), named);
            };
            let mut event = decide(state)?;
            match &mut event {
                Some(PeerEvent::MessageAdmitted(admitted)) => name(&mut admitted.envelope.message_id),
                Some(PeerEvent::MessageClaimed(claimed)) => name(&mut claimed.claim_id),
                _ => {}
            }
            Ok(event)
        };
        self.inner.append(scope_id, Rc::new(named), options).await
    }

    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>> {
        self.inner.read(scope_id).await
    }

    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>> {
        self.reach().await?;
        self.inner.state(scope_id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
}

/// `value` with the ids the journal gave in place of the ones the service made.
fn renamed(names: &HashMap<String, String>, value: Json) -> Json {
    match value {
        Json::String(text) => Json::String(names.get(&text).cloned().unwrap_or(text)),
        Json::Array(items) => items.into_iter().map(|item| renamed(names, item)).collect(),
        Json::Object(map) => Json::Object(map.into_iter().map(|(key, item)| (key, renamed(names, item))).collect()),
        other => other,
    }
}

/// Fields sorted by name, what is keyed by data as pairs, and long text as its length and digest.
fn canonical(value: Json, key: &str) -> Json {
    match value {
        Json::String(text) if orrery_js::string::len(&text) > 1_000 => {
            let units = orrery_js::string::len(&text);
            json!(format!("{units} units, sha256 {}", &sha256(&text)[..16]))
        }
        Json::Array(items) => items.into_iter().map(|item| canonical(item, "")).collect(),
        Json::Object(map) => match key {
            "participants" | "messages" | "deliveries" | "nextRecipientSeq" | "idempotency" => (map.into_iter())
                .map(|(id, item)| json!([id, canonical(item, "")]))
                .collect(),
            _ => {
                let mut fields: Vec<_> = map.into_iter().collect();
                fields.sort_by(|(a, _), (b, _)| orrery_js::string::compare(a, b));
                let fields = fields.into_iter().map(|(name, item)| {
                    let item = canonical(item, &name);
                    (name, item)
                });
                Json::Object(fields.collect())
            }
        },
        other => other,
    }
}

/// `value` as JSON with each peer id as its prefix and number, and the ids themselves once.
fn shortened(value: &Json) -> String {
    let text = stringify(value);
    let word = |byte: Option<&u8>| byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    let id_at = |at: usize| {
        let id = text.get(at..at + 30)?;
        let prefixed = ["psc_", "ppt_", "msg_", "pcl_"]
            .iter()
            .any(|prefix| id.starts_with(prefix));
        let base32 = |byte: u8| byte.is_ascii_digit() || byte.is_ascii_uppercase() && !b"ILOU".contains(&byte);
        let bytes = text.as_bytes();
        let whole = !word(at.checked_sub(1).and_then(|before| bytes.get(before))) && !word(bytes.get(at + 30));
        (prefixed && whole && id.bytes().skip(4).all(base32)).then_some(id)
    };
    let mut ids: Vec<&str> = Vec::new();
    let (mut out, mut done) = (String::new(), 0);
    for (at, _) in text.match_indices(['p', 'm']) {
        if let Some(id) = id_at(at) {
            let number = ids.iter().position(|known| *known == id).unwrap_or_else(|| {
                ids.push(id);
                ids.len() - 1
            });
            out += &text[done..at];
            out += &format!("{}:{number}", &id[..3]);
            done = at + 30;
        }
    }
    out += text[done..].strip_suffix('}').unwrap();
    format!("{out},\"ids\":{}}}", stringify(&ids))
}

/// A field that is left out when it is `None`.
fn put<T: serde::Serialize>(object: &mut Json, name: &str, value: Option<T>) {
    if let Some(value) = value {
        object[name] = to_value(&value);
    }
}

fn change_json(change: &PeerChange) -> Json {
    json!({ "scopeId": change.scope_id, "seq": change.seq })
}

fn record_json(record: &PeerMessageRecord) -> Json {
    let mut out = json!({ "envelope": to_value(&*record.envelope), "deliveries": to_value(&record.deliveries) });
    put(&mut out, "admittedAt", record.admitted_at.as_ref());
    put(&mut out, "endedAt", record.ended_at.as_ref());
    out
}

/// A folded scope. The envelopes are in the events.
fn state_json(state: &PeerScopeState) -> Json {
    let keyed = |entries: &mut dyn Iterator<Item = (String, Json)>| Json::Object(entries.collect());
    let key_json = |held: &PeerIdempotencyRecord| {
        let (message_id, content_hash) = (&held.message_id, &held.content_hash);
        let mut out = json!({ "messageId": message_id, "contentHash": content_hash, "retentionMs": held.retention_ms });
        put(&mut out, "forgetAfter", held.forget_after.as_ref());
        out
    };
    let mut out = json!({
        "nextSeq": state.next_seq,
        "participants": keyed(&mut state.participants.iter().map(|(id, p)| (id.clone(), to_value(&**p)))),
        "messages": keyed(&mut state.messages.iter().map(|(id, message)| {
            let mut record = record_json(message);
            record.as_object_mut().unwrap().shift_remove("envelope");
            (id.clone(), record)
        })),
        "nextRecipientSeq": to_value(&*state.next_recipient_seq),
        "idempotency": keyed(&mut state.idempotency.iter().map(|(id, keys)| {
            (id.clone(), keyed(&mut keys.iter().map(|(key, held)| (key.clone(), key_json(held)))))
        })),
        "admittedCount": state.admitted_count,
    });
    put(&mut out, "scope", state.scope.as_ref());
    put(&mut out, "lastAt", state.last_at.as_ref());
    out
}

fn page_json<T>(page: &PeerPage<T>, item: impl Fn(&T) -> Json) -> Json {
    let mut out = json!({ "items": page.items.iter().map(item).collect::<Vec<_>>() });
    put(&mut out, "nextCursor", page.next_cursor.as_ref());
    out
}

fn entry_json(entry: &PeerDirectoryEntry) -> Json {
    let mut out = json!({
        "participantId": entry.participant_id,
        "label": entry.label,
        "groups": entry.groups,
        "deliveryMode": entry.delivery_mode,
        "presence": entry.presence,
        "steer": entry.steer,
        "receives": entry.receives,
    });
    put(&mut out, "role", entry.role.as_ref());
    put(&mut out, "nodeId", entry.node_id.as_ref());
    out
}

fn handed_json(messages: &[PeerHandedMessage]) -> Json {
    let handed = messages.iter().map(|message| {
        let mut sender = json!({ "participantId": message.sender.participant_id, "label": message.sender.label });
        put(&mut sender, "role", message.sender.role.as_ref());
        let mut out = json!({
            "messageId": message.message_id,
            "sender": sender,
            "kind": message.kind,
            "priority": message.priority,
            "intent": message.intent,
            "createdAt": message.created_at,
            "body": message.body,
            "artifactRefs": to_value(&message.artifact_refs),
            "droppedRefs": message.dropped_refs,
            "redelivery": message.redelivery,
        });
        put(&mut out, "inReplyTo", message.in_reply_to.as_ref());
        put(&mut out, "threadId", message.thread_id.as_ref());
        out
    });
    handed.collect()
}

fn snapshot_json(snapshot: &PeerParticipantSnapshot) -> Json {
    let mut out = json!({
        "participant": to_value(&snapshot.participant),
        "presence": snapshot.presence,
        "queueDepth": snapshot.queue_depth,
    });
    put(&mut out, "oldestPendingAt", snapshot.oldest_pending_at.as_ref());
    put(&mut out, "lastReceivedAt", snapshot.last_received_at.as_ref());
    out
}

fn outcome_json(outcome: PeerWaitOutcome) -> Json {
    match outcome {
        PeerWaitOutcome::Ready { pending } => json!({ "outcome": "ready", "pending": pending }),
        PeerWaitOutcome::Timeout => json!({ "outcome": "timeout" }),
        PeerWaitOutcome::Cancelled => json!({ "outcome": "cancelled" }),
    }
}

fn audit_json(fact: &PeerAuditFact) -> Json {
    let mut out = json!({ "action": fact.action, "scopeId": fact.scope_id });
    put(&mut out, "participantId", fact.participant_id.as_ref());
    put(&mut out, "messageId", fact.message_id.as_ref());
    put(&mut out, "recipients", fact.recipients);
    put(&mut out, "code", fact.code.as_ref());
    put(&mut out, "reason", fact.reason.as_ref());
    put(&mut out, "principalId", fact.principal_id.as_ref());
    out
}

fn lifecycle_json(event: &PeerLifecycleEvent) -> Json {
    let kind = match event.kind {
        PeerLifecycleKind::Generation => "generation",
        PeerLifecycleKind::Closed => "closed",
    };
    let (scope_id, participant_id) = (&event.scope_id, &event.participant_id);
    json!({ "kind": kind, "scopeId": scope_id, "participantId": participant_id, "generation": event.generation })
}

fn check_json(check: &PeerAuthorityCheck) -> Json {
    let mut out = json!({
        "operation": check.operation,
        "scopeId": check.scope_id,
        "rootRunId": check.root_run_id,
        "ownerPrincipalId": check.owner_principal_id,
    });
    put(&mut out, "participantId", check.participant_id.as_ref());
    put(
        &mut out,
        "binding",
        (check.binding == PeerBindingKind::Principal).then_some("principal"),
    );
    out
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Options {
    limits: Option<Json>,
    backoff_ms: Option<i64>,
    presence_interval_ms: Option<u64>,
    presence: bool,
    provenance: bool,
    artifacts: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registration {
    scope: PeerScope,
    binding: PeerBinding,
    groups: Vec<String>,
    role: Option<String>,
    label: String,
    owner_principal_id: String,
    attempt: PeerAttempt,
    can: Vec<PeerAction>,
    delivery_mode: PeerDeliveryMode,
    steer: bool,
    inbox_turns: i64,
    bridged: Option<PeerBridgedOrigin>,
    max_participants: Option<IndexMap<String, i64>>,
}

/// What the walk shares with the service's callbacks and with the calls that go on.
#[derive(Default)]
struct World {
    names: Rc<RefCell<HashMap<String, String>>>,
    /// What was told since the last call that let everything settle.
    told: RefCell<Vec<(Instant, Json)>>,
    /// The waits that ended meanwhile.
    answered: RefCell<Vec<Json>>,
    grants: RefCell<HashMap<String, String>>,
    lost: RefCell<HashSet<String>>,
    /// What each call gave: `answer` or `error`, and `told`.
    steps: RefCell<Vec<Json>>,
    /// The calls made since everything settled.
    open: RefCell<HashSet<usize>>,
}

impl World {
    fn tell(&self, name: &'static str, value: Json) {
        let value = renamed(&self.names.borrow(), value);
        self.told.borrow_mut().push((Instant::now(), json!([name, value])));
    }

    fn ended(&self, call: usize, outcome: Result<Json>) {
        let (field, value) = match outcome {
            Ok(answer) => ("answer", answer),
            Err(error) if !error.is_orrery() => ("error", json!({ "message": error.message() })),
            Err(error) => {
                let mut out = json!({ "code": error.code().as_str(), "message": error.message() });
                put(&mut out, "details", error.details());
                ("error", out)
            }
        };
        if self.open.borrow().contains(&call) {
            self.steps.borrow_mut()[call][field] = renamed(&self.names.borrow(), value);
        } else {
            let value = renamed(&self.names.borrow(), value);
            self.answered.borrow_mut().push(json!({ "call": call, field: value }));
        }
    }

    /// Each line that was told with how often it came in a row. At one time presence comes last, since a
    /// wait that ends tells it a few turns later. Of calls made at once and while time passes: what was
    /// told at one time in any order.
    fn settled(&self, call: usize, passed: bool) {
        let text = |value: &Json| stringify(&canonical(value.clone(), ""));
        let in_order = |a: &Json, b: &Json| orrery_js::string::compare(&text(a), &text(b));
        let mut told = self.told.take();
        let mut open: Vec<_> = self.open.take().into_iter().collect();
        let any_order = open.len() > 1 || passed;
        told.sort_by(|(at, a), (then, b)| {
            let last = (a[0] == "presence").cmp(&(b[0] == "presence"));
            let text = || if any_order { in_order(a, b) } else { Ordering::Equal };
            at.cmp(then).then(last).then_with(text)
        });
        if open.len() > 1 {
            // Which of two equal calls came first says only how many turns each takes.
            open.sort_unstable();
            let mut steps = self.steps.borrow_mut();
            let mut gave: Vec<_> = open.iter().map(|at| steps[*at].clone()).collect();
            if gave.iter().all(|step| *step != json!({})) {
                gave.sort_by(in_order);
                for (at, step) in open.into_iter().zip(gave) {
                    steps[at] = step;
                }
            }
        }
        let lines = told.chunk_by(|(_, a), (_, b)| a == b).map(|same| {
            let mut line = same[0].1.clone();
            if same.len() > 1 {
                line.as_array_mut().unwrap().push(json!(same.len()));
            }
            line
        });
        let step = &mut self.steps.borrow_mut()[call];
        step["told"] = lines.collect();
        let mut answered = self.answered.take();
        answered.sort_by_key(|outcome| outcome["call"].as_u64());
        put(step, "answered", (!answered.is_empty()).then_some(answered));
    }
}

struct Play {
    options: Options,
    clock: Rc<WalkClock>,
    journal: Rc<NamedJournal>,
    world: Rc<World>,
    service: JournalPeerService,
    limits: Option<PeerLimitsInput>,
    aborts: HashMap<usize, AbortController>,
    presence: Option<Subscription>,
    /// Calls to make with the next one.
    batch: Vec<(Json, usize)>,
}

fn service_options(
    options: &Options,
    limits: Option<PeerLimitsInput>,
    journal: Rc<NamedJournal>,
    clock: Rc<WalkClock>,
    world: &Rc<World>,
) -> JournalPeerServiceOptions {
    let mut service = JournalPeerServiceOptions::new(journal);
    service.clock = clock;
    service.limits = limits;
    service.presence_interval_ms = options.presence_interval_ms;
    service.backoff_ms = options.backoff_ms;
    service.audit = Some({
        let world = world.clone();
        Rc::new(move |fact| world.tell("audit", audit_json(&fact)))
    });
    service.on_lifecycle = Some({
        let world = world.clone();
        Rc::new(move |event| world.tell("lifecycle", lifecycle_json(event)))
    });
    service.authorize = Some({
        let world = world.clone();
        Rc::new(move |check| {
            world.tell("asks", check_json(&check));
            let says = world.grants.borrow().get(&check.owner_principal_id).cloned();
            Box::pin(async move {
                match says.as_deref() {
                    Some("forbidden") => Err(OrreryError::new(ErrorCode::PeerForbidden, "the grant ended")
                        .with_details(json!({ "limit": "grant" }))),
                    Some("broken") => Err(OrreryError::plain("no such credential")),
                    _ => Ok(()),
                }
            })
        })
    });
    service.guard = Some({
        let world = world.clone();
        Rc::new(move |run_id| {
            world.tell("lease", json!(run_id));
            if world.lost.borrow().contains(run_id) {
                return Err(OrreryError::new(ErrorCode::RunLeased, "another process holds the run")
                    .with_details(json!({ "runId": run_id })));
            }
            Ok(())
        })
    });
    if options.presence {
        service.presence = Some(Rc::new(|participant, facts| {
            Box::pin(async move {
                if participant.label.starts_with('C') {
                    return Err(OrreryError::plain("no session"));
                }
                Ok(match (facts.waiting, participant.generation) {
                    (true, _) => PeerPresence::Listening,
                    (false, 2..) => PeerPresence::Busy,
                    _ => PeerPresence::Idle,
                })
            })
        }));
    }
    service.redact = Some(Rc::new(|_, body| body.replace("hunter2", "[redacted]")));
    if options.provenance {
        service.provenance = Some(Rc::new(|participant| PeerProvenanceSource {
            workflow_id: "wf".into(),
            workflow_version: participant.generation.to_string(),
            configuration_generation: participant.label.clone(),
        }));
    }
    if options.artifacts {
        service.artifact_visible = Some(Rc::new(|artifact, viewer| {
            Box::pin(async move {
                if artifact.artifact_id == format!("breaks_{}", viewer.label) {
                    return Err(OrreryError::plain("the artifact store is gone"));
                }
                Ok(!artifact.artifact_id.starts_with("hidden")
                    && artifact.run_id != Some(format!("not_{}", viewer.label)))
            })
        }));
    }
    service
}

/// `call[name]` as `T`; `null` when it is left out.
fn get<T: DeserializeOwned>(call: &Json, name: &str) -> T {
    from_value(call[name].clone()).unwrap_or_else(|error| panic!("{name} of {call}: {error}"))
}

type Work = LocalBoxFuture<'static, Result<Json>>;

impl Play {
    fn new(options: Options) -> Self {
        let clock = Rc::new(WalkClock {
            began: Instant::now(),
            shifted: Cell::default(),
        });
        let world = Rc::new(World::default());
        let journal = Rc::new(NamedJournal {
            inner: InMemoryMailboxJournal::new(clock.clone()),
            names: world.names.clone(),
            broken: Cell::default(),
        });
        let limits = options.limits.clone().map(limits_of);
        let service = service_options(&options, limits.clone(), journal.clone(), clock.clone(), &world);
        let mut play = Play {
            service: JournalPeerService::new(service),
            options,
            clock,
            journal,
            world,
            limits,
            aborts: HashMap::new(),
            presence: None,
            batch: Vec::new(),
        };
        play.start();
        play
    }

    /// Listen to the service, as a new process does.
    fn start(&mut self) {
        let world = self.world.clone();
        let told = Rc::new(move |change: &PeerChange| world.tell("changed", change_json(change)));
        self.service.on_change(told).detach();
        self.listen(self.options.presence);
    }

    fn listen(&mut self, on: bool) {
        self.presence = None;
        if on {
            let world = self.world.clone();
            let told = Rc::new(move |change: &PeerChange| world.tell("presence", change_json(change)));
            self.presence = self.service.on_presence_change(told);
        }
    }

    /// What `call` gave under `field`, or an id nobody has.
    fn of(&self, call: &Json, field: &str) -> String {
        let nobody = match field {
            "participantId" => "ppt",
            "messageId" => "msg",
            "claimId" => "pcl",
            _ => "m1",
        };
        let steps = self.world.steps.borrow();
        let step = call.as_u64().and_then(|call| steps.get(usize::try_from(call).unwrap()));
        let gave = step.and_then(|step| step["answer"][field].as_str());
        gave.map_or_else(|| format!("{nobody}_{}", "0".repeat(26)), str::to_owned)
    }

    fn message(&self, at: &Json) -> String {
        at.as_str().map_or_else(|| self.of(at, "messageId"), str::to_owned)
    }

    /// `[call, generation, scopeId?]`
    fn caller(&self, of: &Json) -> PeerCaller {
        PeerCaller {
            scope_id: (of.get(2)).map_or_else(|| self.of(&of[0], "scopeId"), |id| id.as_str().unwrap().to_owned()),
            participant_id: self.of(&of[0], "participantId"),
            generation: of[1].as_i64().unwrap(),
        }
    }

    fn registration(&self, call: &Json) -> PeerRegistration {
        let input: Registration = get(call, "input");
        let node = call.get("limits").cloned().map(limits_of);
        PeerRegistration {
            scope: input.scope,
            binding: input.binding,
            groups: input.groups,
            role: input.role,
            label: input.label,
            owner_principal_id: input.owner_principal_id,
            attempt: input.attempt,
            can: input.can,
            delivery_mode: input.delivery_mode,
            steer: input.steer,
            inbox_turns: input.inbox_turns,
            bridged: input.bridged,
            limits: node.map(|node| resolve_peer_limits(self.limits.as_ref(), Some(&node))),
            max_participants: input.max_participants,
        }
    }

    fn message_input(&self, input: &Json) -> PeerSendInput {
        let reference = |name| input.get(name).map(|at| self.message(at));
        PeerSendInput {
            to: (input["to"].as_array().unwrap().iter())
                .map(|at| self.of(at, "participantId"))
                .collect(),
            body: match &input["body"] {
                Json::String(body) => body.clone(),
                long => get::<String>(long, "text").repeat(get(long, "times")),
            },
            kind: get(input, "kind"),
            priority: get(input, "priority"),
            intent: get(input, "intent"),
            in_reply_to: reference("inReplyTo"),
            thread_id: reference("threadId"),
            artifact_refs: get::<Option<_>>(input, "artifactRefs").unwrap_or_default(),
            idempotency_key: get(input, "idempotencyKey"),
        }
    }

    /// Start a call. What the TypeScript does before its first `await` is done when the work starts.
    fn work(&mut self, call: &Json, at: usize) -> Work {
        let service = self.service.clone();
        let done = || Box::pin(async { Ok(Json::Null) }) as Work;
        let caller = call.get("as").map(|of| self.caller(of));
        let cursor = match call.get("cursor") {
            Some(Json::String(cursor)) => Some(cursor.clone()),
            Some(at) => Some(self.of(at, "nextCursor")),
            None => None,
        };
        let limit = get(call, "limit");
        let scope_id = get::<Option<String>>(call, "scopeId").unwrap_or_default();
        let options = call.get("options").cloned().unwrap_or(json!({}));
        let bounds = PeerBatchBounds {
            max_messages: get(&options, "maxMessages"),
            max_bytes: get(&options, "maxBytes"),
        };
        match call["do"].as_str().unwrap() {
            "register" => {
                let input = self.registration(call);
                Box::pin(async move { Ok(to_value(&service.register(input).await?)) })
            }
            "advance" => {
                let who = self.caller(&call["who"]);
                let input = PeerAdvance {
                    scope_id: who.scope_id,
                    participant_id: who.participant_id,
                    attempt: get(call, "attempt"),
                    delivery_mode: get(call, "deliveryMode"),
                };
                Box::pin(async move { Ok(to_value(&service.advance_generation(input).await?)) })
            }
            "close" => {
                let (who, reason) = (self.caller(&call["who"]), get(call, "reason"));
                Box::pin(async move {
                    service.close(&who.scope_id, &who.participant_id, reason).await?;
                    Ok(Json::Null)
                })
            }
            "discover" => {
                let caller = caller.unwrap();
                Box::pin(async move {
                    let page = service.discover(&caller, PeerPageRequest { cursor, limit }).await?;
                    Ok(page_json(&page, entry_json))
                })
            }
            "send" => {
                let (caller, input) = (caller.unwrap(), self.message_input(&call["input"]));
                Box::pin(async move {
                    let sent = service.send(&caller, input).await?;
                    Ok(json!({
                        "messageId": sent.message_id,
                        "replayed": sent.replayed,
                        "recipients": sent.recipients,
                        "expiresAt": sent.expires_at,
                    }))
                })
            }
            "claim" => {
                let (caller, via) = (caller.unwrap(), get(&options, "via"));
                let PeerBatchBounds {
                    max_messages,
                    max_bytes,
                } = bounds;
                Box::pin(async move {
                    let options = PeerClaimOptions {
                        via,
                        max_messages,
                        max_bytes,
                    };
                    let batch = service.claim(&caller, options).await?;
                    let mut out = json!({ "messages": handed_json(&batch.messages), "remaining": batch.remaining });
                    put(&mut out, "claimId", batch.claim_id);
                    Ok(out)
                })
            }
            "confirm" => {
                let (caller, claim) = (caller.unwrap(), self.of(&call["claim"], "claimId"));
                Box::pin(async move {
                    service.confirm(&caller, &claim).await?;
                    Ok(Json::Null)
                })
            }
            "release" => {
                let (caller, claim) = (caller.unwrap(), self.of(&call["claim"], "claimId"));
                let release = PeerReleaseOptions {
                    may_have_reached: get(&options, "mayHaveReached"),
                    unused: get::<Option<_>>(&options, "unused").unwrap_or_default(),
                };
                Box::pin(async move {
                    service.release(&caller, &claim, release).await?;
                    Ok(Json::Null)
                })
            }
            "unacknowledged" => {
                let caller = caller.unwrap();
                Box::pin(async move {
                    let batch = service.unacknowledged(&caller, bounds).await?;
                    Ok(json!({ "messages": handed_json(&batch.messages), "remaining": batch.remaining }))
                })
            }
            "acknowledge" => {
                let messages = call["messages"].as_array().unwrap().iter();
                let (caller, messages) = (caller.unwrap(), messages.map(|at| self.message(at)).collect::<Vec<_>>());
                Box::pin(async move {
                    let result = service.acknowledge(&caller, &messages).await?;
                    Ok(json!({ "acknowledged": result.acknowledged, "notAcknowledged": result.not_acknowledged }))
                })
            }
            "wait" => {
                let abort = AbortController::new();
                if call.get("aborted").is_some() {
                    abort.abort_default();
                }
                let options = PeerWaitOptions {
                    timeout_ms: get(call, "timeoutMs"),
                    signal: Some(abort.signal()),
                };
                self.aborts.insert(at, abort);
                let caller = caller.unwrap();
                Box::pin(async move { Ok(outcome_json(service.wait(&caller, options).await?)) })
            }
            "abort" => {
                self.aborts[&get::<usize>(call, "wait")].abort_default();
                done()
            }
            "participants" => Box::pin(async move {
                let all = service.participants(&scope_id).await?;
                Ok(all.iter().map(snapshot_json).collect())
            }),
            "messages" => {
                let filter = PeerMessageFilter {
                    participant_id: call.get("of").map(|at| self.of(at, "participantId")),
                    state: get(call, "state"),
                    cursor,
                    limit,
                };
                Box::pin(async move { Ok(page_json(&service.messages(&scope_id, filter).await?, record_json)) })
            }
            "message" => {
                let message = self.message(&call["message"]);
                Box::pin(async move {
                    let found = service.message(&scope_id, &message).await?;
                    Ok(found.as_ref().map_or(Json::Null, record_json))
                })
            }
            "cancel" => {
                let message = self.message(&call["message"]);
                let actor = match call.get("by") {
                    Some(by) => PeerCancelActor::Operator {
                        principal_id: by.as_str().unwrap().to_owned(),
                    },
                    None => PeerCancelActor::Sender {
                        caller: caller.unwrap(),
                    },
                };
                Box::pin(async move {
                    service.cancel(&scope_id, &message, actor).await?;
                    Ok(Json::Null)
                })
            }
            "revoke-owner" => {
                let owner: String = get(call, "owner");
                Box::pin(async move { Ok(json!(service.revoke_owner(&owner).await?)) })
            }
            "nudge" => {
                service.nudge(&scope_id);
                done()
            }
            "presence-changed" => {
                service.presence_changed(&scope_id);
                done()
            }
            "sweep" => Box::pin(async move { Ok(json!(service.sweep(&scope_id).await?)) }),
            "pass" => {
                let ms = get(call, "ms");
                Box::pin(async move {
                    sleep(Duration::from_millis(ms)).await;
                    Ok(Json::Null)
                })
            }
            "set-clock" => {
                let shifted = &self.clock.shifted;
                shifted.set(shifted.get() + get::<i64>(call, "ms"));
                done()
            }
            "grant" => {
                (self.world.grants.borrow_mut()).insert(get(call, "owner"), get(call, "says"));
                done()
            }
            "lease" => {
                let (run, mut lost) = (get(call, "run"), self.world.lost.borrow_mut());
                match get(call, "lost") {
                    true => lost.insert(run),
                    false => lost.remove::<String>(&run),
                };
                done()
            }
            "break" => {
                self.journal.broken.set(get(call, "on"));
                done()
            }
            "listen" => {
                self.listen(get(call, "on"));
                done()
            }
            "restart" => {
                let (journal, clock) = (self.journal.clone(), self.clock.clone());
                let options = service_options(&self.options, self.limits.clone(), journal, clock, &self.world);
                self.service = JournalPeerService::new(options);
                self.start();
                done()
            }
            other => panic!("no such call: {other}"),
        }
    }

    /// Make one call, or keep it for the next one if they are made at once. Then let everything run.
    async fn step(&mut self, call: &Json) {
        let world = self.world.clone();
        let at = world.steps.borrow().len();
        world.steps.borrow_mut().push(json!({}));
        self.batch.push((call.clone(), at));
        if call.get("atOnce").is_some() {
            return;
        }
        let batch = std::mem::take(&mut self.batch);
        *world.open.borrow_mut() = batch.iter().map(|(_, at)| *at).collect();
        let made: Vec<_> = batch.iter().map(|(call, at)| self.make(call, *at)).collect();
        if call["do"] == "pass" {
            for made in made {
                made.await.unwrap();
            }
        }
        for _ in 0..4 {
            settle().await;
        }
        world.settled(at, call["do"] == "pass");
    }

    fn make(&mut self, call: &Json, at: usize) -> tokio::task::JoinHandle<()> {
        let (world, work) = (self.world.clone(), self.work(call, at));
        let fence = call.get("fence").cloned().map(|fence| {
            let world = world.clone();
            Rc::new(move || {
                world.tell("fence", fence.clone());
                match fence == "shut" {
                    true => Err(OrreryError::new(
                        ErrorCode::PeerForbidden,
                        "the session's token was revoked",
                    )),
                    false => Ok(()),
                }
            }) as WriteGuard
        });
        start(async move {
            let outcome = match fence {
                Some(fence) => with_peer_write_fence(fence, work).await,
                None => work.await,
            };
            world.ended(at, outcome);
        })
    }

    /// What the calls gave, once every wait has ended, and what every scope's journal holds.
    async fn end(&mut self) -> String {
        self.step(&json!({ "do": "break", "on": false })).await;
        self.step(&json!({ "do": "pass", "ms": 600_000 })).await;
        let mut scopes = Vec::new();
        for scope_id in self.journal.list().await.unwrap() {
            let events = self.journal.read(&scope_id).await.unwrap();
            let events: Vec<_> = events.iter().map(|event| to_value(&**event)).collect();
            let state = state_json(&self.journal.state(&scope_id).await.unwrap());
            scopes.push(json!({ "scopeId": scope_id, "events": events, "state": state }));
        }
        shortened(&canonical(
            json!({ "steps": self.world.steps.take(), "scopes": scopes }),
            "",
        ))
    }
}

#[test]
fn answers_tells_and_writes_what_the_typescript_does() {
    orrery_vectors::load("peers/service.walk").check(|case| {
        let input = parse(&case.input).unwrap();
        local_paused(async {
            let mut play = Play::new(get(&input, "options"));
            for call in input["calls"].as_array().unwrap() {
                play.step(call).await;
            }
            Answer::Output(play.end().await)
        })
    });
}
