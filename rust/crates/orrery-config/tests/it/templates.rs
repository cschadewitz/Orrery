//! Template authoring, by the scripts of the TypeScript's own tests, and what a script cannot hold.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, Subscription, json, node_path};
use orrery_config::config_model::ChangedWorkflow;
use orrery_config::{Check, ConfigGenerationProvider, ConfigModel, ConfigModelOptions};
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, stringify};
use orrery_protocol::{ConfigApplyResult, ConfigGenerationStatus, TemplateSourceCandidate};
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Call};
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::load;
use pretty_assertions::assert_eq;

use crate::workspace::{self, Stage, failure};

#[test]
fn authors_templates_as_the_typescript_does() {
    load("config/templates.scripts").check_values(workspace::answer);
}

#[test]
fn authors_made_up_templates_as_the_typescript_does() {
    load("config/templates-random.stories").check_values(workspace::answer);
}

const REVIEW: &str = "---\nid: sdlc/review\n---\nReview the change.\n";
const OUTER: &str = "---\nid: outer\n---\nFirst {{> sdlc/review}}\n";
const SHIP: &str = "id: ship
name: Ship
version: '3'
start: start
nodes:
  start: {type: start}
  review: {type: agent, agent: {role: reviewer}, template: sdlc/review}
  end: {type: end}
edges:
  - {from: start, to: review}
  - {from: review, to: end}
";
const HISTORY: &str = ".orrery-template-history.json";

/// A folder with a template, another that includes it and a workflow that uses it.
struct Desk {
    _top: TempWorkspace,
    stage: Rc<Stage>,
}

impl Desk {
    async fn new() -> Self {
        let (top, stage) = workspace::set_up(&json!({ "files": {
            "orrery.config.yaml": "templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n",
            "templates/sdlc/review.md": REVIEW,
            "templates/outer.md": OUTER,
            "workflows/ship.yaml": SHIP,
        } }))
        .await;
        Self { _top: top, stage }
    }

    async fn call(&self, name: &str, params: Json) -> Result<Json> {
        self.stage.clone().call(name, &json!({ "params": params })).await
    }

    async fn get(&self) -> Json {
        self.call("templates.get", json!({})).await.unwrap()
    }

    fn at(&self, path: &str) -> PathBuf {
        path.split('/')
            .fold(PathBuf::from(&self.stage.dir), |at, part| at.join(part))
    }

    fn text(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.at(path)).ok()
    }

    /// Reviews the rename of the template, and answers what then renames it.
    async fn reviewed_rename(&self) -> Json {
        let catalog = self.get().await;
        let mut params = fenced(&catalog, asset(&catalog, "sdlc/review"));
        params["newId"] = "sdlc/critique".into();
        params["validateOnly"] = true.into();
        let review = self.call("templates.rename", params.clone()).await.unwrap();
        params["validateOnly"] = false.into();
        params["reviewToken"] = review["reviewToken"].clone();
        params
    }
}

fn asset<'a>(catalog: &'a Json, id: &str) -> &'a Json {
    let mut assets = catalog["assets"].as_array().unwrap().iter();
    assets.find(|asset| asset["id"] == id).unwrap()
}

/// The params of every call that names a source of a catalog.
fn fenced(catalog: &Json, source: &Json) -> Json {
    json!({
        "target": catalog["target"],
        "expectedCatalogRevision": catalog["catalogRevision"],
        "expectedConfigGeneration": catalog["generation"],
        "key": source["key"],
        "expectedSourceRevision": source["revision"],
    })
}

fn code_of(error: &OrreryError) -> Option<String> {
    failure(error)["code"].as_str().map(str::to_owned)
}

/// Another writer, who comes just before a file is looked at.
fn before_lstat(path: PathBuf, act: impl Fn() + Send + Sync + 'static) -> faults::Guard {
    faults::on(move |call: &Call<'_>| {
        if call.syscall == "lstat" && Path::new(call.path) == path {
            act();
        }
        None
    })
}

#[test]
fn a_rename_keeps_an_edit_made_after_the_final_plan() {
    local(async {
        let desk = Desk::new().await;
        let rename = desk.reviewed_rename().await;
        let theirs = "---\nid: outer\n---\nTheir edit {{> sdlc/review}}\n";
        // The workflow is written first, and the other template just after it.
        let (ship, outer) = (desk.at("workflows/ship.yaml"), desk.at("templates/outer.md"));
        let racing = before_lstat(outer.clone(), move || {
            if fs::read_to_string(&ship).unwrap().contains("sdlc/critique")
                && fs::read_to_string(&outer).unwrap() == OUTER
            {
                fs::write(&outer, theirs).unwrap();
            }
        });
        let refused = desk.call("templates.rename", rename).await.unwrap_err();
        drop(racing);
        assert_eq!(code_of(&refused).as_deref(), Some("CONFIG_STALE"));
        assert_eq!(
            refused.message(),
            "templates/outer.md changed since review. Nothing of it was overwritten. Review the rename again."
        );
        assert_eq!(desk.text("templates/outer.md").as_deref(), Some(theirs));
        // What the rename had already written is put back.
        assert_eq!(desk.text("workflows/ship.yaml").as_deref(), Some(SHIP));
        assert_eq!(desk.text("templates/sdlc/review.md").as_deref(), Some(REVIEW));
    });
}

#[test]
fn a_rename_does_not_remove_a_moved_source_that_was_edited() {
    local(async {
        let desk = Desk::new().await;
        let rename = desk.reviewed_rename().await;
        let theirs = REVIEW.replace("Review the change.", "Their edit.");
        let (old, new) = (
            desk.at("templates/sdlc/review.md"),
            desk.at("templates/sdlc/critique.md"),
        );
        let racing = before_lstat(old.clone(), {
            let theirs = theirs.clone();
            move || {
                if new.exists() {
                    fs::write(&old, &theirs).unwrap();
                }
            }
        });
        let refused = desk.call("templates.rename", rename).await.unwrap_err();
        drop(racing);
        assert_eq!(code_of(&refused).as_deref(), Some("CONFIG_STALE"));
        assert_eq!(desk.text("templates/sdlc/review.md"), Some(theirs));
        assert_eq!(desk.text("templates/sdlc/critique.md"), None);
        assert_eq!(desk.text("templates/outer.md").as_deref(), Some(OUTER));
        assert_eq!(desk.text("workflows/ship.yaml").as_deref(), Some(SHIP));
    });
}

#[test]
fn a_rename_does_not_replace_a_history_that_was_changed() {
    local(async {
        let desk = Desk::new().await;
        let key = asset(&desk.get().await, "sdlc/review")["key"].clone();
        let rows = |digit: &str| {
            let row = json!({ "key": key, "revision": digit.repeat(64), "at": "1970-01-01T00:00:00.000Z" });
            stringify(&[row]) + "\n"
        };
        let history = desk.at(HISTORY);
        fs::write(&history, rows("a")).unwrap();
        let rename = desk.reviewed_rename().await;
        // The third look is the last one, after the new text was worked out: the first two read it.
        let looks = AtomicUsize::new(0);
        let theirs = rows("b");
        let racing = before_lstat(history.clone(), {
            let theirs = theirs.clone();
            move || {
                if looks.fetch_add(1, Ordering::SeqCst) == 2 {
                    fs::write(&history, &theirs).unwrap();
                }
            }
        });
        let refused = desk.call("templates.rename", rename).await.unwrap_err();
        drop(racing);
        assert_eq!(code_of(&refused).as_deref(), Some("CONFIG_STALE"));
        assert!(refused.message().starts_with(HISTORY), "{refused}");
        assert_eq!(desk.text(HISTORY), Some(theirs));
        assert_eq!(desk.text("templates/sdlc/review.md").as_deref(), Some(REVIEW));
        assert_eq!(desk.text("templates/sdlc/critique.md"), None);
    });
}

#[test]
fn a_rename_never_takes_the_place_of_a_file_that_appears() {
    local(async {
        let desk = Desk::new().await;
        let rename = desk.reviewed_rename().await;
        let new = desk.at("templates/sdlc/critique.md");
        let racing = faults::on({
            let new = new.clone();
            move |call: &Call<'_>| {
                if call.syscall == "link" && call.dest.is_some_and(|dest| Path::new(dest) == new) {
                    fs::write(&new, "theirs").unwrap();
                }
                None
            }
        });
        let refused = desk.call("templates.rename", rename).await.unwrap_err();
        drop(racing);
        assert_eq!(
            refused.message(),
            "A file is already at templates/sdlc/critique.md. Choose another id."
        );
        assert_eq!(desk.text("templates/sdlc/critique.md").as_deref(), Some("theirs"));
        assert_eq!(desk.text("templates/sdlc/review.md").as_deref(), Some(REVIEW));
        assert_eq!(desk.text("templates/outer.md").as_deref(), Some(OUTER));
        assert_eq!(desk.text("workflows/ship.yaml").as_deref(), Some(SHIP));
    });
}

#[test]
fn a_rename_says_which_files_it_could_not_put_back() {
    local(async {
        let desk = Desk::new().await;
        let rename = desk.reviewed_rename().await;
        let (outer, ship) = (desk.at("templates/outer.md"), desk.at("workflows/ship.yaml"));
        let written = AtomicUsize::new(0);
        // The disk fails once the workflow is written, and stays so.
        let failing = faults::on(move |call: &Call<'_>| {
            let dest = call.dest.map(Path::new);
            let again = dest == Some(&*ship) && written.fetch_add(1, Ordering::SeqCst) > 0;
            (call.syscall == "rename" && (dest == Some(&*outer) || again)).then(|| NodeError::of("EIO", "rename"))
        });
        let refused = desk.call("templates.rename", rename).await.unwrap_err();
        drop(failing);
        assert_eq!(code_of(&refused).as_deref(), Some("CONFIG_INVALID"));
        let told = "Renaming failed (EIO: i/o error, rename) and could not put back workflows/ship.yaml (EIO: i/o \
                    error, rename). The other files were put back; reconcile that file by hand.";
        assert_eq!(refused.message(), told);
        assert_eq!(desk.text("templates/outer.md").as_deref(), Some(OUTER));
        // No half-written file stays behind.
        assert_eq!(fs::read_dir(desk.at("templates")).unwrap().count(), 2);
    });
}

/// Whoever holds a token of the TypeScript daemon finds it good here, and the history's keys are its keys.
#[test]
fn keys_and_revisions_are_the_digests_that_the_typescript_makes() {
    local(async {
        let desk = Desk::new().await;
        let catalog = desk.get().await;
        let path = |path: &str| desk.at(path).to_string_lossy().into_owned();
        let digest = |value: Json| sha256(&stringify(&value));
        let outer = [sha256(&path("templates/outer.md")), sha256(OUTER)];
        let review = [sha256(&path("templates/sdlc/review.md")), sha256(REVIEW)];
        let ship = [sha256(&path("workflows/ship.yaml")), sha256(SHIP)];
        for (id, [key, revision]) in [("outer", &outer), ("sdlc/review", &review)] {
            assert_eq!(asset(&catalog, id)["key"], **key);
            assert_eq!(asset(&catalog, id)["revision"], **revision);
        }
        let config = &catalog["configRevision"];
        assert_eq!(*config, sha256(&desk.text("orrery.config.yaml").unwrap()));
        assert_eq!(catalog["contextRevision"], digest(json!([config, [ship]])));
        assert_eq!(
            catalog["catalogRevision"],
            digest(json!([config, [outer, review], [ship]]))
        );
        assert_eq!(
            catalog["assignments"][0]["key"],
            format!(r#"{}:["nodes","review"]"#, ship[0])
        );

        let mut candidate = fenced(&catalog, asset(&catalog, "outer"));
        candidate["draftSequence"] = 1.into();
        candidate["text"] = "---\nid: outer\n---\nOther\n".into();
        let reviewed = desk.call("templates.validate", candidate.clone()).await.unwrap();
        assert_eq!(
            reviewed["candidateRevision"],
            digest(json!([
                catalog["catalogRevision"],
                outer[0],
                sha256(candidate["text"].as_str().unwrap())
            ]))
        );
        let rename = desk.reviewed_rename().await;
        assert_eq!(
            rename["reviewToken"],
            digest(json!([
                catalog["catalogRevision"],
                catalog["generation"],
                review[0],
                review[1],
                "sdlc/review",
                "sdlc/critique",
                "templates/sdlc/review.md",
                "templates/sdlc/critique.md",
                ["ship:review", "template:outer"],
                [],
                [],
            ]))
        );
    });
}

const RELEASE: &str = "ORRERY_RELEASE";
const RELEASE_TEST: &str = "templates::a_managed_servers_shipped_templates_are_read_and_never_written";

/// The environment belongs to the whole process, so each part is in one of its own.
#[test]
fn a_managed_servers_shipped_templates_are_read_and_never_written() {
    const SHIPPED: &str = "---\nid: sdlc/design\n---\nShipped instruction\n";
    const INSIDE: &str = "ORRERY_TEMPLATES_TEST";
    let config = |desk: &Desk, templates: &str, workflows: &str| {
        let text = format!("templates: ['{templates}']\nworkflows: [{workflows}]\n");
        fs::write(desk.at("orrery.config.yaml"), text).unwrap();
    };
    let shipped = "${ORRERY_RELEASE}/templates/**/*.md";
    match std::env::var(INSIDE).as_deref() {
        Ok("released") => local(async {
            let desk = Desk::new().await;
            config(&desk, shipped, "");
            let catalog = desk.get().await;
            let assets = catalog["assets"].as_array().unwrap();
            assert_eq!(assets.len(), 1);
            assert_eq!(assets[0]["id"], "sdlc/design");
            assert_eq!(assets[0]["source"], json!({ "state": "available", "text": SHIPPED }));
            let release = fs::canonicalize(std::env::var(RELEASE).unwrap()).unwrap();
            let path = node_path::join(&[&release.to_string_lossy(), "templates", "design.md"]);
            assert_eq!(assets[0]["key"], sha256(&path));
            assert_eq!(catalog["createRefused"], Json::Null);

            // Read-only: authoring against the shipped release still refuses.
            let mut candidate = fenced(&catalog, &assets[0]);
            candidate["draftSequence"] = 1.into();
            candidate["text"] = SHIPPED.into();
            let refused = desk.call("templates.validate", candidate).await.unwrap_err();
            assert_eq!(code_of(&refused).as_deref(), Some("NOT_SUPPORTED"));

            config(&desk, "${HOME}/templates/**/*.md", "");
            let refused = desk.call("templates.get", json!({})).await.unwrap_err();
            assert_eq!(code_of(&refused).as_deref(), Some("NOT_SUPPORTED"));
            config(&desk, shipped, "'${ORRERY_RELEASE}/${OTHER}/*.yaml'");
            let refused = desk.call("templates.get", json!({})).await.unwrap_err();
            assert_eq!(code_of(&refused).as_deref(), Some("NOT_SUPPORTED"));
        }),
        Ok(_) => local(async {
            let desk = Desk::new().await;
            config(&desk, shipped, "");
            let refused = desk.call("templates.get", json!({})).await.unwrap_err();
            assert_eq!(code_of(&refused).as_deref(), Some("NOT_SUPPORTED"));
        }),
        Err(_) => {
            let release = TempWorkspace::new();
            release.write("templates/design.md", SHIPPED);
            for (part, release) in [("released", release.path()), ("empty", Path::new(""))] {
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", RELEASE_TEST])
                    .env(INSIDE, part)
                    .env(RELEASE, release)
                    .status();
                assert!(status.unwrap().success(), "{part}");
            }
        }
    }
}

/// Generations that are always what was saved.
struct Active;

#[async_trait(?Send)]
impl ConfigGenerationProvider for Active {
    fn effective_config(&self) -> Json {
        json!({})
    }

    fn status(&self, _raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        Ok(from_value(json!({
            "savedRevision": revision,
            "activeRevision": revision,
            "activeGeneration": "11111111-1111-4111-8111-111111111111",
            "state": "active",
            "restartRequired": [],
        }))
        .expect("a status"))
    }

    async fn apply(
        &self,
        _raw: Option<Json>,
        _revision: &str,
        _expected_generation: &str,
        _validate_only: bool,
        _recheck: Check,
    ) -> Result<ConfigApplyResult> {
        unreachable!("nothing is applied")
    }

    fn on_change(&self, _listener: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        Subscription::none()
    }
}

/// The configuration model's own lock decides, so this one is over the whole of it.
#[test]
fn of_two_saves_at_the_same_time_one_wins_with_one_line_of_history() {
    local(async {
        let desk = Desk::new().await;
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: desk.stage.dir.clone(),
            generations: Some(Rc::new(Active)),
            ..ConfigModelOptions::default()
        });
        let anyone: Check = Rc::new(|| Box::pin(async { Ok(()) }));
        let target = workspace::target;
        let catalog = model.templates.read(target(), anyone.clone()).await.unwrap();
        let review = catalog.assets.iter().find(|asset| asset.id == "sdlc/review").unwrap();
        let text = REVIEW.replace("Review the change.", "Extra review instruction.");
        let candidate = TemplateSourceCandidate {
            target: target(),
            key: review.key.clone(),
            expected_source_revision: review.revision.clone(),
            expected_catalog_revision: catalog.catalog_revision.clone(),
            expected_config_generation: catalog.generation.clone(),
            draft_sequence: 1,
            text: text.clone(),
        };
        let reviewed = model
            .templates
            .validate(candidate.clone(), anyone.clone())
            .await
            .unwrap();
        let save = || {
            let revision = reviewed.candidate_revision.clone();
            model.templates.save(candidate.clone(), revision, anyone.clone())
        };
        let (one, other) = tokio::join!(save(), save());
        let (won, lost) = if one.is_ok() { (one, other) } else { (other, one) };
        assert_eq!(won.unwrap().candidate_revision, reviewed.candidate_revision);
        let Err(lost) = lost else { panic!("both saved") };
        assert_eq!(code_of(&lost).as_deref(), Some("CONFIG_STALE"));
        let history = model
            .templates
            .history(review.key.clone(), target(), anyone)
            .await
            .unwrap();
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].revision, sha256(&text));
        assert!(!desk.text(HISTORY).unwrap().contains("Extra review instruction"));
    });
}
