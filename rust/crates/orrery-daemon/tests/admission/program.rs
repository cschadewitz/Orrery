//! `orrery-daemon serve` as a program over a workspace, and what a client asks it.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use orrery_auth::bootstrap::{AuthDirectory, open_auth_directory};
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_model::Request;
use orrery_store::file_stores;
use orrery_testkit::{TempWorkspace, local};

const PATIENCE: Duration = Duration::from_secs(20);
/// What the last daemon of a workspace wrote to standard error.
const LOG: &str = "daemon.log";

/// A daemon that ends with the test.
pub struct Daemon {
    program: Child,
    _out: BufReader<ChildStdout>,
    address: String,
    /// The token it wrote for whoever runs it; none where nobody signs in.
    pub token: Option<String>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        _ = self.program.kill();
        _ = self.program.wait();
    }
}

impl Daemon {
    pub fn start(workspace: &TempWorkspace, options: &[&str]) -> Daemon {
        let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0"])
            .args(options)
            .current_dir(workspace.path())
            .env("ORRERY_EXPERIMENTAL", "")
            .env("ORRERY_INCUBATING", "")
            .env("HOME", workspace.path())
            .env("USERPROFILE", workspace.path())
            .env("LOCALAPPDATA", workspace.path())
            .env("XDG_STATE_HOME", workspace.path())
            .stdout(Stdio::piped())
            .stderr(File::create(workspace.join(LOG)).unwrap())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(program.stdout.take().unwrap());
        let mut said = |start: &str| loop {
            let mut line = String::new();
            let read = out.read_line(&mut line).unwrap();
            assert_ne!(read, 0, "it ended before it said '{start}': {}", workspace.read(LOG));
            if line.starts_with(start) {
                return line.trim_end().to_owned();
            }
        };
        let listening = said("orrery daemon ");
        let address = listening.split("http://").nth(1).unwrap().split(' ').next().unwrap();
        let signing_in = said("authentication: ");
        let token = signing_in.split_once("token file: ");
        Daemon {
            address: address.to_owned(),
            token: token.map(|(_, file)| std::fs::read_to_string(file).unwrap().trim().to_owned()),
            program,
            _out: out,
        }
    }

    /// Ends it at once, as a crash does.
    pub fn crash(self) {}

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(&self.address).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream
    }

    /// Sends one call, and leaves its answer on the connection.
    pub fn send(&self, token: Option<&str>, method: &str, params: &Json) -> TcpStream {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        let signed = token.map_or_else(String::new, |token| format!("Authorization: Bearer {token}\r\n"));
        let mut stream = self.connect();
        write!(
            stream,
            "POST /rpc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n{signed}\
             Content-Length: {}\r\n\r\n{body}",
            self.address,
            body.len()
        )
        .unwrap();
        stream
    }

    /// The whole answer to one call with the credential `token`. Soon after its start the daemon goes through the
    /// admissions, and what comes meanwhile waits 100 ms for their list, as in the TypeScript daemon. A disk may take
    /// longer: such a call has done nothing, and is made again as a person would.
    pub fn answer(&self, token: Option<&str>, method: &str, params: &Json) -> Json {
        let begun = Instant::now();
        loop {
            let mut answer = String::new();
            self.send(token, method, params).read_to_string(&mut answer).unwrap();
            let answer = parse(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
            let error = &answer["error"];
            let held = error["details"]["path"].as_str().is_some_and(|path| {
                let path = Path::new(path);
                path.ends_with("admission-retries/catalog.lock") && error["code"] == json!("STORE_LOCK_TIMEOUT")
            });
            if !held || begun.elapsed() > PATIENCE {
                return answer;
            }
        }
    }

    /// What the owner's call gives.
    #[track_caller]
    pub fn ok(&self, method: &str, params: Json) -> Json {
        self.ok_as(self.token.as_deref(), method, params)
    }

    #[track_caller]
    pub fn ok_as(&self, token: Option<&str>, method: &str, params: Json) -> Json {
        let answer = self.answer(token, method, &params);
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].clone()
    }

    /// The code that the owner's call is refused with.
    #[track_caller]
    pub fn refused(&self, method: &str, params: Json) -> Json {
        self.refused_as(self.token.as_deref(), method, params)
    }

    #[track_caller]
    pub fn refused_as(&self, token: Option<&str>, method: &str, params: Json) -> Json {
        let answer = self.answer(token, method, &params);
        assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
        answer["error"]["code"].clone()
    }

    #[track_caller]
    pub fn hello(&self) -> Json {
        self.ok(
            "hello",
            json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } }),
        )
    }

    /// The run, once it has this status.
    #[track_caller]
    pub fn run_once(&self, run_id: &Json, status: &str) -> Json {
        eventually(|| {
            let got = self.ok("runs.get", json!({ "runId": run_id }));
            (got["run"]["status"] == json!(status)).then(|| got.clone()).ok_or(got)
        })
    }

    /// The ids of every run.
    #[track_caller]
    pub fn runs(&self) -> Vec<Json> {
        let listed = self.ok("runs.list", json!({}));
        let runs = listed["runs"].as_array().unwrap();
        runs.iter().map(|run| run["id"].clone()).collect()
    }

    /// A connection of the credential `token` to the socket, which signs in as a browser does.
    pub fn socket(&self, token: &str) -> Socket {
        let mut stream = self.connect();
        write!(
            stream,
            "GET /socket HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: h6A7t6LIWBFhpizIKH+CDA==\r\n\
             Sec-WebSocket-Protocol: orrery.v1, orrery.bearer.{token}\r\n\r\n",
            self.address
        )
        .unwrap();
        let mut input = BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(input.read_line(&mut head).unwrap(), 0, "{head}");
        }
        assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
        Socket(input)
    }
}

/// A client of the socket.
pub struct Socket(BufReader<TcpStream>);

impl Socket {
    /// The answer to one call, past the notifications before it.
    pub fn call(&mut self, id: i64, method: &str, params: &Json) -> Json {
        let text = stringify(&json!({ "kind": "request", "id": id, "method": method, "params": params }));
        let length = u16::try_from(text.len()).unwrap();
        // One text frame, masked with zeros: 126 says that its length is in the next two bytes.
        let mut frame = vec![0x81, 0x80 | 126];
        frame.extend(length.to_be_bytes());
        frame.extend([0; 4]);
        frame.extend(text.as_bytes());
        self.0.get_mut().write_all(&frame).unwrap();
        loop {
            let answer = parse(&self.text()).unwrap();
            if answer["id"] == json!(id) {
                return answer;
            }
        }
    }

    /// The next message, which comes in one frame.
    fn text(&mut self) -> String {
        let [kind, length] = self.bytes();
        assert_eq!(kind, 0x81, "one whole text frame");
        let length = match length {
            126 => u16::from_be_bytes(self.bytes()).into(),
            127 => usize::try_from(u64::from_be_bytes(self.bytes())).unwrap(),
            length => length.into(),
        };
        let mut text = vec![0; length];
        self.0.read_exact(&mut text).unwrap();
        String::from_utf8(text).unwrap()
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut bytes = [0; N];
        self.0.read_exact(&mut bytes).unwrap();
        bytes
    }
}

/// Asks until the answer is there. Only a daemon that never gets there takes the whole time.
#[track_caller]
pub fn eventually<T>(mut ask: impl FnMut() -> Result<T, Json>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match ask() {
            Ok(answer) => return answer,
            Err(still) => assert!(Instant::now() < deadline, "{still}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The workspace's credentials and who owns its runs, as another process has them.
pub fn auth(workspace: &TempWorkspace) -> AuthDirectory {
    open_auth_directory(&workspace.join("auth")).unwrap()
}

/// As `orrery auth issue` does it, while the daemon runs.
pub fn issue(workspace: &TempWorkspace, options: IssueOptions) -> Issued {
    let auth = auth(workspace);
    local(async move { auth.credentials.issue(options).await.unwrap() })
}

pub fn issue_preset(workspace: &TempWorkspace, principal: &str, preset: PresetName) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    issue(workspace, options)
}

/// As `orrery auth revoke` does it.
pub fn revoke(workspace: &TempWorkspace, credential_id: &str) {
    let auth = auth(workspace);
    assert!(local(
        async move { auth.credentials.revoke(credential_id).await.unwrap() }
    ));
}

/// The Requests in the workspace's store.
pub fn stored_requests(workspace: &TempWorkspace) -> Vec<Request> {
    let stores = file_stores(workspace.join(".orrery").to_str().unwrap(), None, None).unwrap();
    local(async move { stores.requests.list().await.unwrap() })
}
