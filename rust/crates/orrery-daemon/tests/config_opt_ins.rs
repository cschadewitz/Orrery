//! The experimental features that a workspace's configuration turns on (#1225) belong to the process, so
//! this is alone in its own.

use orrery_core::features::feature_enabled;
use orrery_daemon::config_file::{load_config, read_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::update_bootstrap::UpdateBootstrap;
use orrery_testkit::{TempWorkspace, local};

/// packages/cli/test/feedback-profile-449.test.ts, "leaves this process's experimental features as they were,
/// whatever the file says now" (#2626). The daemon checks a trigger's profile while it runs, and a checkout may
/// have the file gone at that moment too: `experimental:` waits for its next start.
#[test]
fn leaves_the_experimental_features_as_they_were_whatever_the_file_says_now() {
    local(async {
        let workspace = TempWorkspace::with_config("experimental:\n  feedback-triggers: true\n");
        let update = UpdateBootstrap::new(&Launch::default());
        let cwd = workspace.path().to_string_lossy().into_owned();
        let start = async || load_config(&cwd, None, &update, "0.0.0").await.unwrap();
        let features = || (feature_enabled("feedback-triggers"), feature_enabled("hooks"));

        let file = start().await.config_file.unwrap();
        assert_eq!(features(), (true, false));
        let read = async || {
            // By its name too, as `--config` gives it.
            let named = read_config("/nowhere", Some(&file)).await;
            let found = read_config(&cwd, None).await.unwrap();
            assert_eq!(found.config_dir, cwd);
            assert_eq!(features(), (true, false));
            (named.is_ok(), found.config.experimental.is_some())
        };
        std::fs::write(&file, "experimental: { feedback-triggers: false, hooks: true }\n").unwrap();
        assert_eq!(read().await, (true, true));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read().await, (false, false));
        std::fs::write(&file, "experimental: { feedback-triggers: false, hooks: true }\n").unwrap();
        start().await;
        assert_eq!(features(), (false, true));
    });
}
