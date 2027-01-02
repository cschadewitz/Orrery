//! A run with an agent step that a plugin takes part in: the agent, a real ACP process, is on the plugin's
//! host, its permission requests go to the plugin's port, and the plugin's gates are asked about its
//! prompts and the end of its step.

use std::time::Duration;

use orrery_base::json;
use orrery_contracts::agents::host::{ProcessExit, Signal, SpawnAgentOptions};
use orrery_js::json::stringify;
use orrery_model::{AgentDriver, AgentSpec};
use orrery_testkit::until;
use tokio::io::AsyncReadExt as _;

use crate::installation::{Installation, TELL, admit, events, node, repository, run, with_plugins};

const WORKFLOW: &str = "id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: scripted
    prompt: Write the note.
    produces: [{ kind: note, path: note.md }]
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
";

/// Its host starts agents as the daemon's own does. It asks for one more turn after the first.
const PLUGIN: &str = r#"
class Theirs extends LocalHost {
  async spawnAgent(agent, options) {
    const handle = await super.spawnAgent(agent, options);
    tell("spawned", { agent: agent.id, pid: handle.pid });
    void handle.exited.then(() => tell("exited", handle.pid));
    return handle;
  }
}
let ends = 0;
const answers = {
  "prompt.pre": () => ({ context: "Mind the freeze." }),
  "step.completing": () => (++ends === 1 ? { decision: "retry", reason: "Say who wrote it." } : undefined),
};
export default {
  name: "test",
  register(api) {
    api.agents.addHost(new Theirs({ id: "theirs", type: "local" }));
    api.setHumanInput({
      async ask({ kind, question, options }) {
        tell("asked", { kind, question, options: options.map(({ id }) => id) });
        return "allow";
      },
    });
    for (const [name, answer] of Object.entries(answers))
      api.lifecycle.gate(name, (event) => (tell("gates", event), answer()), { id: name.replace(".", "-") });
    try {
      api.lifecycle.gate("tool.pre", () => ({ decision: "deny" }));
    } catch (error) {
      tell("refused", error.message);
    }
  },
};
"#;

/// An installation whose one agent is the TypeScript's scripted agent, on the plugin's host.
fn installation() -> Installation {
    let file = |path: &str| repository().join(path).to_string_lossy().into_owned();
    let import = format!(
        "import {{ LocalHost }} from {};",
        json!(file("packages/agents/src/index.ts"))
    );
    let files = Installation::new(&format!("{import}{TELL}{PLUGIN}"), WORKFLOW);
    let note = |body: &str| json!({ "askPermission": true, "body": body });
    let playbook = json!({ "kinds": { "note": [note("one"), note("two")] } });
    let args = [
        "--import".to_owned(),
        file("node_modules/tsx/dist/loader.mjs"),
        file("packages/testing/src/scripted-agent/main.ts"),
        "--log".to_owned(),
        files.files.join("prompts").to_string_lossy().into_owned(),
    ];
    let agent = json!({
        "id": "scripted",
        "hostId": "theirs",
        "command": node(),
        "args": args,
        "env": { "ORRERY_PLAYBOOK_JSON": stringify(&playbook), "TSX_TSCONFIG_PATH": file("tsconfig.json") },
        "permissions": { "default": "ask" },
    });
    files.set("agents", json!([agent]));
    files
}

#[test]
fn a_plugins_host_port_and_gates_serve_the_agent_of_a_run() {
    with_plugins(&["hooks"], async || {
        let files = installation();
        let app = files.boot().await;
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "completed");

        // One process of the plugin's host had both turns, and ended with the step.
        let spawned = files.told("spawned");
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0]["agent"], "scripted");
        until(|| files.told("exited") == [spawned[0]["pid"].clone()]).await;

        // The plugin's port allowed the write of each turn.
        let asked = files.told("asked");
        assert_eq!(asked.len(), 2);
        for asked in &asked {
            assert_eq!(asked["kind"], "permission");
            assert_eq!(asked["options"], json!(["allow", "deny"]));
            let question = asked["question"].as_str().unwrap();
            assert!(
                question.starts_with("Write ") && question.ends_with("/note.md"),
                "{question}"
            );
        }
        let log = events(&app, &id).await;
        let decided = log.iter().filter(|event| event["type"] == "agent.permission");
        let decided = Vec::from_iter(decided.map(|event| &event["payload"]["decision"]));
        assert_eq!(decided, ["ask:allow_once", "ask:allow_once"]);

        // A tool call is decided with the owner's configured hooks only, and the plugin was told so.
        let refused = "a plugin's gate is not asked at tool.pre: configure a hook there (docs/hooks.md)";
        assert_eq!(files.told("refused"), [json!(refused)]);
        let gates = files.told("gates");
        assert!(gates.iter().all(|event| event["runId"] == json!(id)));
        let gates = Vec::from_iter(gates.iter().map(|event| &event["name"]));
        assert_eq!(
            gates,
            ["prompt.pre", "step.completing", "prompt.pre", "step.completing"]
        );

        // What the gates said reached the agent, and not the run's log.
        let prompts = files.told("prompts");
        let prompts = Vec::from_iter(prompts.iter().map(|prompt| prompt["text"].as_str().unwrap()));
        let [first, second] = prompts[..] else {
            panic!("{} prompts", prompts.len())
        };
        assert!(first.contains("Mind the freeze.") && second.contains("Mind the freeze."));
        assert!(!first.contains("Say who wrote it.") && second.contains("Say who wrote it."));
        let log = stringify(&json!(log));
        assert!(
            !log.contains("Mind the freeze.") && !log.contains("Say who wrote it."),
            "{log}"
        );
        app.close().await;
    });
}

/// How many lines of 64 KiB the talking agent has: 16 MiB.
const LINES: usize = 256;

/// An agent whose driver reads its output as it is: an ACP stream keeps what nobody has asked for yet, in the
/// TypeScript daemon too. What the agent can say before the daemon reads any of it is little.
#[test]
fn an_agent_on_a_plugins_host_waits_for_a_slow_reader_and_nothing_is_lost() {
    with_plugins(&[], async || {
        let module = json!(repository().join("packages/agents/src/index.ts").to_string_lossy());
        let plugin = format!(
            r#"import {{ LocalHost }} from {module};
            export default {{ name: "test", register(api) {{
              api.agents.addHost(new LocalHost({{ id: "theirs", type: "local" }}));
            }} }};"#
        );
        let files = Installation::new(&plugin, WORKFLOW);
        files.set("agents", json!([{ "id": "scripted", "command": "unused" }]));
        let app = files.boot().await;
        let host = app.orchestrator.agents.host("theirs").unwrap();
        let said = json!(files.files.join("said").to_string_lossy());
        let script = format!(
            r#"const say = (n) => {{
              if (n === {LINES}) return;
              process.stdout.write(String(n).padEnd(65535, ".") + "\n", () => {{
                require("node:fs").appendFileSync({said}, "1\n");
                say(n + 1);
              }});
            }};
            say(0);"#
        );
        let expected: String = (0..LINES).map(|n| format!("{n:.<65535}\n")).collect();
        let mut talking = AgentSpec::new("talking".to_owned(), Default::default());
        talking.command = node();
        talking.args = vec!["-e".to_owned(), script];
        talking.driver = Some(AgentDriver::CodexAppServer);
        let here = || SpawnAgentOptions {
            cwd: files.dir(),
            ..SpawnAgentOptions::default()
        };

        let agent = host.spawn_agent(&talking, here()).await.unwrap();
        let mut stdio = agent.stdio().unwrap().unwrap();
        let mut waiting = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = files.told("said").len();
            if now > 0 && now == waiting {
                break;
            }
            waiting = now;
        }
        // A window between the two processes, and what the pipes and Node's own streams hold.
        assert!(waiting < 32, "{waiting} lines are on the way");
        assert!(host.fs().exists(&files.dir()).await.unwrap());
        let mut read = String::new();
        stdio.stdout.read_to_string(&mut read).await.unwrap();
        assert!(read == expected, "{} bytes came", read.len());
        assert_eq!(agent.exited().await.unwrap(), ProcessExit::code(0));

        // One that is killed while it waits ends, whether or not anybody reads on.
        for reads_on in [true, false] {
            let agent = host.spawn_agent(&talking, here()).await.unwrap();
            let mut stdio = agent.stdio().unwrap().unwrap();
            stdio.stdout.read_exact(&mut [0; 1]).await.unwrap();
            agent.kill(Signal::KILL).unwrap();
            assert_eq!(agent.exited().await.unwrap().signal, Some(Signal::KILL));
            if reads_on {
                let mut rest = String::new();
                stdio.stdout.read_to_string(&mut rest).await.unwrap();
                assert!(!rest.is_empty() && expected[1..].starts_with(&rest));
            }
        }
        app.close().await;
    });
}
