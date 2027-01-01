//! packages/engine/test/peers-paging-2254.test.ts: `peers.messages.list`'s pages are one list. The
//! cursor names the last message a page handed out, by its place in the order (`createdAt`, then
//! `messageId`), never a row count. A message that leaves a state filter, or one written between two
//! pages, neither repeats a message across the pages nor moves one past the reader.

use std::collections::HashSet;

use orrery_core::peers::*;
use orrery_model::PeerDeliveryState;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::support::*;

async fn page(t: &Peers, limit: i64, cursor: Option<String>, state: Option<PeerDeliveryState>) -> Page {
    let filter = PeerMessageFilter {
        participant_id: None,
        state,
        cursor,
        limit: Some(limit),
    };
    let page = t.service.messages(&scope_id(), filter).await?;
    let ids = page
        .items
        .iter()
        .map(|message| message.envelope.message_id.clone())
        .collect();
    Ok((ids, page.next_cursor))
}

type Page = orrery_base::Result<(Vec<String>, Option<String>)>;

#[test]
fn skips_none_when_a_message_ahead_of_the_cursor_leaves_the_state_filter_between_pages() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        for i in 1..=5 {
            t.send(&a, &[&b], &format!("m{i}")).await;
            t.clock.advance(1);
        }
        let (all, _) = page(&t, 200, None, None).await.unwrap();
        assert_eq!(all.len(), 5);
        let pending = Some(PeerDeliveryState::Pending);
        let (first, cursor) = page(&t, 2, None, pending).await.unwrap();
        assert_eq!(first, all[..2]);
        assert!(cursor.is_some());
        // The update between pages: the first message is cancelled, so it is no longer pending.
        // Counted by rows, the next page would start at the fourth and the third would never be
        // read.
        let operator = PeerCancelActor::Operator {
            principal_id: "op".into(),
        };
        t.service.cancel(&scope_id(), &all[0], operator).await.unwrap();
        let (second, cursor) = page(&t, 2, cursor, pending).await.unwrap();
        assert_eq!(second, all[2..4]);
        let (third, cursor) = page(&t, 2, cursor, pending).await.unwrap();
        assert_eq!((third.as_slice(), cursor), (&all[4..], None));
    });
}

#[test]
fn repeats_none_when_messages_are_written_between_pages_wherever_they_fall_in_the_order() {
    local(async {
        // Every message in the same millisecond: the order is the message id's, so a message
        // written later can fall ahead of the cursor as well as after it.
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        for i in 0..12 {
            t.send(&a, &[&b], &format!("before-{i}")).await;
        }
        let (before, _) = page(&t, 200, None, None).await.unwrap();
        let mut seen = Vec::new();
        let mut cursor = None;
        for number in 0.. {
            assert!(number < 50);
            let (ids, next) = page(&t, 4, cursor, None).await.unwrap();
            seen.extend(ids);
            // Writes between every two pages.
            for i in 0..3 {
                t.send(&a, &[&b], &format!("between-{number}-{i}")).await;
            }
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        // None twice, every message that was there when the read began, and the read in order.
        assert_eq!(seen.iter().collect::<HashSet<_>>().len(), seen.len());
        assert!(before.iter().all(|id| seen.contains(id)));
        assert!(seen.is_sorted());
    });
}

#[test]
fn refuses_a_cursor_it_did_not_give_a_row_count_from_an_older_daemon_included() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        for i in 0..3 {
            t.send(&a, &[&b], &format!("m{i}")).await;
        }
        let numbers = format!("m1.{}", orrery_js::buffer::to_base64url(b"[1,2]"));
        for cursor in ["2", "m1.!!!", &numbers] {
            assert_eq!(
                code(page(&t, 50, Some(cursor.into()), None).await),
                "PEER_INVALID",
                "{cursor}"
            );
        }
        // A cursor past the last message answers an empty page, not an error.
        let (_, cursor) = page(&t, 2, None, None).await.unwrap();
        let (rest, cursor) = page(&t, 2, cursor, None).await.unwrap();
        assert_eq!((rest.len(), cursor), (1, None));
    });
}
