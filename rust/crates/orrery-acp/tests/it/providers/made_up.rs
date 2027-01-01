//! The guards for Cline, Copilot CLI and OpenCode against the TypeScript's, on launches, settings, questions
//! and prompts that nobody would write: rust/vectors/acp/guards.rec.mjs makes them up.

#[cfg(unix)]
use orrery_acp::providers::{
    cline::cline_file_problems,
    copilot_cli::copilot_home_problems,
    open_code::{open_code_path_custody_problems, open_code_profile_dir_problems},
};
use std::collections::HashSet;
#[cfg(unix)]
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

use indexmap::IndexMap;
use orrery_acp::providers::cline::{
    ClineLaunchEnv, cline_bounded_option_id, cline_config_dir, cline_granting_option, cline_profile_problems,
    cline_refusal, is_cline_agent, normalize_cline_call,
};
use orrery_acp::providers::copilot_cli::{
    CopilotLaunch, bounded_option_id, copilot_cli_profile_problems, granting_option, is_copilot_cli_agent,
    parse_copilot_cli_version, starts_with_slash_command,
};
use orrery_acp::providers::open_code::{
    OpenCodeLaunch, is_open_code_agent, open_code_bounded_answer, open_code_config_problems, open_code_policy_problems,
    open_code_profile_problems, open_code_slash_command,
};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::model::{AgentSpec, EnvValue};
use orrery_contracts::agents::{ConfigOptionValue, PromptInput};
use orrery_js::json::{parse, stringify};
#[cfg(unix)]
use orrery_testkit::TempWorkspace;
use orrery_vectors::{Answer, Oracle};
use serde_json::{Value, json};

use crate::common::{agent, json_of, typed};

const GROUPS: [&str; 6] = ["opencode", "opencode-config", "copilot", "cline", "ask", "said"];

/// A launch as the recorder writes it: `fromSecrets` is null where the names are those that the agent's own
/// environment refers to a secret for.
struct Launch {
    agent: AgentSpec,
    ambient: IndexMap<String, String>,
    local: bool,
    from_secrets: Option<HashSet<String>>,
}

impl Launch {
    fn of(input: &Value) -> Self {
        Launch {
            agent: agent(input["agent"].clone()),
            ambient: typed(input["ambient"].clone()),
            local: input["host"] == "local",
            from_secrets: typed(input["fromSecrets"].clone()),
        }
    }

    fn secrets(&self) -> HashSet<String> {
        let refers =
            |(name, value): (&String, &EnvValue)| matches!(value, EnvValue::SecretRef(_)).then(|| name.clone());
        let referred = || self.agent.env.iter().filter_map(refers).collect();
        self.from_secrets.clone().unwrap_or_else(referred)
    }
}

/// Makes `path`, a directory that everybody may read, and those above it up to `root`. What is there stays.
#[cfg(unix)]
fn directories(root: &Path, path: &Path) {
    if path == root {
        return;
    }
    directories(root, path.parent().unwrap());
    if fs::create_dir(path).is_ok() {
        fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    }
}

/// Whether `path` or a directory above it, up to `root`, is a link.
#[cfg(unix)]
fn through_link(root: &Path, path: &Path) -> bool {
    path != root && (through_link(root, path.parent().unwrap()) || path.is_symlink())
}

/// Puts the entries of a made-up disk under `root`, one after another. What cannot be made is left out, in both
/// languages, because a file is where its directory should be. So is what would be made through a link of an earlier
/// entry: that one may lead out of `root`, to /etc/hosts for example.
#[cfg(unix)]
fn place(root: &Path, entries: &[Value]) {
    for entry in entries {
        let at = root.join(entry["path"].as_str().unwrap());
        let text = entry["text"].as_str().unwrap();
        if through_link(root, &at) {
            continue;
        }
        directories(root, at.parent().unwrap());
        let made = match entry["kind"].as_str().unwrap() {
            "link" => {
                let _ = symlink(text.replacen("<dir>", root.to_str().unwrap(), 1), &at);
                continue;
            }
            "directory" => {
                directories(root, &at);
                at.exists()
            }
            _ => fs::write(&at, text).is_ok(),
        };
        if made {
            let mode = u32::try_from(entry["mode"].as_u64().unwrap()).unwrap();
            fs::set_permissions(&at, Permissions::from_mode(mode)).unwrap();
        }
    }
}

/// What is wrong with the profiles that are found on the disk.
#[cfg(unix)]
async fn disk(input: &Value) -> Value {
    let workspace = TempWorkspace::new();
    let root = workspace.path().to_str().unwrap();
    place(workspace.path(), input["entries"].as_array().unwrap());
    let real = |path: &Value| path.as_str().unwrap().replacen("<dir>", root, 1);
    let said = |problems: Vec<String>| -> Vec<String> {
        problems.iter().map(|problem| problem.replace(root, "<dir>")).collect()
    };
    let opencode = IndexMap::from([
        ("XDG_CONFIG_HOME".to_owned(), real(&input["opencode"]["config"])),
        ("HOME".to_owned(), real(&input["opencode"]["home"])),
    ]);
    let at = &input["cline"];
    // Some are in the order in which the disk lists the files.
    let mut cline = said(cline_file_problems(
        &real(&at["config"]),
        &real(&at["cwd"]),
        &real(&at["home"]),
    ));
    cline.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    json!({
        "copilot": said(copilot_home_problems(&real(&input["copilot"])).await),
        "opencode": said(open_code_profile_dir_problems(&opencode).await),
        "custody": said(open_code_path_custody_problems(&real(&input["custody"]), "HOME").await),
        "cline": cline,
    })
}

fn answer(group: &str, input: &Value) -> Value {
    match group {
        "opencode" => {
            let launch = Launch::of(input);
            json!({
                "is": is_open_code_agent(&launch.agent),
                "problems": open_code_profile_problems(&OpenCodeLaunch {
                    agent: &launch.agent,
                    ambient: &launch.ambient,
                    local: launch.local,
                    platform: input["platform"].as_str().unwrap(),
                    arch: input["arch"].as_str().unwrap(),
                    from_secrets: &launch.secrets(),
                }),
                "policy": open_code_policy_problems(&launch.agent),
            })
        }
        "opencode-config" => json!(open_code_config_problems(&input["config"], input["layer"].as_str())),
        "copilot" => {
            let launch = Launch::of(input);
            let problems = copilot_cli_profile_problems(&CopilotLaunch {
                agent: &launch.agent,
                ambient: &launch.ambient,
                local: launch.local,
                session_env: &typed(input["session"].clone()),
                from_secrets: &launch.secrets(),
            });
            // A path that is not absolute is resolved from where the process runs.
            let here = format!("{}/", std::env::current_dir().unwrap().display());
            let anywhere = |problem: &String| problem.replacen(&here, "<here>/", 1);
            json!({
                "is": is_copilot_cli_agent(&launch.agent),
                "problems": problems.iter().map(anywhere).collect::<Vec<_>>(),
            })
        }
        "cline" => {
            let launch = Launch::of(input);
            let env = match &launch.from_secrets {
                None => ClineLaunchEnv::of_agent(&launch.agent, launch.ambient.clone()),
                Some(from_secrets) => ClineLaunchEnv {
                    values: launch.ambient.clone(),
                    from_secrets: from_secrets.clone(),
                },
            };
            json!({
                "is": is_cline_agent(&launch.agent),
                "configDir": cline_config_dir(&launch.agent),
                "problems": cline_profile_problems(&launch.agent, &env, launch.local),
            })
        }
        "ask" => {
            let request: RequestPermissionRequest = typed(input["request"].clone());
            let chosen = input["chosen"].as_str();
            let options = input["request"]["options"].as_array().unwrap();
            let refusal = cline_refusal(request.tool_call.title(), options);
            json!({
                "refusal": refusal.as_ref().map(json_of),
                "call": json_of(&normalize_cline_call(request.tool_call.clone(), "/work/here")),
                "cline": cline_bounded_option_id(&request, chosen),
                "copilot": bounded_option_id(&request, chosen),
                "opencode": open_code_bounded_answer(&request, chosen),
            })
        }
        "said" => {
            let prompt = match &input["prompt"] {
                Value::String(text) => PromptInput::Text(text.clone()),
                blocks => PromptInput::Blocks(typed(blocks.clone())),
            };
            let value = match &input["value"] {
                Value::Bool(on) => ConfigOptionValue::Switch(*on),
                choice => ConfigOptionValue::Choice(choice.as_str().unwrap().to_owned()),
            };
            let option = input["option"].as_str().unwrap();
            json!({
                "copilotCommand": starts_with_slash_command(&prompt),
                "opencodeCommand": open_code_slash_command(&prompt),
                "copilotGrants": granting_option(option, &value),
                "clineGrants": cline_granting_option(option, &value),
                "version": parse_copilot_cli_version(input["version"].as_str().unwrap()),
            })
        }
        other => panic!("no group {other}"),
    }
}

#[test]
fn a_made_up_case_is_answered_as_the_typescript_does() {
    if !orrery_vectors::recorded_here("acp/guards") {
        return;
    }
    for group in GROUPS {
        orrery_vectors::load(&format!("acp/guards.{group}"))
            .check(|case| Answer::Output(stringify(&answer(group, &parse(&case.input).unwrap()))));
    }
}

/// Where files have modes and links are made as Node makes them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_made_up_disk_is_judged_as_the_typescript_does() {
    if !orrery_vectors::recorded_here("acp/guards") {
        return;
    }
    let runtime = tokio::runtime::Handle::current();
    tokio::task::block_in_place(|| {
        // A disk of macOS takes no name with U+FFFF, so what is said of such a file is not said there.
        let any_name = fs::write(TempWorkspace::new().path().join("\u{ffff}"), "").is_ok();
        orrery_vectors::load("acp/guards.disk").check(|case| match &case.answer {
            Answer::Output(recorded) if !any_name && recorded.contains('\u{ffff}') => case.answer.clone(),
            _ => Answer::Output(stringify(&runtime.block_on(disk(&parse(&case.input).unwrap())))),
        });
    });
}

/// Many more, asked of the TypeScript while the test runs (`ORRERY_ORACLE=1`).
#[test]
fn thousands_of_made_up_cases_are_answered_as_the_typescript_does() {
    let Some(mut oracle) = Oracle::start("acp/guards") else {
        return;
    };
    for group in GROUPS {
        ask_thousands(&mut oracle, group, |input| answer(group, input));
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn thousands_of_made_up_disks_are_judged_as_the_typescript_does() {
    let runtime = tokio::runtime::Handle::current();
    tokio::task::block_in_place(|| {
        if let Some(mut oracle) = Oracle::start("acp/guards") {
            ask_thousands(&mut oracle, "disk", |input| runtime.block_on(disk(input)));
        }
    });
}

fn ask_thousands(oracle: &mut Oracle, group: &str, answer: impl Fn(&Value) -> Value) {
    for seed in 0..3_000 {
        let Answer::Output(told) = oracle.ask("seeded", &json!({ "name": group, "seed": seed }).to_string()) else {
            panic!("no answer for {group} {seed}");
        };
        let mut told = parse(&told).unwrap();
        let (input, theirs) = (told["input"].take(), told["answer"].take());
        assert_eq!(
            stringify(&answer(&input)),
            stringify(&theirs),
            "{group} {seed}: {}",
            stringify(&input)
        );
    }
}
