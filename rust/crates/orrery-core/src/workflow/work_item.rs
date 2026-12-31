//! What a work item given at launch has to have.

use orrery_js::json::Value;
use orrery_js::{regexp, string};

/// What is wrong with a work item given as the launch var `workItem`, for a workflow that declares that
/// input and a run that belongs to no stored item. One rule for the run and for checks made before it.
pub fn launch_work_item_problem(item: &Value) -> Option<&'static str> {
    let text = |name: &str| item.get(name).and_then(Value::as_str);
    let filled = |name: &str| text(name).is_some_and(|text| !string::trim(text).is_empty());
    let criteria = item.get("acceptanceCriteria").is_none_or(|criteria| {
        let list = criteria.as_array();
        list.is_some_and(|list| list.iter().all(Value::is_string))
    });
    let slug = regexp!(r"^[a-zA-Z0-9][a-zA-Z0-9_-]*$");
    let usable =
        text("slug").is_some_and(|text| slug.test(text)) && filled("title") && filled("description") && criteria;
    (!usable).then_some("requires a safe slug, title and description")
}
