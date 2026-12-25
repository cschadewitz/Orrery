//! Hooks (#1936, experimental flag `hooks`; docs/hooks.md): keeping an envelope within its size
//! bound (`HOOK_LIMITS.envelope_bytes`, or `envelope_full_bytes` under `payload: full`), in UTF-8
//! bytes of the exact document the hook receives.
//!
//! An envelope over its bound is never cut mid-value. Values are left out whole, one at a time, in
//! a fixed order, until it fits, and each is named in `limits.truncated`, as hook telemetry leaves
//! an oversized report out whole and says so (#1145):
//!
//! 1. content text (`payload: full` only), largest first: `payload.prompt.text` is listed, and the
//!    content's length and digest remain;
//! 2. the trailing items of lists, the largest list first, keeping the longest prefix that fits:
//!    `payload.paths[3:57]` says items 3 up to 57 (the list's original length) were left out;
//! 3. the text of text fields, largest first: the text becomes empty, its length remains, and the
//!    field's path is listed (once, if its text was already cut).
//!
//! Lists come before text fields because a list is what grows without bound; a text field is
//! already cut to `HOOK_LIMITS.text_chars`, and is left out only if the lists alone were not enough.
//!
//! What is left after that (ids, the run and step context, the daemon) is never left out. An
//! envelope that still does not fit is not sent at all; the caller decides what that means for
//! the hook (`build_hook_envelope` returns `TooLarge`).

use std::cmp::Reverse;

use orrery_base::Json;
use orrery_core::hooks::serialize_hook_envelope;
use orrery_js::json;

use super::envelope_fields::{FieldPath, Omissible, OmissibleKind};

/// An envelope with the list of what was cut from it.
struct Bounded<'a> {
    envelope: &'a mut Json,
    truncated: Vec<String>,
}

impl Bounded<'_> {
    fn measure(&mut self) -> usize {
        self.envelope["limits"]["truncated"] = json::to_value(&self.truncated);
        serialize_hook_envelope(self.envelope).len()
    }

    /// Leave a value out by changing it where it is. One inside a list's item may be gone with its item.
    fn change(&mut self, path: &FieldPath, change: impl FnOnce(&mut Json)) {
        if let Some(value) = path.find_mut(self.envelope) {
            change(value);
        }
    }
}

/// Leave values out of `envelope` until it is at most `bound` bytes, listing them in its
/// `limits.truncated` after what `truncated` already names. Returns the size it ended at.
pub(super) fn bound_envelope(
    envelope: &mut Json,
    omissible: &[Omissible],
    truncated: Vec<String>,
    bound: usize,
) -> usize {
    let mut bounded = Bounded { envelope, truncated };
    let mut size = bounded.measure();
    if size <= bound {
        return size;
    }
    // Weighed before anything is left out: leaving out a value of one kind changes no other's weight.
    let mut weighed: Vec<(&Omissible, Json, usize)> = Vec::new();
    for candidate in omissible {
        let value = candidate
            .path
            .find_mut(bounded.envelope)
            .map(|value| match candidate.kind {
                OmissibleKind::List => value.clone(),
                OmissibleKind::Content | OmissibleKind::Text => value["text"].clone(),
            });
        let value = value.unwrap_or_default();
        let weight = json::stringify(&value).len();
        weighed.push((candidate, value, weight));
    }
    // The one holding the most bytes first; ties keep document order.
    weighed.sort_by_key(|(_, _, weight)| Reverse(*weight));
    let of_kind = |kind: OmissibleKind| {
        let these = weighed.iter().filter(move |(candidate, _, _)| candidate.kind == kind);
        these.map(|(candidate, value, _)| (&candidate.path, value))
    };

    for (path, _) in of_kind(OmissibleKind::Content) {
        bounded.change(path, |content| {
            content.as_object_mut().map(|content| content.remove("text"));
        });
        bounded.truncated.push(format!("{path}.text"));
        size = bounded.measure();
        if size <= bound {
            return size;
        }
    }

    for (path, items) in of_kind(OmissibleKind::List) {
        let items = items.as_array().map(Vec::as_slice).unwrap_or_default();
        let total = items.len();
        if total == 0 {
            continue;
        }
        let marker = bounded.truncated.len();
        bounded.truncated.push(String::new());
        let mut keep = |count: usize| {
            bounded.change(path, |list| *list = Json::Array(items[..count].to_vec()));
            bounded.truncated[marker] = format!("{path}[{count}:{total}]");
            bounded.measure()
        };
        // An item the contract allows takes at least two bytes and its comma, and keeping one more
        // adds at most one digit to the marker, so the size grows with the count kept: the longest
        // prefix that fits is found by halving.
        let (mut low, mut high) = (0, total);
        let mut best = None;
        while low < high {
            let mid = low + (high - low) / 2;
            // `high` is the first count known, or ruled out from the start, not to fit.
            if keep(mid) <= bound {
                best = Some(mid);
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        size = keep(best.unwrap_or(0));
        if best.is_some() {
            return size;
        }
    }

    for (path, _) in of_kind(OmissibleKind::Text) {
        bounded.change(path, |field| field["text"] = Json::String(String::new()));
        let name = path.to_string();
        if !bounded.truncated.contains(&name) {
            bounded.truncated.push(name);
        }
        size = bounded.measure();
        if size <= bound {
            return size;
        }
    }

    size
}
