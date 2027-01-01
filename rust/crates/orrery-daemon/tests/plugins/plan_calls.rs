//! `api.plan` and `ctx.plan`: the plan service is in this process, its callers in the plugin host. Every
//! public asynchronous method, with arguments that work and arguments that do not, ends as it does in the
//! TypeScript daemon.

use std::collections::HashMap;
use std::process::Command;

use orrery_base::{Json, json};
use orrery_js::json::stringify;

use crate::installation::{Installation, TELL, TINY, admit, data, node, repository, run, with_plugins};

/// Names each generated id and time by when it was first seen, for two starts to be compared.
#[derive(Default)]
struct Anonymous {
    known: HashMap<String, String>,
}

impl Anonymous {
    fn value(&mut self, value: &Json) -> Json {
        match value {
            Json::String(text) => json!(self.text(text)),
            Json::Array(items) => Json::Array(items.iter().map(|item| self.value(item)).collect()),
            Json::Object(fields) => {
                // The priority of a work item counts the milliseconds that it is older than the last one.
                let aged = fields.contains_key("factors");
                let fields = fields.iter().map(|(name, value)| match &**name {
                    "age" => (name.clone(), json!("(an age)")),
                    "score" if aged => (name.clone(), json!("(with an age)")),
                    _ => (self.text(name), self.value(value)),
                });
                Json::Object(fields.collect())
            }
            _ => value.clone(),
        }
    }

    /// An id is `<kind>_<ULID>` or a bare ULID. A text may have one in it.
    fn text(&mut self, text: &str) -> String {
        let is_time = |text: &str| text.len() == 24 && text.ends_with('Z') && text.as_bytes()[10] == b'T';
        if is_time(text) {
            return "(a time)".to_owned();
        }
        let mut words = text.split_inclusive(|c: char| !c.is_ascii_alphanumeric());
        let mut named = |word: &str| {
            let bare = word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            let is_id = bare.len() == 26 && bare.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            if !is_id {
                return word.to_owned();
            }
            let next = format!("(id {})", self.known.len());
            let name = self.known.entry(bare.to_owned()).or_insert(next);
            word.replace(bare, name)
        };
        words.by_ref().map(&mut named).collect()
    }
}

fn told(files: &Installation) -> Vec<Json> {
    let mut anonymous = Anonymous::default();
    let told = files.told("calls");
    told.iter().map(|call| anonymous.value(call)).collect()
}

const EVERY_METHOD: &str = include_str!("plan_calls/every-method.mjs");

#[test]
fn answers_every_call_as_the_typescript_daemon_does() {
    with_plugins(&[], async || {
        let theirs = Installation::new(EVERY_METHOD, TINY);
        let script = "rust/crates/orrery-daemon/tests/plugins/plan_calls/typescript.mjs";
        let output = Command::new(node())
            .args(["--import", "tsx", script, &theirs.dir()])
            .current_dir(repository())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let ours = Installation::new(EVERY_METHOD, TINY);
        ours.boot().await.close().await;
        let (ours, theirs) = (told(&ours), told(&theirs));
        let differ: Vec<String> = ours
            .iter()
            .zip(&theirs)
            .enumerate()
            .filter(|(_, (ours, theirs))| ours != theirs)
            .map(|(call, (ours, theirs))| {
                format!(
                    "call {call}\n  ours   {}\n  theirs {}",
                    stringify(ours),
                    stringify(theirs)
                )
            })
            .collect();
        assert!(differ.is_empty(), "{}", differ.join("\n"));
        assert_eq!(ours.len(), theirs.len());
    });
}

/// What the plugin host or the daemon cannot take is refused and named, and changes nothing. The
/// TypeScript daemon takes all of these.
#[test]
fn names_what_it_cannot_take() {
    let plugin = format!(
        r#"{TELL}
        export default {{ name: "test", async register({{ plan }}) {{
          const refused = async (method, ...args) => {{
            const ended = await plan[method](...args).then(() => ({{}}), ({{ code, message }}) => ({{ code, message }}));
            tell("refused", ended);
          }};
          const {{ id }} = await plan.ensurePlan();
          const input = {{ requestId: "r", items: [{{ slug: "one", title: "One" }}] }};
          const {{ items: [item] }} = await plan.registerWorkItems(id, input, {{ kind: "system" }});
          await refused("schedule", id, {{ inScope: () => true }});
          await refused("updateWorkItem", item.id, {{ title: "Another" }});
          await refused("updateWorkItem", item.id, {{ status: "in_progress" }});
          await refused("updatePlan", id, {{ key: "another" }});
          await refused("upsertRisk", id, {{ key: "r", title: "R" }}, {{ kind: "system" }}, {{ extraAffects: ["one"] }});
          await refused("requirePlan");
          tell("after", await plan.snapshot(id));
        }} }};"#
    );
    with_plugins(&[], async || {
        let files = Installation::new(&plugin, TINY);
        files.boot().await.close().await;
        let refused = files.told("refused");
        let codes: Vec<&Json> = refused.iter().map(|refused| &refused["code"]).collect();
        let (cannot, invalid) = (&json!("NOT_SUPPORTED"), &json!("PLAN_INVALID"));
        assert_eq!(codes, [cannot, cannot, invalid, cannot, cannot, invalid], "{refused:?}");
        let named = [
            "a function ('inScope')",
            "plan.updateWorkItem: a change of 'title'",
            "plan.updateWorkItem: 'status'",
            "plan.updatePlan: a change of 'key'",
            "plan.upsertRisk: the option 'extraAffects'",
            "plan.requirePlan: 'idOrKey' is missing",
        ];
        for (refused, named) in refused.iter().zip(named) {
            let message = refused["message"].as_str().unwrap();
            assert!(message.contains(named), "{message}");
        }
        let after = &files.told("after")[0];
        assert_eq!(after["plan"]["key"], json!("default"));
        assert_eq!(after["items"][0]["title"], json!("One"));
        assert_eq!(
            (&after["items"][0]["status"], &after["risks"]),
            (&json!("pending"), &json!([]))
        );
    });
}

/// `ctx.plan` during a run is the daemon's plan, and so are the signals that a plugin reads from an
/// artifact.
#[test]
fn serves_a_step_and_asks_a_plugins_signal_extractor() {
    const WORKFLOW: &str = r#"
id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  plan: { type: "custom:plan" }
  done: { type: end }
edges:
  - { from: s, to: plan }
  - { from: plan, to: done }
"#;
    const REGISTER: &str = r#"
        api.plan.addSignalExtractor((artifact) =>
          artifact.kind === "field-notes" ? { risks: [{ key: artifact.name, title: artifact.data.risk }] } : undefined);
        api.executors.register({ type: "custom:plan", async execute(ctx) {
          const plan = await ctx.plan.ensurePlan({ key: "from-a-step" });
          const artifact = await ctx.recordArtifact(
            { kind: "field-notes", name: "notes" }, `---
risk: It may rain
---
We went out.`);
          const { risks } = await ctx.plan.ingestArtifact(artifact, { planId: plan.id });
          return { kind: "completed", result: { artifactIds: [], data: { risks: risks.map(({ key, title }) => [key, title]) } } };
        } });
    "#;
    with_plugins(&[], async || {
        let files = Installation::registering(REGISTER, WORKFLOW);
        let app = files.boot().await;
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "completed");
        assert_eq!(data(&app, &id).await, [json!({ "risks": [["notes", "It may rain"]] })]);
        let plan = app.plan.require_plan("from-a-step").await.unwrap();
        assert_eq!(app.plan.snapshot(&plan.id).await.unwrap().risks[0].key, "notes");
        app.close().await;
    });
}
