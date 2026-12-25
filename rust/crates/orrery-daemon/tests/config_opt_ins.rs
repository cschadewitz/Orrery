//! The experimental features that a workspace's configuration turns on (#1225) belong to the process, so
//! this is alone in its own.

use orrery_core::features::feature_enabled;
use orrery_daemon::config_file::load_config;
use orrery_daemon::launch::Launch;
use orrery_daemon::update_bootstrap::UpdateBootstrap;
use orrery_testkit::{TempWorkspace, local};

/// A running daemon reads its configuration again to check a trigger's profile (#2152). A checkout may
/// have the file gone at that moment, and the daemon goes on with the features it was started with.
#[test]
fn keeps_the_experimental_features_while_the_file_is_gone() {
    local(async {
        let workspace = TempWorkspace::with_config("experimental:\n  feedback-triggers: true\n");
        let update = UpdateBootstrap::new(&Launch::default());
        let cwd = workspace.path().to_string_lossy().into_owned();
        let load = async || load_config(&cwd, None, &update, "0.0.0").await.unwrap();

        let file = load().await.config_file.unwrap();
        assert!(feature_enabled("feedback-triggers"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(load().await.config_file, None);
        assert!(feature_enabled("feedback-triggers"));
        std::fs::write(&file, "experimental: {}\n").unwrap();
        assert_eq!(load().await.config_file, Some(file));
        assert!(!feature_enabled("feedback-triggers"));
    });
}
