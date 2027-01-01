//! What the daemon's suites (orrery-server, tests/it/triggers_*.rs) do not reach: the byte accounting on
//! its own, a row no page can hold, and the change feed.

use std::cell::RefCell;

use orrery_base::Listeners;
use orrery_schema::Parse;
use pretty_assertions::assert_eq;

use super::*;

const AT: &str = "2026-12-10T12:00:00.000Z";

/// Each row is `within(items, count, max)` of the TypeScript, run over these items: the bytes of
/// `JSON.stringify(kept)`, how many were kept and how many left out.
#[test]
fn within_counts_the_bytes_the_wire_carries() {
    let control = "\u{1}\u{1}";
    let reviewers = [json!({ "id": 1, "login": "x" }), json!({ "id": 2, "login": "y" })];
    let text = |items: &[&str]| items.iter().map(|item| json!(item)).collect::<Vec<Json>>();
    for (what, items, count, max, expected) in [
        ("nothing", text(&[]), 3, 2, (2, 0, 0)),
        ("count", text(&["a", "b", "c"]), 2, 100, (9, 2, 1)),
        ("exact", text(&["a", "b"]), 9, 9, (9, 2, 0)),
        ("one over", text(&["a", "b"]), 9, 8, (5, 1, 1)),
        // JSON writes each of these characters as six bytes.
        ("escapes", text(&[control, control]), 9, 31, (31, 2, 0)),
        ("escapes, one over", text(&[control, control]), 9, 30, (16, 1, 1)),
        ("UTF-8", text(&["é", "€", "😀"]), 9, 19, (19, 3, 0)),
        ("UTF-8, one over", text(&["é", "€", "😀"]), 9, 18, (12, 2, 1)),
        ("quotes", text(&["\"\\", "\n\t"]), 9, 15, (15, 2, 0)),
        ("separators", text(&["\u{2028}", "\u{7f}", "/"]), 9, 16, (15, 3, 0)),
        (
            "a later one that would fit",
            text(&["a", "bbbbbbbb", "c"]),
            9,
            12,
            (5, 1, 2),
        ),
        ("no room", text(&["a"]), 9, 4, (2, 0, 1)),
        ("objects", reviewers.to_vec(), 9, 43, (43, 2, 0)),
        ("objects, one over", reviewers.to_vec(), 9, 42, (22, 1, 1)),
        ("no count", text(&["a"]), 0, 100, (2, 0, 1)),
    ] {
        let Within { kept, omitted } = within(items, count, max);
        assert_eq!((bytes(&kept), kept.len(), omitted), expected, "{what}");
    }
}

/// One binding with one lane, and whoever listens.
struct One {
    binding: FeedbackBinding,
    lane: FeedbackLane,
    listeners: Listeners<TriggerChange>,
}

impl One {
    fn new(change: impl FnOnce(&mut FeedbackBinding, &mut FeedbackLane)) -> Rc<Self> {
        let digest = format!("sha256:{}", "d".repeat(64));
        let mut binding = FeedbackBinding::parse(&json!({
            "v": 1,
            "bindingId": "fb_1",
            "revision": 1,
            "provider": "github",
            "repositoryId": 7001,
            "repositoryName": "acme/widgets",
            "workspaceId": "ws",
            "state": "enabled",
            "reviewers": [{ "id": 5001, "login": "reviewer-one" }],
            "tokenAccountId": 5999,
            "sourceSecret": "source",
            "publishSecret": "publish",
            "workflowId": "address-feedback",
            "agentId": "codex",
            "verify": [["verify"]],
            "profileDigest": digest,
            "baseline": { "maxPrNumber": 40, "completedAt": AT },
        }))
        .unwrap();
        let mut lane = FeedbackLane::parse(&json!({
            "v": 1,
            "key": { "workspaceId": "ws", "repositoryId": 7001, "prNumber": 42 },
            "generation": 1,
            "fence": 1,
            "state": "idle",
            "lastSequence": 0,
            "pending": [],
            "rounds": 0,
            "quota": { "day": "2026-12-10", "batches": 0 },
            "updatedAt": AT,
        }))
        .unwrap();
        change(&mut binding, &mut lane);
        Rc::new(One {
            binding,
            lane,
            listeners: Listeners::new(),
        })
    }
}

#[async_trait(?Send)]
impl TriggersReadSource for One {
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>> {
        Ok(vec![self.binding.clone()])
    }
    async fn binding(&self, _: &str) -> Result<Option<FeedbackBinding>> {
        Ok(Some(self.binding.clone()))
    }
    async fn lanes(&self, _: &FeedbackBinding) -> Result<Vec<FeedbackLane>> {
        Ok(vec![self.lane.clone()])
    }
    async fn batches(&self, _: &FeedbackLaneKey, _: usize) -> Result<Vec<FeedbackBatch>> {
        Ok(Vec::new())
    }
    async fn dispatch(&self, _: &str) -> Result<Option<FeedbackDispatchIntent>> {
        Ok(None)
    }
    async fn effects(&self, _: &str) -> Result<Vec<TriggerEffectRecord>> {
        Ok(Vec::new())
    }
    async fn health(&self, _: &str) -> Result<Option<TriggerSourceHealth>> {
        Ok(None)
    }
    async fn event_counts(&self, _: &str) -> Result<TriggerEventCountsView> {
        Ok(TriggerEventCountsView {
            baseline: 0,
            accepted: 0,
            suppressed: 0,
            superseded: 0,
            tombstoned: 0,
        })
    }
    async fn run_triggers(&self, _: &[&str]) -> Result<IndexMap<String, RunTriggerView>> {
        Ok(IndexMap::new())
    }
    fn on_change(&self, listener: TriggerChangeListener) -> Subscription {
        self.listeners.subscribe(move |change| listener(change))
    }
}

/// The caps bound a row far below a page, so only a store fault makes one: it is refused, never cut.
#[tokio::test(flavor = "current_thread")]
async fn a_row_that_does_not_fit_an_empty_page_is_refused() {
    let too_much = "x".repeat(room(TRIGGERS_RESULT_MAX_BYTES));
    let model = TriggersModel::new(
        One::new(|binding, _| binding.repository_name.clone_from(&too_much)),
        None,
    );
    let refused = model.list(&TriggersListParams::default()).await.unwrap_err();
    assert_eq!(*refused.code(), ErrorCode::StoreFormat);
    assert_eq!(refused.message(), "a feedback trigger summary does not fit one answer");
    let details = json!({ "reason": "over-budget", "bindingId": "fb_1" });
    assert_eq!(js::to_value(refused.details().unwrap()), details);

    let model = TriggersModel::new(One::new(|_, lane| lane.updated_at.clone_from(&too_much)), None);
    let refused = model.get(&TriggersGetParams::new("fb_1".to_owned())).await.unwrap_err();
    assert_eq!(refused.message(), "a feedback trigger lane does not fit one answer");
    let details = json!({ "reason": "over-budget", "bindingId": "fb_1", "prNumber": 42 });
    assert_eq!(js::to_value(refused.details().unwrap()), details);
}

#[test]
fn a_change_is_announced_as_a_frame_of_ids_until_the_listener_ends() {
    let source = One::new(|_, _| {});
    let model = TriggersModel::new(source.clone(), None);
    let frames = Rc::new(RefCell::new(Vec::new()));
    let announce = {
        let frames = frames.clone();
        Rc::new(move |method: NotificationMethod, params: Json| frames.borrow_mut().push((method, params)))
    };
    let listening = model.changes()(announce);
    let change = TriggerChange::new("fb_1", TriggersChangedParamsKind::Binding, AT);
    source.listeners.emit(&change);
    let effect = TriggerChange {
        kind: TriggersChangedParamsKind::Effect,
        pr_number: Some(43),
        batch_id: Some("batch".to_owned()),
        effect_id: Some("eff_push_1".to_owned()),
        ..change.clone()
    };
    source.listeners.emit(&effect);
    listening.end();
    assert!(source.listeners.is_empty());
    source.listeners.emit(&change);
    let expected = [
        json!({ "bindingId": "fb_1", "kind": "binding", "at": AT }),
        json!({
            "bindingId": "fb_1",
            "kind": "effect",
            "prNumber": 43,
            "batchId": "batch",
            "effectId": "eff_push_1",
            "at": AT,
        }),
    ];
    assert_eq!(
        *frames.borrow(),
        expected.map(|params| (NotificationMethod::TriggersChanged, params))
    );
}
