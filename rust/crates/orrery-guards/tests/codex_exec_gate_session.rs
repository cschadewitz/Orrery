//! The opt-in route for Orrery's gate in Codex's executor path (#1026), `codexExecGate:
//! experimental`, as this step ships it: every session that asks for it is refused before the
//! agent starts, with each reason found (the layout, the host, the closed executor's standing
//! shortfalls, and that the route is not wired yet), and admission starts nothing.
//!
//! Ported from packages/cli/test/codex-exec-gate-route-1026.test.ts, but for what the config's
//! schema, the session factory, the ACP opener and remote delegation do with these answers, which is
//! tested with each of them.
#![cfg(unix)]

mod common;

use common::{Dir, json};
use orrery_base::{ErrorCode, OrreryError};
use orrery_guards::codex_exec_gate_session::*;
use orrery_guards::codex_exec_isolation::CODEX_EXEC_NOT_CLOSED;
use orrery_js::json as js;
use orrery_model::AgentSpec;
use orrery_vectors::Answer;
use serde::Deserialize;

struct World {
    _dir: Dir,
    root: String,
    config: String,
    work: String,
}

fn world() -> World {
    let dir = Dir::new();
    let root = std::fs::canonicalize(dir.path()).expect("resolved");
    let root = root.to_str().expect("text").to_owned();
    dir.mkdir("config/.orrery/work");
    dir.mkdir("work");
    World {
        config: format!("{root}/config"),
        work: format!("{root}/work"),
        root,
        _dir: dir,
    }
}

impl World {
    fn layout(&self) -> CodexExecGateLayout {
        CodexExecGateLayout {
            config_dir: self.config.clone(),
            store_dir: ".orrery".into(),
            workspace: self.work.clone(),
            ..CodexExecGateLayout::default()
        }
    }

    fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.root)
    }

    fn mkdir(&self, name: &str) -> String {
        std::fs::create_dir_all(self.at(name)).expect("made");
        self.at(name)
    }

    fn write(&self, name: &str) -> String {
        std::fs::write(self.at(name), "").expect("written");
        self.at(name)
    }

    fn link(&self, target: &str, name: &str) -> String {
        std::os::unix::fs::symlink(target, self.at(name)).expect("linked");
        self.at(name)
    }

    fn with_workspace(&self, workspace: &str) -> Vec<String> {
        codex_exec_gate_layout_problems(&CodexExecGateLayout {
            workspace: workspace.to_owned(),
            ..self.layout()
        })
    }

    fn with_config_file(&self, config_file: String) -> Vec<String> {
        codex_exec_gate_layout_problems(&CodexExecGateLayout {
            config_file: Some(config_file),
            ..self.layout()
        })
    }
}

/// A host that could hold the route, as far as the host goes.
fn good_host() -> CodexExecGateHost {
    CodexExecGateHost {
        platform: "linux".into(),
        arch: "x64".into(),
        bubblewrap: Some("/usr/bin/bwrap".into()),
        unshare: Some("/usr/bin/unshare".into()),
        system_codex_config: None,
    }
}

fn is_the(what: &str, workspace: &str) -> String {
    format!(
        "the workspace {workspace} is {what}: on this route Orrery's files have to be outside every directory the \
         agent may write. Set `workspace:` in the config to a directory outside {workspace}"
    )
}

fn inside(what: &str, path: &str, workspace: &str) -> String {
    format!("{what} {path} is inside the workspace {workspace}, which the agent may write")
}

const NONE: [&str; 0] = [];

mod what_keeps_a_layout_off_the_route {
    use super::*;

    #[test]
    fn takes_orrerys_files_apart_from_every_directory_the_agent_may_write() {
        let w = world();
        assert_eq!(codex_exec_gate_layout_problems(&w.layout()), NONE);
        let more = w.at("more");
        let problems = codex_exec_gate_layout_problems(&CodexExecGateLayout {
            additional_directories: vec![more.clone()],
            ..w.layout()
        });
        assert_eq!(
            problems,
            [format!("the additional directory {more} cannot be resolved (ENOENT)")]
        );
    }

    #[test]
    fn refuses_the_default_layout_where_the_config_directory_is_the_workspace_and_says_what_fixes_it() {
        let w = world();
        let store = format!("{}/.orrery", w.config);
        assert_eq!(
            w.with_workspace(&w.config),
            [
                is_the("Orrery's config directory", &w.config),
                inside("Orrery's store", &store, &w.config)
            ]
        );
    }

    #[test]
    fn refuses_orrerys_files_inside_a_directory_the_agent_may_write_and_the_other_way_round() {
        let w = world();
        let (config, store) = (&w.config, format!("{}/.orrery", w.config));
        let file = w.write("work/orrery.config.yaml");
        assert_eq!(
            w.with_workspace(&w.root),
            [
                inside("Orrery's config directory", config, &w.root),
                inside("Orrery's store", &store, &w.root)
            ]
        );
        // The store's own agent area is the store's, not a workspace of the agent's.
        let area = format!("{store}/work");
        assert_eq!(
            w.with_workspace(&area),
            [
                format!("the workspace {area} is inside Orrery's config directory {config}"),
                format!("the workspace {area} is inside Orrery's store {store}"),
            ]
        );
        // A store put elsewhere, and a config file loaded from elsewhere, are kept apart the same way.
        let elsewhere = codex_exec_gate_layout_problems(&CodexExecGateLayout {
            store_dir: w.at("work/store"),
            ..w.layout()
        });
        let gone = format!("Orrery's store {}/store cannot be resolved (ENOENT)", w.work);
        assert_eq!(elsewhere, [gone]);
        let loaded = is_the("the directory of the config file Orrery loaded", &w.work);
        assert_eq!(w.with_config_file(file), [loaded]);
    }

    #[test]
    fn compares_the_paths_links_lead_to_not_the_names() {
        let w = world();
        let link = w.link(&w.config, "looks-apart");
        assert_eq!(w.with_workspace(&link), w.with_workspace(&w.config));
        assert_eq!(w.with_workspace(&link).len(), 2);
    }
}

mod a_config_file_and_its_link_and_containment_by_component {
    use super::*;

    #[test]
    fn refuses_a_config_file_named_apart_that_is_a_link_into_a_directory_the_agent_may_write() {
        let w = world();
        w.mkdir("apart");
        let file = w.write("work/orrery.config.yaml");
        let link = w.link(&file, "apart/orrery.config.yaml");
        let leads = is_the("the directory the config file Orrery loaded leads to", &w.work);
        assert_eq!(w.with_config_file(link), [leads]);
    }

    #[test]
    fn refuses_a_config_file_whose_directory_is_a_link_into_a_directory_the_agent_may_write() {
        let w = world();
        let conf = w.mkdir("work/conf");
        w.write("work/conf/orrery.config.yaml");
        w.link(&conf, "conf");
        let what = "the directory of the config file Orrery loaded";
        let problems = w.with_config_file(w.at("conf/orrery.config.yaml"));
        assert_eq!(problems, [inside(what, &conf, &w.work)]);
    }

    #[test]
    fn takes_a_config_file_apart_and_a_link_to_one_apart_as_apart() {
        let w = world();
        w.mkdir("apart");
        w.mkdir("elsewhere");
        let file = w.write("elsewhere/orrery.config.yaml");
        let link = w.link(&file, "apart/orrery.config.yaml");
        assert_eq!(w.with_config_file(file), NONE);
        assert_eq!(w.with_config_file(link), NONE);
    }

    #[test]
    fn refuses_a_config_file_that_does_not_resolve_since_what_it_names_is_not_known() {
        let w = world();
        let gone = format!("{}/gone.yaml", w.config);
        let why = format!("the config file Orrery loaded {gone} cannot be resolved (ENOENT)");
        assert_eq!(w.with_config_file(gone), [why]);
    }

    #[test]
    fn compares_by_path_component_not_by_the_start_of_a_name() {
        // `work2` is not inside `work`; a directory named `..x` is a name, not a step up.
        let w = world();
        let (work2, dots) = (w.mkdir("work2"), w.mkdir("..x"));
        let problems = |config_dir: &str, workspace: &str| {
            codex_exec_gate_layout_problems(&CodexExecGateLayout {
                config_dir: config_dir.to_owned(),
                workspace: workspace.to_owned(),
                ..w.layout()
            })
        };
        let gone = format!("Orrery's store {work2}/.orrery cannot be resolved (ENOENT)");
        assert_eq!(problems(&work2, &w.work), [gone]);
        w.mkdir("work2/.orrery");
        assert_eq!(problems(&work2, &w.work), NONE);
        // A store in `..x` under the workspace's parent is inside that parent, and not inside `work`.
        let store = w.mkdir("..x/.orrery");
        assert_eq!(
            problems(&dots, &w.root),
            [
                inside("Orrery's config directory", &dots, &w.root),
                inside("Orrery's store", &store, &w.root)
            ]
        );
        assert_eq!(problems(&dots, &w.work), NONE);
    }
}

#[test]
fn names_each_reason_that_keeps_a_host_off_the_route_as_typescript_does() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Given {
        platform: String,
        arch: String,
        bubblewrap: Option<String>,
        unshare: Option<String>,
        system_codex_config: Option<Vec<String>>,
    }
    orrery_vectors::load("guards/host-probes.gate").check(|case| {
        let given: Given = case.input();
        Answer::json(&codex_exec_gate_host_problems(&CodexExecGateHost {
            platform: given.platform,
            arch: given.arch,
            bubblewrap: given.bubblewrap,
            unshare: given.unshare,
            system_codex_config: given.system_codex_config,
        }))
    });
}

mod admission {
    use super::*;

    const NOT_WIRED: &str = "Orrery does not start Codex on this route yet (#1026)";

    /// What a refusal says, reason by reason.
    fn reasons(refused: &OrreryError) -> Vec<String> {
        assert_eq!(*refused.code(), ErrorCode::NotSupported);
        assert_eq!(refused.detail("agentId"), Some(&json!("codex")));
        js::from_value(refused.detail("reasons").expect("reasons").clone()).expect("texts")
    }

    fn standing() -> Vec<String> {
        let standing = CODEX_EXEC_NOT_CLOSED.iter().chain([&NOT_WIRED]);
        standing.map(|reason| (*reason).to_owned()).collect()
    }

    #[test]
    fn refuses_with_the_closed_executors_standing_shortfalls_and_that_the_route_is_not_wired_when_all_else_holds() {
        let refused = admit_codex_exec_gate_session("codex", &world().layout(), Some(&good_host()));
        assert_eq!(reasons(&refused), standing());
    }

    #[test]
    fn names_the_layouts_and_the_hosts_reasons_first_then_the_same_standing_ones() {
        let w = world();
        let layout = CodexExecGateLayout {
            workspace: w.config.clone(),
            ..w.layout()
        };
        let host = CodexExecGateHost {
            system_codex_config: Some(vec!["config.toml".into()]),
            ..good_host()
        };
        let reasons = reasons(&admit_codex_exec_gate_session("codex", &layout, Some(&host)));
        assert!(reasons[0].contains("is Orrery's config directory"));
        assert!(reasons[1].contains("is inside the workspace"));
        assert!(reasons[2].contains("/etc/codex holds host-wide Codex configuration (config.toml)"));
        assert_eq!(reasons[3..], standing());
    }

    #[test]
    fn says_every_reason_in_its_message_numbered_and_that_nothing_falls_back() {
        let refused = admit_codex_exec_gate_session("codex", &world().layout(), Some(&good_host()));
        let shape = orrery_js::regexp!(
            r"^agent codex has codexExecGate: experimental, and Orrery refuses the session: \(1\) .*named pipe.*\(4\) Orrery does not start Codex on this route yet \(#1026\)\. Nothing falls back to running Codex without the gate; remove codexExecGate to run the agent without it\.$"
        );
        assert!(shape.test(refused.message()), "{refused}");
    }

    #[test]
    fn reads_the_host_as_it_is_when_not_given_one() {
        let found = reasons(&admit_codex_exec_gate_session("codex", &world().layout(), None));
        let host = codex_exec_gate_host_problems(&codex_exec_gate_host());
        assert_eq!(found, [host, standing()].concat());
    }
}

#[test]
fn an_agent_that_asks_for_the_route_is_refused_wherever_orrery_would_start_it_without() {
    let agent = |gate: Option<&str>| -> AgentSpec {
        let mut agent = json!({
            "id": "codex", "type": "acp", "command": "codex-acp", "args": [], "env": {}, "hostId": "local", "roles": [],
            "permissions": { "default": "ask", "rules": [] }, "mcpServers": [], "sessionMode": "per-step",
            "turnTimeoutMs": 1, "cancelGraceMs": 1,
        });
        if let Some(gate) = gate {
            agent["codexExecGate"] = json!(gate);
        }
        js::from_value(agent).expect("an agent")
    };
    for unasked in [agent(None), agent(Some("off"))] {
        assert!(!codex_exec_gate_requested(&unasked));
        for at in [GatelessStart::Launch, GatelessStart::RemoteDelegation] {
            assert!(codex_exec_gate_refused(&unasked, at).is_none());
        }
    }
    let asked = agent(Some("experimental"));
    assert!(codex_exec_gate_requested(&asked));
    let launch = codex_exec_gate_refused(&asked, GatelessStart::Launch).expect("refused");
    assert_eq!(
        launch.message(),
        "agent codex has codexExecGate: experimental, but Orrery does not launch Codex on this route yet (#1026); the \
         session factory names every reason. Orrery refuses the session rather than run Codex without its gate; \
         remove codexExecGate to run the agent without it."
    );
    let remote = codex_exec_gate_refused(&asked, GatelessStart::RemoteDelegation).expect("refused");
    assert!(
        remote
            .message()
            .contains("codexExecGate: experimental, but it is an orrery-daemon agent, and the gate")
    );
    for refused in [launch, remote] {
        assert_eq!(*refused.code(), ErrorCode::NotSupported);
        assert_eq!(refused.detail("agentId"), Some(&json!("codex")));
    }
}
