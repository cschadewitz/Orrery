//! What the recorded calls of read_model.rs do not show: which reads an answer costs, and who is
//! blocked on a question. From packages/daemon/test/read-methods.test.ts.

use orrery_protocol::{ArtifactsGetParams, RunsEventsParams};
use orrery_store::ArtifactStore;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::read_model::recorded;

/// #208: a page is a ranged read, so the cost of scrolling a run whose log is tens of
/// thousands of `agent.update` lines is a page rather than the log. The projection cannot
/// show that by its answers, which are identical either way, so what is asserted is the
/// call it makes: the range, once, with the limit the client asked for plus the one event
/// that answers `has_more`, and never the whole log.
#[test]
fn pages_through_the_stores_ranged_read_and_never_reads_the_whole_log() {
    let store = recorded("runs");
    let page = |before, after, limit, types: Option<Vec<String>>| {
        let params = RunsEventsParams {
            before,
            after,
            limit,
            types,
            ..RunsEventsParams::new("run-parent".to_owned())
        };
        local(store.reads.runs_events(&params)).unwrap()
    };
    let back = page(Some(16), None, 3, None);
    assert_eq!(
        back.events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        [13, 14, 15]
    );
    assert!(back.has_more);
    assert_eq!(back.last_seq, 16);
    let types = vec!["step.scheduled".to_owned()];
    let forward = page(None, Some(2), 1, Some(types.clone()));
    assert_eq!(forward.events.len(), 1);
    assert!(forward.has_more);

    // The whole log is what the ranged read replaces; `last_seq` comes from the store too.
    assert_eq!(*store.events.whole_reads.borrow(), Vec::<String>::new());
    let ranges = store.events.ranges.borrow();
    let asked: Vec<_> = ranges
        .iter()
        .map(|(run_id, range, _)| (&**run_id, range.before, range.after, range.limit, range.types.clone()))
        .collect();
    assert_eq!(
        asked,
        [
            ("run-parent", Some(16), None, Some(4), None),
            ("run-parent", None, Some(2), Some(2), Some(types)),
        ]
    );
}

/// The body that `artifacts.get` declines for not being text is in the store byte for byte, and the size told
/// is the number of them. Nothing opened it to find that out.
#[test]
fn a_body_that_is_not_text_is_declined_and_not_lost() {
    let store = recorded("artifacts");
    let get = ArtifactsGetParams {
        artifact_id: Some("art-shot".to_owned()),
        ..ArtifactsGetParams::default()
    };
    let shown = local(store.reads.artifacts_get(&get)).unwrap();
    assert_eq!(shown.text, None);
    assert_eq!(*store.artifacts.bodies.borrow(), Vec::<String>::new());
    let png = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0xfe, 0x00, 0x01, 0x7f,
    ];
    assert_eq!(shown.artifact.size, png.len() as i64);
    assert_eq!(local(store.artifacts.bytes("art-shot")).unwrap(), png);
}
