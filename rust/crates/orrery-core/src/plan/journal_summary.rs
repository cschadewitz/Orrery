//! Shared human-readable plan journal summary; structured fallback remains explicit JSON.

use orrery_js::json::{self, Value};

use crate::events::EventPayload;

/// `payload` is as an old log may hold it. `slug` names a work item by its id.
pub fn plan_event_summary(kind: &str, payload: &Value, slug: impl Fn(&str) -> String) -> String {
    let p = EventPayload::new(payload);
    let json = |value: Option<&Value>| value.map_or("undefined".to_owned(), json::stringify);
    match kind {
        "work-item.added" => p.record("workItem").text("slug"),
        "work-item.updated" => format!("{} {}", slug(&p.text("workItemId")), json(p.field("changes"))),
        "dependency.added" => {
            let dependency = p.record("dependency");
            format!(
                "{} -> {}",
                slug(&dependency.text("from")),
                json(dependency.field("target"))
            )
        }
        "dependency.resolved" => {
            let resolution = match p.optional_text("resolution").as_str() {
                "" => String::new(),
                resolution => format!(": {resolution}"),
            };
            format!("{} {}{resolution}", p.text("dependencyId"), p.text("status"))
        }
        "risk.raised" => p.record("risk").text("key"),
        "risk.updated" => format!("{} {}", p.text("riskId"), json(p.field("changes"))),
        "decision.opened" => p.record("decision").text("key"),
        "decision.resolved" => format!(
            "{} = {} ({})",
            p.text("decisionId"),
            p.text("chosen"),
            p.text("decidedBy")
        ),
        "schedule.computed" => {
            let ready: Vec<String> = p.strings("ready").iter().map(|id| slug(id)).collect();
            let ready = ready.join(", ");
            format!(
                "ready: {}; waiting: {}; held: {}",
                if ready.is_empty() { "-" } else { &ready },
                p.list("waiting").len(),
                p.list("held").len()
            )
        }
        "dispatch.started" | "dispatch.finished" | "dispatch.deferred" => {
            let mut summary = slug(&p.text("workItemId"));
            for field in ["status", "reason"] {
                let text = p.optional_text(field);
                if !text.is_empty() {
                    summary.push(' ');
                    summary += &text;
                }
            }
            summary
        }
        _ => json(Some(payload)),
    }
}
