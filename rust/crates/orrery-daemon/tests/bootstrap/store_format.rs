//! The format of the store that a start stamps, and those it refuses. From
//! packages/cli/test/bootstrap.test.ts (#566) and packages/cli/test/remote-enroll-store-format.test.ts.

use orrery_base::{ErrorCode, json};
use orrery_js::json::{parse, stringify};
use orrery_store::workspace_identity;
use orrery_store_format::store_format::{StoreFormatMode, StoreFormatOptions, StoreFormatStatus, enter_store_format};
use orrery_testkit::{TempWorkspace, local, repository};
use pretty_assertions::assert_eq;

use crate::{open, refused, text, tiny};

const MARKER: &str = ".orrery/store-format.json";

#[test]
fn stamps_the_store_format_and_refuses_a_store_from_a_newer_format() {
    local(async {
        let workspace = tiny();
        open(&workspace).await.unwrap().close().await;
        let mut marker = parse(&workspace.read(MARKER)).unwrap();
        let manifest = std::fs::read_to_string(repository().join("release-compatibility.json")).unwrap();
        assert_eq!(marker["epoch"], parse(&manifest).unwrap()["storeEpoch"]);

        marker["epoch"] = json!("future-format-v9");
        marker["writtenBy"] = json!("9.0.0");
        let newer = stringify(&marker);
        workspace.write(MARKER, &newer);
        let error = refused(&workspace).await;
        assert!(error.is(ErrorCode::StoreFormat), "{error:?}");
        assert_eq!(error.detail("reason"), Some(&json!("NEWER")));
        assert_eq!(workspace.read(MARKER), newer);
    });
}

/// `orrery remote enroll` writes the workspace's identity in a store that may be new. It stamps the store
/// first, or the first `orrery serve` would refuse it.
#[test]
fn opens_a_store_that_holds_only_an_identity_when_it_was_stamped_first_and_not_otherwise() {
    local(async {
        let stamped = TempWorkspace::with_config("version: 1\n");
        let store = text(stamped.join(".orrery"));
        let enter = |mode| enter_store_format(&store, StoreFormatOptions::new("test", mode));
        enter(StoreFormatMode::Write).await.unwrap();
        workspace_identity(&store).await.unwrap();
        let outcome = enter(StoreFormatMode::Read).await.unwrap();
        assert_eq!(outcome.status, StoreFormatStatus::Current);
        open(&stamped).await.unwrap().close().await;

        let unstamped = TempWorkspace::with_config("version: 1\n");
        workspace_identity(&text(unstamped.join(".orrery"))).await.unwrap();
        let error = refused(&unstamped).await;
        assert!(error.is(ErrorCode::StoreFormat), "{error:?}");
        assert_eq!(error.detail("reason"), Some(&json!("CARRYOVER_REQUIRED")));
    });
}
