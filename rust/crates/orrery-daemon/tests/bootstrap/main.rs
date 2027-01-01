//! What `orrery serve` makes of a workspace before it answers anyone: which configuration it finds, what
//! it refuses to start with, the engine it wires and what it says while it starts. From
//! packages/cli/test/bootstrap.test.ts and the smaller suites that each module names.

mod app;
mod config;
mod config_start;
mod experimental_warnings;
mod model_choice;
mod permission_rules;
mod program;
mod protected_paths;
mod release_assets;
mod server_config;
mod store_format;
mod typed_workspace;
mod workspaces;

use std::path::Path;
use std::rc::Rc;

use orrery_base::{Logger, Result, silent_logger};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_daemon::bootstrap::{App, bootstrap};
use orrery_daemon::config_file::{LoadedConfig, load_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::store_opening::{StoreOpening, settle_store};
use orrery_daemon::update_bootstrap::UpdateBootstrap;
use orrery_testkit::TempWorkspace;

const TINY: &str = "
id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
";
const TINY_CONFIG: &str = "version: 1\nworkflows: [tiny.yaml]\ntemplates: []\n";

fn text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_str().unwrap().to_owned()
}

/// A workspace that runs `TINY`.
fn tiny() -> TempWorkspace {
    let workspace = TempWorkspace::with_config(TINY_CONFIG);
    workspace.write("tiny.yaml", TINY);
    workspace
}

/// The engine over a workspace, opened in the order in which `serve` opens it.
struct Opened {
    app: App,
    store: StoreOpening,
    _features: OnlyFeatures,
}

impl Opened {
    async fn close(self) {
        self.app.close().await;
        self.store.registration.unwrap().release().unwrap();
    }
}

async fn load(cwd: impl AsRef<Path>, config: Option<&str>) -> Result<LoadedConfig> {
    let launch = Launch::default();
    let update = UpdateBootstrap::new(&launch);
    load_config(&text(cwd), config, &update, launch.version()).await
}

async fn settle(loaded: &LoadedConfig) -> Result<StoreOpening> {
    let launch = Launch::default();
    let update = UpdateBootstrap::new(&launch);
    settle_store(loaded, &launch, &update, &*silent_logger()).await
}

async fn open(workspace: &TempWorkspace) -> Result<Opened> {
    let features = only_features(&[]);
    let loaded = load(workspace.path(), None).await?;
    let store = settle(&loaded).await?;
    let logger: Rc<dyn Logger> = silent_logger();
    match bootstrap(&loaded, &Launch::default(), &store, logger).await {
        Ok(app) => Ok(Opened {
            app,
            store,
            _features: features,
        }),
        Err(error) => {
            store.registration.unwrap().release()?;
            Err(error)
        }
    }
}

/// Why it does not open.
async fn refused(workspace: &TempWorkspace) -> orrery_base::OrreryError {
    match open(workspace).await {
        Ok(_) => panic!("it opened"),
        Err(error) => error,
    }
}
