//! The workspace's configuration file: finding it, reading it, and what an agent may not touch
//! beside it, from packages/cli/src/bootstrap.ts.

use indexmap::IndexSet;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path as path};
use orrery_contracts::agents::ProtectedPaths;
use orrery_core::features::{experimental_opt_ins, set_process_opt_ins};
use orrery_guards::permissions::permission_policy_paths;
use orrery_js::json::to_value;
use orrery_model::hooks::issue_path::{PathSegment, format_hook_issue_path};
use orrery_model::{
    CONFIG_FILENAMES, HostSpec, LEGACY_CONFIG_FILENAMES, MobilePushConfig, OrreryConfig, SecretDefinition,
};
use orrery_protocol::first_run_fence::{first_run_layout, holds_first_run_ownership};
use orrery_schema::{Parse as _, Segment, ZodError};
use orrery_store_format::store_dir_migration::{AdoptLegacyStoreDirOptions, adopt_legacy_store_dir};
use orrery_sys::fs;
use orrery_sys::os::homedir;
use orrery_triggers::feedback_profile::FeedbackProfileConfig;

use crate::typed_workspace::assert_no_unowned_typed_workspace;
use crate::update_bootstrap::UpdateBootstrap;

/// The configuration a daemon starts with, and where it came from.
#[derive(Clone, Debug)]
pub struct LoadedConfig {
    pub config: OrreryConfig,
    pub config_dir: String,
    /// The file itself, which `config.get` and `config.set` serve: finding it again in the daemon
    /// could find a different one (#174). `None`: there is none, and the defaults hold.
    pub config_file: Option<String>,
}

impl LoadedConfig {
    /// The store's absolute path.
    pub fn store_dir(&self) -> String {
        path::resolve(&[&self.config_dir, &self.config.store_dir])
    }
}

/// The configuration for `cwd`, or the one `config_path` names, with this process's slot in every
/// enrolled update window taken before anything opens the store.
pub async fn load_config(
    cwd: &str,
    config_path: Option<&str>,
    update: &UpdateBootstrap,
    app_version: &str,
) -> Result<LoadedConfig> {
    let config_path_dir = config_path.map(|file| path::dirname(&path::resolve(&[file])).to_owned());
    let mut starts = vec![cwd];
    starts.extend(config_path_dir.as_deref());
    assert_no_unowned_typed_workspace(&starts)?;
    let file = match config_path {
        Some(file) => Some(file.to_owned()),
        None => find_config(cwd).await?,
    };
    let mut loaded = if let Some(file) = file {
        let text = fs::read_text(&file).await?;
        let raw = parse_config_file(&file, &text)?;
        let config = parse_config(&raw).map_err(|error| refused_config(&file, error))?;
        let file = path::resolve(&[&file]);
        LoadedConfig {
            config,
            config_dir: path::dirname(&file).to_owned(),
            config_file: Some(file),
        }
    } else {
        LoadedConfig {
            config: parse_config(&json!({})).map_err(OrreryError::foreign)?,
            config_dir: path::resolve(&[cwd]),
            config_file: None,
        }
    };
    adopt_store_dir(&mut loaded, update, app_version).await?;
    update.enter(&loaded.config_dir, &loaded.store_dir()).await?;
    // The daemon runs with the experimental features its workspace turned on (#1225). A change of
    // `experimental:` waits for its next start: what a running daemon reads again is `read_config`'s.
    if loaded.config_file.is_some() {
        set_process_opt_ins(experimental_opt_ins(&to_value(&loaded.config)));
    }
    Ok(loaded)
}

/// The `dashboard.members` that `file` lists now, for a running hub to compare with the list it
/// started on (#2331). It only reads. [`load_config`] also turns on the features the file names,
/// for this whole process, moves an old store and enters its update window: a daemon does those
/// when it starts, never because someone looked at a page.
pub async fn saved_dashboard_members(file: &str) -> Result<Vec<String>> {
    let saved = parse_config_file(file, &fs::read_text(file).await?)?;
    let config = parse_config(&saved).map_err(OrreryError::foreign)?;
    Ok(config.dashboard.unwrap_or_default().members)
}

/// `parseOrreryConfig`: an empty file is an empty configuration.
pub fn parse_config(raw: &Json) -> Result<OrreryConfig, ZodError> {
    if raw.is_null() {
        OrreryConfig::parse(&json!({}))
    } else {
        OrreryConfig::parse(raw)
    }
}

/// Each issue is given by its path and message (`orrery validate` prints them, #1933); none holds an
/// input value.
fn refused_config(file: &str, error: ZodError) -> OrreryError {
    let issues: Vec<Json> = error
        .issues
        .iter()
        .map(|issue| {
            let path: Vec<PathSegment> = issue
                .path
                .iter()
                .map(|segment| match segment {
                    Segment::Key(key) => key.clone().into(),
                    Segment::Index(index) => (*index).into(),
                })
                .collect();
            json!({ "path": format_hook_issue_path(&path), "message": issue.message })
        })
        .collect();
    OrreryError::new(ErrorCode::ConfigInvalid, format!("{file}: {error}"))
        .with_details(json!({ "issues": issues }))
        .with_cause(OrreryError::foreign(error))
}

/// Before anything opens or fences the store: a workspace from before the rename to Orrery has its
/// store under the old default name, which is moved to the new one once (0.8 workspaces updating
/// straight to this release too). When it cannot be, the store is opened where it is, so `store_dir`
/// names that directory and everything after this reaches it. Not on a closed update start, which only
/// checks.
async fn adopt_store_dir(loaded: &mut LoadedConfig, update: &UpdateBootstrap, app_version: &str) -> Result<()> {
    if update.is_closed() {
        return Ok(());
    }
    let store_dir = loaded.store_dir();
    let opened = adopt_legacy_store_dir(
        &store_dir,
        AdoptLegacyStoreDirOptions {
            app_version: Some(app_version.to_owned()),
            ..Default::default()
        },
    )
    .await?;
    if opened != store_dir {
        loaded.config.store_dir = opened;
    }
    Ok(())
}

/// The nearest config upwards from `cwd`. A directory whose only config has a name from before the
/// rename to Orrery is `CONFIG_INVALID`: passing it by would start with another config, or with
/// none, and look like an empty workspace. Only a workspace the desktop app set up keeps such a name.
pub async fn find_config(cwd: &str) -> Result<Option<String>> {
    let mut dir = path::resolve(&[cwd]);
    loop {
        for name in [CONFIG_FILENAMES, LEGACY_CONFIG_FILENAMES].concat() {
            let file = path::join(&[&dir, name]);
            if !fs::stat(&file).await.is_ok_and(|stat| stat.is_file()) {
                continue;
            }
            if CONFIG_FILENAMES.contains(&name) {
                return Ok(Some(file));
            }
            // An app workspace set up on 0.8 keeps its names: its receipt and fence hold it to them.
            if holds_first_run_ownership(&dir)? && first_run_layout(&dir)?.config == file {
                return Ok(Some(file));
            }
            let current = name.find('.').map_or("", |at| &name[at..]);
            return Err(OrreryError::new(
                "CONFIG_INVALID",
                format!(
                    "{file} is named as before the rename to Orrery, which is not read since 0.10; rename it to \
                     orrery{current}, or name it with --config"
                ),
            )
            .with_details(json!({ "path": file })));
        }
        let parent = path::dirname(&dir);
        if parent == dir {
            return Ok(None);
        }
        dir = parent.to_owned();
    }
}

/// Match the initial loader when checking startup bytes too (JSON permits duplicate keys).
pub fn parse_config_file(file: &str, text: &str) -> Result<Json> {
    if file.ends_with(".json") {
        orrery_js::json::parse(text).map_err(OrreryError::foreign)
    } else {
        orrery_yaml::parse(text)
    }
}

/// The configuration as its file reads now, and nothing more: `readConfig` in
/// packages/cli/src/feedback-profile.ts. A running daemon asks, and [`load_config`] also turns the file's
/// `experimental:` features on or off for the whole process, moves an old store and enters its update
/// window: all of that waits for the daemon's next start.
pub async fn read_config(cwd: &str, config_path: Option<&str>) -> Result<FeedbackProfileConfig> {
    let file = match config_path {
        Some(file) => Some(file.to_owned()),
        None => find_config(cwd).await?,
    };
    let Some(file) = file else {
        return Ok(FeedbackProfileConfig {
            config: parse_config(&json!({})).map_err(OrreryError::foreign)?,
            config_dir: path::resolve(&[cwd]),
        });
    };
    let raw = parse_config_file(&file, &fs::read_text(&file).await?)?;
    Ok(FeedbackProfileConfig {
        config: parse_config(&raw).map_err(OrreryError::foreign)?,
        config_dir: path::dirname(&path::resolve(&[&file])).to_owned(),
    })
}

/// Orrery's own files in a config directory, as every session refuses them to its agent (C4-01).
///
/// Read-only to an agent: every config filename Orrery would load from `config_dir`, not just the one
/// there now, since an agent that could create `orrery.config.yaml` beside a project with none would
/// choose the next start's policy, and the names from before the rename too, which the app still opens
/// in a workspace set up under them; the file actually loaded; the permission sidecar under either
/// name; and the store, all of it but `work/` and `program/`, where the shipped `ai-sdlc` and `program`
/// workflows have agents write their deliverables.
///
/// Not even readable: `auth/`, where `orrery serve` keeps the local owner token; the store's two
/// private directories, which hold its encryption keys and the payloads they protect; the whole-store
/// format backups, which copy them; and the tool-call diagnostics Orrery keeps about the agent's own
/// calls (#1000).
pub fn orrery_protected_paths(config_dir: &str, store_dir: &str, config_file: Option<&str>) -> ProtectedPaths {
    let config_dir = path::resolve(&[config_dir]);
    let store_dir = path::resolve(&[&config_dir, store_dir]);
    let in_config = |name: &&str| path::join(&[&config_dir, name]);
    let in_store = |name: &str| path::join(&[&store_dir, name]);
    let mut read_only: Vec<String> = [CONFIG_FILENAMES, LEGACY_CONFIG_FILENAMES]
        .iter()
        .flat_map(|names| names.iter().map(in_config))
        .collect();
    read_only.extend(config_file.map(|file| path::resolve(&[file])));
    read_only.extend(permission_policy_paths(&config_dir));
    read_only.push(store_dir.clone());
    ProtectedPaths {
        read_only,
        no_access: vec![
            in_config(&"auth"),
            in_store("private-execution"),
            in_store("private-workflows"),
            in_store("format-backups"),
            in_store("diagnostics"),
        ],
        agent_areas: Some(vec![in_store("work"), in_store("program")]),
    }
}

/// The files the configuration names because they hold a secret, each as what reads it asks for it. A
/// workspace may be the config directory, so they can be in it, and no one is served one as a file of a
/// run (#2539). Every one is refused on every host.
///
/// What is opened by the path as it is written is given as it is written: `..` after a linked folder leads
/// somewhere else once the text is made shorter, and the path may be another system's.
pub fn configured_secret_files(config: &OrreryConfig, config_dir: &str) -> Vec<String> {
    // `ssh -i`: `~/` is the home folder, and any other relative path is from where the daemon was started.
    let key = |file: &String| match file.strip_prefix("~/") {
        Some(rest) => homedir().ok().map(|home| home + path::SEP + rest),
        None if path::is_absolute(file) => Some(file.clone()),
        None => Some(path::resolve(&[]) + path::SEP + file),
    };
    let hosts = config.hosts.iter().filter_map(|host| match host {
        HostSpec::Ssh(host) => host.identity_file.as_ref(),
        HostSpec::Local(_) => None,
    });
    let remotes = config.remotes.iter().flat_map(|remote| {
        let jump = remote.jump.as_ref().and_then(|jump| jump.identity_file.as_ref());
        remote.identity_file.iter().chain(jump)
    });
    let mut named: IndexSet<String> = hosts.chain(remotes).filter_map(key).collect();
    // What reads these resolves a relative one's text, under the config directory; `~` is a name like any other.
    let push = match config.mobile.as_ref().and_then(|mobile| mobile.push.as_ref()) {
        Some(MobilePushConfig::Relay(relay)) => Some(&relay.credential_file),
        Some(MobilePushConfig::Apns(apns)) => Some(&apns.key_file),
        Some(MobilePushConfig::None(_)) | None => None,
    };
    let credentials = config
        .remotes
        .iter()
        .filter_map(|remote| remote.credential_file.as_ref());
    named.extend(credentials.chain(push).map(|file| {
        if path::is_absolute(file) {
            file.clone()
        } else {
            path::resolve(&[config_dir, file])
        }
    }));
    // Absolute on the host the secret is bound to.
    let secrets = config.secrets.iter().flat_map(|secrets| secrets.values());
    named.extend(secrets.filter_map(|secret| match secret {
        SecretDefinition::File(secret) => Some(secret.path.clone()),
        SecretDefinition::Env(_) => None,
    }));
    named.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use orrery_testkit::{TempWorkspace, local};

    use super::*;

    fn text(path: impl AsRef<std::path::Path>) -> String {
        path.as_ref().to_string_lossy().into_owned()
    }

    #[test]
    fn finds_the_nearest_config_under_every_name() {
        local(async {
            for name in CONFIG_FILENAMES {
                let work = TempWorkspace::new();
                work.write("a/b/file", "");
                let file = text(work.write(name, ""));
                assert_eq!(find_config(&text(work.join("a/b"))).await.unwrap(), Some(file));
            }
            // What is above the temporary directory is not known, only that the search ends.
            find_config(&text(TempWorkspace::new().path())).await.unwrap();
        });
    }

    // rename-keep-start: workspaces from before the rename
    #[test]
    fn refuses_a_config_named_as_before_the_rename_unless_the_app_set_it_up() {
        local(async {
            let work = TempWorkspace::new();
            let old = text(work.write("orca.config.yml", ""));
            work.write("sub/file", "");
            for from in [text(work.path()), text(work.join("sub"))] {
                let error = find_config(&from).await.unwrap_err();
                assert_eq!(
                    error.message(),
                    format!(
                        "{old} is named as before the rename to Orrery, which is not read since 0.10; rename it to \
                         orrery.config.yml, or name it with --config"
                    )
                );
                assert_eq!(error.detail("path"), Some(&json!(old)));
            }
            let current = text(work.write("orrery.config.json", ""));
            assert_eq!(find_config(&text(work.join("sub"))).await.unwrap(), Some(current));

            let app = TempWorkspace::new();
            let config = text(app.write("orca.config.yaml", ""));
            app.write(".orca-first-run-ownership/claim", "");
            assert_eq!(find_config(&text(app.path())).await.unwrap(), Some(config));
        });
    }
    // rename-keep-end

    #[test]
    fn reads_a_config_by_its_ending() {
        assert_eq!(parse_config_file("c.yaml", "a: 1").unwrap(), json!({ "a": 1 }));
        assert_eq!(
            parse_config_file("c.json", r#"{"a":1,"a":2}"#).unwrap(),
            json!({ "a": 2 })
        );
        assert!(parse_config_file("c.json", "a: 1").is_err());
        assert!(parse_config_file("c.yml", "a: 1\na: 2").is_err());
    }

    #[test]
    fn protects_every_name_a_config_could_have() {
        // On Windows below the drive that the tests run on.
        let here = |text: &str| path::resolve(&[text]);
        let paths = orrery_protected_paths(&here("/w"), ".orrery", Some(&here("/elsewhere/c.yaml")));
        for name in [
            "/w/orrery.config.yaml",
            "/w/orca.config.json", // rename-keep: names from before the rename
            "/elsewhere/c.yaml",
            "/w/.orrery",
        ] {
            assert!(paths.read_only.contains(&here(name)), "{name}");
        }
        assert_eq!(
            paths.no_access[..2],
            ["/w/auth", "/w/.orrery/private-execution"].map(here)
        );
        assert_eq!(
            paths.agent_areas.unwrap(),
            ["/w/.orrery/work", "/w/.orrery/program"].map(here)
        );
        let outside = orrery_protected_paths(&here("/w"), &here("/store"), None);
        assert_eq!(*outside.read_only.last().unwrap(), here("/store"));
    }

    /// The files of a configuration in `/w` with an SSH host and what else is in `more`.
    fn named(identity: Option<&str>, more: &[(&str, Json)]) -> Vec<String> {
        let mut far = json!({ "id": "far", "type": "ssh", "host": "far.example" });
        if let Some(identity) = identity {
            far["identityFile"] = json!(identity);
        }
        let mut config = json!({ "version": 1, "hosts": [{ "id": "local", "type": "local" }, far] });
        for (name, value) in more {
            config[*name] = value.clone();
        }
        configured_secret_files(&parse_config(&config).unwrap(), &path::resolve(&["/w"]))
    }

    fn remote(name: &str, value: Json) -> [(&'static str, Json); 1] {
        let mut remote = json!({ "id": "r", "destination": "u@r.example" });
        remote[name] = value;
        [("remotes", json!([remote]))]
    }

    #[test]
    fn names_the_key_of_an_ssh_connection_where_ssh_looks_for_it() {
        let home = homedir().unwrap() + path::SEP + "keys/far";
        let here = path::resolve(&[]) + path::SEP + "link/../far";
        assert_eq!(named(Some("~/keys/far"), &[]), [home]);
        assert_eq!(named(Some("link/../far"), &[]), [here]);
        assert_eq!(named(Some("/keys/link/../far"), &[]), ["/keys/link/../far"]);
        assert_eq!(named(None, &remote("identityFile", json!("/keys/r"))), ["/keys/r"]);
        let jump = json!({ "destination": "u@jump.example", "identityFile": "/keys/jump" });
        assert_eq!(named(None, &remote("jump", jump)), ["/keys/jump"]);
    }

    #[test]
    fn names_a_credential_where_the_daemon_reads_it_with_no_home_folder_in_a_tilde() {
        let push = |file: &str| {
            let push = json!({ "provider": "relay", "url": "https://push.example", "credentialFile": file });
            [("mobile", json!({ "push": push }))]
        };
        for (file, expected) in [
            ("keys/r.token", path::resolve(&["/w/keys/r.token"])),
            ("/keys/link/../r.token", "/keys/link/../r.token".to_owned()),
            ("~/r.token", path::resolve(&["/w/~/r.token"])),
        ] {
            let expected = [expected];
            assert_eq!(named(None, &remote("credentialFile", json!(file))), expected);
            assert_eq!(named(None, &push(file)), expected);
        }
    }

    /// Also where these tests run on Windows.
    #[test]
    fn names_a_secrets_file_as_it_is_written() {
        let token = "/home/u/link/../token";
        for host in ["local", "far"] {
            let secret = json!({ "provider": "file", "path": token, "host": host });
            assert_eq!(named(None, &[("secrets", json!({ "t": secret }))]), [token]);
        }
        assert!(named(None, &[]).is_empty());
    }
}
