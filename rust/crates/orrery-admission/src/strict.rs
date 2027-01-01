//! The checks of the small `z.strictObject` schemas this crate reads its own records with.

use orrery_base::{Json, JsonObject};

/// The object `value` is, when it has every required field and no field outside both lists.
pub(crate) fn object<'a>(value: Option<&'a Json>, required: &[&str], optional: &[&str]) -> Option<&'a JsonObject> {
    let fields = value?.as_object()?;
    let known = |key: &String| required.contains(&key.as_str()) || optional.contains(&key.as_str());
    (required.iter().all(|key| fields.contains_key(*key)) && fields.keys().all(known)).then_some(fields)
}

/// Every named field is a string that is not empty.
pub(crate) fn texts(fields: &JsonObject, names: &[&str]) -> bool {
    names.iter().all(|name| {
        fields
            .get(*name)
            .and_then(Json::as_str)
            .is_some_and(|text| !text.is_empty())
    })
}
