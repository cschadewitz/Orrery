//! Orrery starts only a verified Codex build (#1162), with the real pinned `codex app-server`. The
//! pinned binary itself opens in every other real suite; here:
//!
//! - a copy of it with one byte appended (another build, as far as Orrery can tell) is refused, with
//!   its digest, without the host being asked to start it (or to read any secret for it);
//! - npm's `codex` command, a Node script that then starts the binary, is refused the same way;
//! - a process that does not run the very file Orrery checked (here a byte-identical copy, while the
//!   check is shown the original's inode) is started but stopped before Orrery sends it anything;
//! - the pinned binary, with a bubblewrap it would prefer to its own on its PATH that the user's own
//!   processes could replace, is refused before it starts (#1286).
//!
//! From packages/cli/test/codex-app-server-image-real-1162.test.ts.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_codex::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use orrery_guards::codex_image::{
    CODEX_IMAGE_CHECK_TIMEOUT_MS, CODEX_VERIFIED_IMAGES, codex_image_target, file_image_identity, pin,
};
use orrery_js::json::json;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::{Place, WatchedHost, assert_contains, codex, failure, real, text};

/// Why a session of `command` is refused, and how many processes were started for it.
async fn refusal(
    place: &Place,
    command: &Path,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> (OrreryError, usize) {
    let host = WatchedHost::new();
    let mut options = place.options();
    options.agent = place.agent(json!({ "command": text(command), "permissions": { "default": "ask" } }));
    options.host = host.clone();
    change(&mut options);
    let refused = open_codex_app_server_session(options).await;
    let started = host.started.borrow().len();
    (failure(refused), started)
}

fn pinned() -> PathBuf {
    codex().expect("the pinned Codex").into()
}

/// A copy of the pinned binary, which may be run (`fs::copy` keeps its mode).
fn copy_in(place: &Place) -> PathBuf {
    let copy = place.join("codex");
    fs::copy(pinned(), &copy).expect("a copy");
    copy
}

#[test]
fn never_starts_a_build_whose_digest_is_not_the_pinned_one() {
    real(30, async {
        let place = Place::new().await;
        let other = copy_in(&place);
        let mut appended = OpenOptions::new().append(true).open(&other).expect("the copy");
        appended.write_all(&[0]).expect("one more byte");
        drop(appended);
        let (error, spawned) = refusal(&place, &other, |_| {}).await;
        assert_eq!(spawned, 0);
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        assert_contains(
            error.message(),
            "the Codex at its command is not a build Orrery verified",
        );
        let target = codex_image_target();
        assert_includes(
            &error.details(),
            json!({ "reason": "codex-image-unverified", "platform": target }),
        );
        let sha256 = error.detail("sha256").and_then(|digest| digest.as_str());
        let sha256 = sha256.expect("the digest of what it found");
        let hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        assert!(sha256.len() == 64 && sha256.bytes().all(hex), "{sha256}");
        let images = pin(CODEX_VERIFIED_IMAGES, "0.171.0").expect("the pinned version");
        assert_ne!(Some(sha256), pin(images, &target));
    });
}

#[test]
fn never_starts_npms_codex_command_a_node_script() {
    real(30, async {
        // node_modules/@openai/codex-linux-x64/vendor/<triple>/bin/codex -> node_modules/@openai/codex/bin/codex.js
        let binary = pinned();
        let scope = binary.ancestors().nth(5).expect("npm's directory of the packages");
        let shim = scope.join("codex/bin/codex.js");
        assert!(shim.exists(), "{}", shim.display());
        let place = Place::new().await;
        let (error, spawned) = refusal(&place, &shim, |_| {}).await;
        assert_eq!(spawned, 0);
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        assert_includes(&error.details(), json!({ "reason": "codex-image-unverified" }));
        assert_contains(error.message(), "an npm install's codex command is a Node script");
    });
}

#[test]
fn stops_a_started_process_that_does_not_run_the_file_orrery_checked_before_sending_it_anything() {
    real(30, async {
        // A byte-identical copy (same digest, another inode) is what starts, while the check is
        // shown the original's identity: only the inode tells them apart.
        let place = Place::new().await;
        let copy = copy_in(&place);
        let original = pinned().canonicalize().expect("its real path");
        let original = file_image_identity(&text(&original), CODEX_IMAGE_CHECK_TIMEOUT_MS, None).await;
        let original = original.expect("the pinned binary's identity");
        let (error, spawned) = refusal(&place, &copy, |options| {
            options.overrides.image_file = Some(Rc::new(move |_| {
                let original = original.clone();
                Box::pin(async move { Ok(original) })
            }));
            // The copy has no package around it: that check (#1286) is not what this case is about.
            options.overrides.package_check = Some(Rc::new(|_| Box::pin(async { Ok(None) })));
        })
        .await;
        assert_eq!(spawned, 1);
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        assert_contains(
            error.message(),
            "the process Orrery started does not run the Codex file Orrery checked",
        );
        assert_includes(&error.details(), json!({ "reason": "codex-image-unverified" }));
    });
}

/// #1286
#[test]
fn never_starts_codex_with_a_replaceable_bubblewrap_on_its_path() {
    real(30, async {
        let place = Place::new().await;
        let bwrap = place.write("path-bin/bwrap", "#!/bin/sh\nexit 1\n");
        fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).expect("an executable");
        let path = format!("{}:/usr/bin:/bin", place.path("path-bin"));
        let (error, spawned) = refusal(&place, &pinned(), |options| {
            options.env = Some([("PATH".to_owned(), path)].into());
        })
        .await;
        assert_eq!(spawned, 0);
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        assert_includes(
            &error.details(),
            json!({ "reason": "codex-image-unverified", "check": "codex-package" }),
        );
        assert_contains(
            error.message(),
            &format!("Codex would run the bubblewrap at {} on its PATH", text(&bwrap)),
        );
    });
}
