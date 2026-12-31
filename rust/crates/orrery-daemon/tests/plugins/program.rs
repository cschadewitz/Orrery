//! The daemon as a program, started by the CLI: its plugins run in a process of their own, which never
//! outlives it. And the start by a trusted launcher (`serveWithInstalledPluginRelease`), which pins the
//! plugins' release.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_testkit::past_the_first_look;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};

use crate::installation::{Installation, TELL, TINY, node, repository, with_plugins};
use crate::release;

/// The CLI of this checkout with this daemon.
fn cli(files: &Installation, script: &str) -> Command {
    let file = |path: &str| repository().join(path);
    let mut command = Command::new(node());
    command
        .arg("--import")
        .arg(file("node_modules/tsx/dist/loader.mjs"))
        .arg(file(script))
        .current_dir(files.dir())
        // Where the sources find each other. By itself tsx looks for it above the current directory.
        .env("TSX_TSCONFIG_PATH", file("tsconfig.json"))
        .env("ORRERY_DAEMON_IMPL", "rust")
        .env("ORRERY_INCUBATING", "rust-daemon")
        .env("ORRERY_DAEMON_BIN", env!("CARGO_BIN_EXE_orrery-daemon"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn serve(files: &Installation) -> Command {
    let mut command = cli(files, "packages/cli/src/main.ts");
    command.args(["serve", "--port", "0"]);
    command
}

/// A plugin that says which process it is in, and which one started that.
fn telling() -> Installation {
    let plugin = format!(
        r#"{TELL}
        export default {{ name: "test", register() {{ tell("process", [process.pid, process.ppid]); }} }};"#
    );
    let files = Installation::new(&plugin, TINY);
    write_config(&files);
    files
}

fn write_config(files: &Installation) {
    files
        .files
        .write("orrery.config.yaml", &stringify(&*files.config.borrow()));
}

fn pid(value: &Json) -> Pid {
    Pid::from_raw(value.as_i64().unwrap().try_into().unwrap()).unwrap()
}

/// A program that serves.
struct Serving {
    program: Child,
    address: String,
    token: String,
}

impl Serving {
    /// Start it, and wait for its first answer. It prints its last line just before it listens to signals,
    /// and answers nothing until it does.
    fn start(mut command: Command) -> Serving {
        let mut program = command.spawn().unwrap();
        let mut said = Vec::new();
        let mut lines = BufReader::new(program.stdout.as_mut().unwrap()).lines();
        while !said
            .last()
            .is_some_and(|line: &String| line.starts_with("authentication: "))
        {
            let Some(line) = lines.next() else {
                let mut error = String::new();
                program.stderr.take().unwrap().read_to_string(&mut error).unwrap();
                panic!("the daemon ended with {:?}: {error}", program.wait().unwrap());
            };
            said.push(line.unwrap());
        }
        let address = said[0].split("http://").nth(1).unwrap().split(' ').next();
        let token_file = said.last().unwrap().rsplit_once("token file: ").unwrap().1;
        let serving = Serving {
            address: address.unwrap().to_owned(),
            token: std::fs::read_to_string(token_file).unwrap().trim().to_owned(),
            program,
        };
        serving.request("GET", "/health", "");
        serving
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Json {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        let Serving { address, token, .. } = self;
        let length = body.len();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{answer}");
        parse(body).unwrap()
    }

    fn call(&self, method: &str, params: Json) -> Json {
        let body = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        let mut answer = past_the_first_look(|| self.request("POST", "/rpc", &stringify(&body)));
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].take()
    }

    /// Wait until a run is as `status` says.
    fn wait_for(&self, run: &str, status: &str) {
        let started = Instant::now();
        loop {
            let now = self.call("runs.get", json!({ "runId": run }))["run"]["status"].take();
            if now == json!(status) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "the run is {now}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        kill_process(Pid::from_child(&self.program), Signal::TERM).unwrap();
        assert_eq!(self.program.wait().unwrap().code(), Some(0));
    }
}

/// A test that fails leaves no daemon behind. The program passes this signal on; to kill it would not
/// reach the daemon.
impl Drop for Serving {
    fn drop(&mut self) {
        if let Ok(None) = self.program.try_wait() {
            let _ = kill_process(Pid::from_child(&self.program), Signal::TERM);
        }
    }
}

#[track_caller]
fn assert_ends(process: Pid) {
    let started = Instant::now();
    while test_kill_process(process).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(10), "still there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_plugins_process_ends_with_the_daemon_however_that_ends() {
    with_plugins(&[], async || {
        for signal in [Signal::TERM, Signal::KILL] {
            let files = telling();
            let mut serving = Serving::start(serve(&files));
            let told = files.told("process");
            assert_eq!(told.len(), 1);
            let (plugins, daemon) = (pid(&told[0][0]), pid(&told[0][1]));
            assert!(test_kill_process(plugins).is_ok());
            kill_process(daemon, signal).unwrap();
            assert_ends(plugins);
            let ended = serving.program.wait().unwrap();
            assert_eq!(ended.code() == Some(0), signal == Signal::TERM, "{ended:?}");
        }
    });
}

/// The agents of a test, none of which outlives it.
struct Agents<'a>(&'a Installation);

impl Agents<'_> {
    /// What each process of agent `name` said, and the process.
    fn said(&self, name: &str) -> Vec<(String, Pid)> {
        let told = self.0.told("agents").into_iter();
        let told = told.filter(|told| told[0] == name);
        told.map(|told| (told[1].as_str().unwrap().to_owned(), pid(&told[2])))
            .collect()
    }

    /// Wait until agent `name` has said something `count` times.
    fn heard(&self, name: &str, count: usize) -> Vec<(String, Pid)> {
        let started = Instant::now();
        loop {
            let said = self.said(name);
            if said.len() >= count {
                return said;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{name}: {said:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The one that ignores everything else, if the test failed.
impl Drop for Agents<'_> {
    fn drop(&mut self) {
        for (_, process) in self.said("stays") {
            let _ = kill_process(process, Signal::KILL);
        }
    }
}

/// A daemon that is told to stop ends the agents on a plugin's host as it does its own (#2656). One that is killed
/// ends none, but the plugins' process, which ends then too, takes those that it has started with it. In
/// TypeScript a plugin has no process of its own, and what ignores the end of its input stays
/// (docs/EXTENSIBILITY.md).
#[test]
fn the_agents_on_a_plugins_host_end_with_the_daemon_however_that_ends() {
    with_plugins(&[], async || {
        let module = json!(repository().join("packages/agents/src/index.ts").to_string_lossy());
        let plugin = format!(
            r#"import {{ LocalHost }} from {module}; {TELL}
            export default {{ name: "test", register(api) {{
              tell("daemon", process.ppid);
              api.agents.addHost(new LocalHost({{ id: "theirs", type: "local" }}));
            }} }};"#
        );
        for signal in [Signal::TERM, Signal::KILL] {
            let files = Installation::new(&plugin, TINY);
            let told = json!(files.files.join("agents").to_string_lossy());
            // Neither ends its turn, so both steps are under way when the daemon goes. Only a SIGKILL ends the
            // second one.
            let agent = |id: &str| {
                let script = format!(
                    r#"const tell = (what) =>
                      require("node:fs").appendFileSync({told}, JSON.stringify(["{id}", what, process.pid]) + "\n");
                    if ("{id}" === "stays") process.on("SIGTERM", () => tell("was told to end"));
                    else process.stdin.once("end", () => process.exit());
                    setInterval(() => {{}}, 1000);
                    const results = {{
                      initialize: {{ protocolVersion: 1, agentCapabilities: {{}} }},
                      "session/new": {{ sessionId: "s" }},
                    }};
                    const lines = require("node:readline").createInterface({{ input: process.stdin }});
                    lines.on("line", (line) => {{
                      const {{ id, method }} = JSON.parse(line);
                      if (method === "session/prompt") tell("began");
                      else if (results[method])
                        process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id, result: results[method] }}) + "\n");
                    }});"#
                );
                json!({ "id": id, "hostId": "theirs", "command": node(), "args": ["-e", script] })
            };
            files.set("agents", json!([agent("ends"), agent("stays")]));
            files.set("workflows", json!(["ends.yaml", "stays.yaml"]));
            for id in ["ends", "stays"] {
                let work = format!("{{ type: end }}\n  work: {{ type: agent, agent: {id}, prompt: Work. }}");
                let workflow = TINY
                    .replace("id: tiny", &format!("id: {id}"))
                    .replace("{ type: end }", &work)
                    .replace("to: done }", "to: work }\n  - { from: work, to: done }");
                files.files.write(&format!("{id}.yaml"), &workflow);
            }
            write_config(&files);
            let mut serving = Serving::start(serve(&files));
            let daemon = pid(&files.told("daemon")[0]);
            let agents = Agents(&files);
            let run = |id: &str| serving.call("runs.admit", json!({ "workflowId": id }))["runId"].take();
            let runs = ["ends", "stays"].map(run);
            let [(_, ends), (_, stays)] = ["ends", "stays"].map(|id| agents.heard(id, 1).remove(0));
            // Until then the daemon may not know yet that they were started.
            for run in &runs {
                serving.wait_for(run.as_str().unwrap(), "running");
            }

            kill_process(daemon, signal).unwrap();
            serving.program.wait().unwrap();
            assert_ends(ends);
            assert_ends(stays);
            let said = |id: &str| -> Vec<String> { agents.said(id).into_iter().map(|(what, _)| what).collect() };
            let stopped = signal == Signal::TERM;
            let words = &["began", "was told to end"][..if stopped { 2 } else { 1 }];
            assert_eq!(said("stays"), words);

            // The next daemon knows that the runs were left, and starts no agent for them by itself.
            let next = Serving::start(serve(&files));
            for run in &runs {
                next.wait_for(run.as_str().unwrap(), "stale");
            }
            next.stop();
            assert_eq!(said("ends"), ["began"]);
            assert_eq!(said("stays"), words);
        }
    });
}

/// The TypeScript daemon ends when nothing is under way any more, or 2 s after it stopped.
#[test]
fn a_plugin_finishes_what_it_began_when_the_daemon_is_told_to_stop() {
    with_plugins(&[], async || {
        let plugin = format!(
            r#"{TELL}
            import {{ existsSync }} from "node:fs";
            const work = setInterval(() => {{
              if (!existsSync(new URL("stopping", import.meta.url))) return;
              clearInterval(work);
              setTimeout(() => tell("finished", "it is done"), 700);
            }}, 10);
            export default {{ name: "test", register() {{}} }};"#
        );
        let files = Installation::new(&plugin, TINY);
        write_config(&files);
        let serving = Serving::start(serve(&files));
        files.files.write("stopping", "");
        std::thread::sleep(Duration::from_millis(100));
        serving.stop();
        assert_eq!(files.told("finished"), [json!("it is done")]);
    });
}

/// As Node ends once nothing is in flight, and is ended two seconds after `serve` has returned. The log stays
/// as it was when the daemon was told, however the step ends (#2597).
#[test]
fn a_running_step_has_two_seconds_to_end_once_the_daemon_is_told_to_stop() {
    with_plugins(&[], async || {
        for (takes, limits) in [(700, 400..2_000), (60_000, 2_000..3_000)] {
            let plugin = format!(
                r#"{TELL}
                export default {{ name: "test", register(api) {{
                  api.executors.register({{ type: "custom:wait", async execute() {{
                    tell("began", true);
                    await new Promise((resolve) => setTimeout(resolve, {takes}));
                    return {{ kind: "completed", result: {{ artifactIds: [] }} }};
                  }} }});
                }} }};"#
            );
            let workflow = TINY.replace("{ type: end }", "{ type: end }\n  wait: { type: 'custom:wait' }");
            let workflow = workflow.replace("to: done }", "to: wait }\n  - { from: wait, to: done }");
            let files = Installation::new(&plugin, &workflow);
            write_config(&files);
            let serving = Serving::start(serve(&files));
            // `runs.start` answers once the run has ended.
            let admission = json!({ "workflowId": "tiny", "idempotencyKey": "once" });
            let run = serving.call("runs.admit", admission)["runId"].take();
            let asked = Instant::now();
            while files.told("began").is_empty() {
                assert!(asked.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(10));
            }
            let told = Instant::now();
            serving.stop();
            let took = told.elapsed().as_millis();
            assert!(limits.contains(&took), "{takes}: {took} ms");
            let events = files
                .files
                .read(&format!(".orrery/runs/{}.jsonl", run.as_str().unwrap()));
            // The step is for the next daemon.
            let last = events.lines().last().unwrap();
            assert!(last.contains(r#""step.started""#), "{events}");
        }
    });
}

/// How a program that does not serve ends, and what it says of it.
fn refused(mut command: Command) -> (ExitStatus, String) {
    let output = command.output().unwrap();
    (output.status, String::from_utf8(output.stderr).unwrap())
}

#[test]
fn ends_a_start_that_a_plugin_fails_with_what_the_plugin_said() {
    with_plugins(&[], async || {
        let files = Installation::registering("throw new Error('the plugin cannot start');", TINY);
        write_config(&files);
        let (status, said) = refused(serve(&files));
        assert_eq!(status.code(), Some(1));
        assert!(said.contains("the plugin cannot start"), "{said}");
    });
}

/// The trusted launcher of the installed release of `files`, or of another reference.
fn launcher(files: &Installation, flags: Json, digest: Option<&str>) -> Command {
    write_config(files);
    let release = files.release.borrow().clone().unwrap();
    let reference = json!({
        "root": release.root,
        "manifestPath": release.manifest_path,
        "manifestSha256": digest.unwrap_or(&release.manifest_sha256),
    });
    let mut command = cli(files, "rust/crates/orrery-daemon/tests/plugins/program/launcher.mjs");
    command.args([files.dir(), stringify(&flags), stringify(&reference)]);
    command
}

/// The plugin of ./release.rs, which also says whether it was given an identity.
fn pinned() -> Installation {
    let source = release::SOURCE.replace(
        "const identity = api.restorationIdentity;",
        "const identity = api.restorationIdentity; tell(\"identity\", identity ?? null);",
    );
    release::installation(&format!("{TELL}{source}"))
}

#[test]
fn a_trusted_launcher_pins_the_plugins_of_the_daemon() {
    with_plugins(&[], async || {
        let files = pinned();
        let flags = json!({ "port": "0" });
        let serving = Serving::start(launcher(&files, flags.clone(), None));
        assert_eq!(files.told("identity")[0]["id"], json!("plugin"));
        serving.stop();

        let (status, said) = refused(launcher(&files, flags, Some(&"0".repeat(64))));
        assert_eq!(status.code(), Some(1));
        assert!(said.contains("identity_unverified"), "{said}");
        let open = json!({ "port": "0", "unauthenticated-loopback": true });
        let (status, said) = refused(launcher(&files, open, None));
        assert_eq!(status.code(), Some(1));
        assert!(said.contains("requires authenticated trusted composition"), "{said}");
        // Neither of them ran the plugin.
        assert_eq!(files.told("identity").len(), 1);
    });
}

/// Only the launcher's own call names a release: `orrery serve` has no way to.
#[test]
fn an_ordinary_start_has_no_release() {
    with_plugins(&[], async || {
        let files = pinned();
        let release = files.release.borrow().clone().unwrap();
        let reference = json!({
            "root": release.root,
            "manifestPath": release.manifest_path,
            "manifestSha256": release.manifest_sha256,
        });
        write_config(&files);
        files.files.write("reference", &format!("{}\n", stringify(&reference)));
        let mut command = serve(&files);
        // What a caller could try: the CLI writes this variable itself, and nobody reads that input.
        let told = json!({ "installedPluginRelease": "stdin" });
        command
            .env("ORRERY_DAEMON_HOST", stringify(&told))
            .stdin(File::open(files.files.join("reference")).unwrap());
        let serving = Serving::start(command);
        assert_eq!(files.told("identity"), [Json::Null]);
        serving.stop();
    });
}

/// As the daemon's own process does in ./release.rs, over its methods: nothing but the store is left of
/// the daemon that admitted the run.
#[test]
fn a_run_goes_on_with_its_admitted_inputs_in_the_next_pinned_daemon() {
    with_plugins(&[], async || {
        let files = pinned();
        let start = |model: &str| {
            let mut command = launcher(&files, json!({ "port": "0" }), None);
            command.env("ORRERY_RELEASE_FIXTURE_MODEL", model);
            Serving::start(command)
        };
        let admit = |daemon: &Serving| {
            let run = daemon.call("runs.start", json!({ "workflowId": "tiny" }))["runId"].take();
            let run = run.as_str().unwrap().to_owned();
            daemon.wait_for(&run, "waiting");
            run
        };
        let finish = |daemon: &Serving, run: &str| {
            let waiting = daemon.call("inputs.list", json!({ "runId": run }));
            let question = &waiting["inputs"][0]["id"];
            // Whoever goes on with a run after a restart does it with the authority they have now.
            let answer = json!({ "runId": run, "requestId": question, "optionId": "go", "resume": false });
            daemon.call("inputs.answer", answer);
            daemon.call("runs.resume", json!({ "runId": run }));
            daemon.wait_for(run, "succeeded");
            let events = daemon.call("runs.events", json!({ "runId": run }));
            stringify(&events["events"])
        };
        let first = start("admitted");
        let parked = admit(&first);
        first.stop();

        let second = start("current");
        let fresh = admit(&second);
        let said = finish(&second, &parked);
        assert!(
            said.contains(r#""model":"admitted""#) && !said.contains(r#""model":"current""#),
            "{said}"
        );
        assert!(finish(&second, &fresh).contains(r#""model":"current""#));
        second.stop();
    });
}
