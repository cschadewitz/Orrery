//! The cursors of `JournalPeerService`'s two lists.

use std::sync::Arc;

use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_core::peers::{PeerMessageRecord, PeerPage};
use orrery_js::string::compare;

use crate::service::refusal;

/// A messages cursor (#2254) names the last message a page handed out by its place in the order
/// (`createdAt`, then `messageId`), never by a count: the next page is the messages after it as the
/// scope stands when that page is read. One written meanwhile ahead of it, or one that left a state
/// filter, neither repeats a message across pages nor moves one past the reader; one that arrives
/// ahead of the cursor is in the next read from the start. Opaque to every caller.
const MESSAGES_CURSOR_PREFIX: &str = "m1.";

fn invalid() -> OrreryError {
    refusal(ErrorCode::PeerInvalid, "the cursor is not one this service gave")
}

fn messages_cursor(record: &PeerMessageRecord) -> String {
    let key = orrery_js::json::stringify(&[&record.envelope.created_at, &record.envelope.message_id]);
    let bytes = orrery_js::string::to_utf8(&key);
    format!(
        "{MESSAGES_CURSOR_PREFIX}{}",
        orrery_js::buffer::to_base64url(bytes.as_bytes())
    )
}

fn messages_cursor_key(cursor: &str) -> Result<[String; 2]> {
    let text = cursor.strip_prefix(MESSAGES_CURSOR_PREFIX).ok_or_else(invalid)?;
    let key = orrery_js::json::parse_slice(&orrery_js::buffer::from_base64(text)).map_err(|_| invalid())?;
    let Json::Array(key) = key else { return Err(invalid()) };
    match <[Json; 2]>::try_from(key) {
        Ok([Json::String(created_at), Json::String(message_id)]) => Ok([created_at, message_id]),
        _ => Err(invalid()),
    }
}

/// One page of `records` (in `messages`' order) after the message `cursor` names.
pub(crate) fn paged_messages(
    records: &[Arc<PeerMessageRecord>],
    cursor: Option<&str>,
    limit: i64,
) -> Result<PeerPage<Arc<PeerMessageRecord>>> {
    let start = match cursor {
        None => 0,
        Some(cursor) => {
            let [created_at, message_id] = messages_cursor_key(cursor)?;
            let after = records.iter().position(|record| {
                compare(&record.envelope.created_at, &created_at)
                    .then_with(|| compare(&record.envelope.message_id, &message_id))
                    .is_gt()
            });
            after.unwrap_or(records.len())
        }
    };
    let rest = &records[start..];
    let items = rest[..rest.len().min(count(limit))].to_vec();
    let more = items.len() < rest.len();
    Ok(PeerPage {
        next_cursor: items.last().filter(|_| more).map(|last| messages_cursor(last)),
        items,
    })
}

pub(crate) fn paged<T>(mut items: Vec<T>, cursor: Option<&str>, limit: i64) -> Result<PeerPage<T>> {
    let start = match cursor {
        None => 0,
        Some(cursor) => {
            let digits = !cursor.is_empty() && cursor.bytes().all(|byte| byte.is_ascii_digit());
            let start = cursor.parse::<u64>().ok().filter(|start| digits && *start < 1 << 53);
            usize::try_from(start.ok_or_else(invalid)?).unwrap_or(usize::MAX)
        }
    };
    let total = items.len();
    items.truncate(start.saturating_add(count(limit)));
    let items = items.split_off(start.min(items.len()));
    let next = start + items.len();
    Ok(PeerPage {
        next_cursor: (next < total).then(|| next.to_string()),
        items,
    })
}

fn count(limit: i64) -> usize {
    usize::try_from(limit).unwrap_or(0)
}
