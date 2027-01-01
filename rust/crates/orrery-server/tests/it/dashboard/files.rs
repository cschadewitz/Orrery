//! The files of a run on the dashboard (#2547, protocol 2.197): `dashboard.files` and
//! `GET /dashboard/api/files/<file>` over real sockets. Who gets the bytes, what a file is allowed to be
//! in a browser, ranges, what ends a download that is under way, and that with either flag off neither
//! the method nor the address exists. Synthetic values only. From
//! packages/daemon/test/dashboard-files-2547.test.ts.
//!
//! What each of the three listeners refuses is in orrery-dashboard's `file_route_test.rs`, where a request
//! names its own peer. A hub's list of a member's files is in `fleet_browser.rs`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use http::Method;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::principal::PresetName;
use orrery_base::{ErrorCode, Json, OrreryError, iso_from_ms, json, system_clock};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_dashboard::dashboard::file_route::{FILE_CSP, OPEN_FILES_PER_SESSION};
use orrery_dashboard::dashboard::files::{DESCRIBED_MAX_BYTES, file_of_token, file_token};
use orrery_dashboard::dashboard::options::DashboardListener::{self, Main};
use orrery_dashboard::dashboard::options::DashboardOptions;
use orrery_engine::dry_run::{DryRunRequest, start_dry_run};
use orrery_js::buffer::to_base64url;
use orrery_js::json::{from_value, parse, stringify};
use orrery_model::features::only_features;
use orrery_protocol::{
    ArtifactFileRef, DASHBOARD_FILES_PATH, DashboardPacketKind, FILE_PIECE_MAX_BYTES, FileRef, MediaFileRef,
    PROJECTION_MAX_PAGE_SIZE, PROTOCOL_VERSION,
};
use orrery_server::TailnetIngressOptions;
use orrery_store::memory_stores;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpStream;

use super::ask::{Ask, BOTH, INGRESS_ORIGIN, LINUX, cookie_of, private_dir};
use super::fleet_fixture::packet;
use crate::dashboard::{RPC, SESSION, WORKSPACE, dashboard_on};
use crate::files::{Artifacts, Bodies, PNG, noise, picture, protect};
use crate::security_harness::{ChangeOptions, Extra, Harness, gated, harness_with, rewrite_credential};
use crate::support::{Answered, request, run};

const SECRET: &str = "hunter2-synthetic-value";
const WEBM: &[u8] = b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm";
const PIECE: usize = FILE_PIECE_MAX_BYTES as usize;

/// A daemon with its dashboard on both listeners that a test can reach as a browser.
struct Site {
    h: Harness,
    bodies: Bodies,
    /// How many files were put.
    count: Cell<i64>,
    dir: TempDir,
}

impl Site {
    async fn new() -> Self {
        Site::with(&["daemon-dashboard", "remote-files"]).await
    }

    async fn with(features: &[&str]) -> Self {
        let _flags = only_features(features);
        let dir = private_dir();
        let bodies = Bodies::default();
        let mut stores = memory_stores(None);
        stores.artifacts = Rc::new(Artifacts {
            own: stores.artifacts.clone(),
            bodies: bodies.clone(),
        });
        let credentials = CredentialStore::with(Some(dir.path().join("credentials.json")), system_clock());
        let socket = dir.path().join("ingress.sock").to_str().unwrap().to_owned();
        let carries = features.contains(&"daemon-dashboard");
        let options: ChangeOptions = Box::new(move |_, _, options| {
            options.sources.identity = Some(create_daemon_identity(WORKSPACE));
            if carries {
                options.dashboard = Some(DashboardOptions {
                    ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
                    ..dashboard_on(listeners())
                });
                options.tailnet_ingress = LINUX.then_some(TailnetIngressOptions {
                    socket_path: socket,
                    app_capability: None,
                });
            }
        });
        let extra = Extra {
            stores: Some(stores),
            credentials: Some(credentials.unwrap()),
            revalidate_ms: Some(50),
            options: Some(options),
            ..Extra::default()
        };
        Site {
            h: harness_with(extra).await,
            bodies,
            count: Cell::default(),
            dir,
        }
    }

    fn credentials_file(&self) -> PathBuf {
        self.dir.path().join("credentials.json")
    }

    /// The cookie of a session on `to` with the credential `token`.
    async fn sign_in_on(&self, to: DashboardListener, token: &str) -> String {
        let answer = Ask::sign_in(&self.h.daemon, to, token).send(&self.h.daemon).await;
        assert_eq!(answer.status, 200, "{to}");
        cookie_of(&answer)
    }

    async fn sign_in(&self, token: &str) -> String {
        self.sign_in_on(Main, token).await
    }

    async fn viewer(&self) -> String {
        self.sign_in(&self.h.tokens.viewer).await
    }

    /// A credential of its own, for a test that takes something from it.
    async fn someone(&self) -> Issued {
        let options = IssueOptions {
            principal: "someone".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        self.h.credentials.issue(options).await.unwrap()
    }

    async fn sign_out(&self, cookie: &str) {
        let ask = Ask::page(&self.h.daemon, Main, Method::DELETE, SESSION).with("cookie", cookie);
        ask.send(&self.h.daemon).await;
    }

    async fn rpc(&self, cookie: &str, method: &str, params: Json) -> Json {
        let ask = Ask::page(&self.h.daemon, Main, Method::POST, RPC)
            .with("cookie", cookie)
            .body(&stringify(&request(1, method, params)));
        ask.send(&self.h.daemon).await.json()
    }

    /// The bytes behind `file`, as an `<img>` of the page asks for them.
    async fn get(&self, cookie: &str, file: &str) -> Answered {
        self.get_with(cookie, file, &[]).await
    }

    async fn get_with(&self, cookie: &str, file: &str, headers: &[(&'static str, &str)]) -> Answered {
        let asked = headers
            .iter()
            .fold(ask_for(Main, cookie, file), |ask, (name, value)| ask.with(name, value));
        asked.send(&self.h.daemon).await
    }

    /// An artifact of alice's run, unless `more` says otherwise, each newer than the one before, and the
    /// name of its address.
    async fn put(&self, name: &str, body: impl AsRef<[u8]>, more: Json) -> String {
        let (id, body) = (new_id(IdPrefix::Artifact), body.as_ref());
        self.count.set(self.count.get() + 1);
        let mut artifact = json!({
            "id": id,
            "kind": "generic",
            "name": name,
            "mediaType": "text/plain",
            "contentHash": sha256_bytes(body),
            "size": body.len(),
            "version": 1,
            "producedBy": made_by(&self.h.runs.alice, "s-1"),
            "parents": [],
            "data": {},
            "createdAt": iso_from_ms(1_767_225_600_000 + self.count.get() * 1000),
        });
        let fields = artifact.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let artifact = from_value(artifact).unwrap();
        self.h.stores.artifacts.put(artifact, body.to_vec()).await.unwrap();
        token_of_artifact(&id)
    }

    /// A picture that an agent of `run_id` returned.
    async fn returned(&self, run_id: &str, bytes: &[u8], name: Option<&str>) -> String {
        let store = self.h.stores.media.as_ref().unwrap();
        let content_hash = store.put(bytes.to_vec()).await.unwrap();
        let id = new_id(IdPrefix::Media);
        let mut media = json!({ "id": id, "mediaType": "image/png", "size": bytes.len(), "contentHash": content_hash });
        if let Some(name) = name {
            media["name"] = json!(name);
        }
        let update = json!({ "kind": "tool_call_update", "media": [media] });
        let payload = json!({ "stepRunId": "s-1", "sessionId": "a1", "update": update });
        self.h.append("agent.update", run_id, payload).await;
        token_of_media(run_id, &id)
    }

    async fn protect(&self, secret: &str) {
        let execution = &*self.h.stores.execution;
        protect(execution, &self.h.runs.alice, secret).await.unwrap();
    }

    /// The rows of a run's files.
    async fn list(&self, cookie: &str, run_id: &str) -> Vec<Json> {
        let answer = self.rpc(cookie, "dashboard.files", json!({ "runId": run_id })).await;
        let part = packet(DashboardPacketKind::Files, &answer)["data"]["files"].clone();
        assert_eq!(part["state"], json!("ok"), "{part}");
        part["value"]["items"].as_array().unwrap().clone()
    }

    /// A run of alice's of its own.
    async fn run(&self) -> String {
        let started = json!({ "workflowId": "gated" });
        let answer = self.h.rpc(&self.h.tokens.alice, "runs.start", started).await;
        answer["result"]["runId"].as_str().unwrap().to_owned()
    }

    async fn methods(&self) -> Vec<String> {
        let params = json!({ "client": "t", "protocol": PROTOCOL_VERSION });
        let hello = self.h.rpc(&self.h.tokens.owner, "hello", params).await;
        from_value(hello["result"]["methods"].clone()).unwrap()
    }

    /// The policy of the page itself.
    async fn csp(&self, path: &str) -> String {
        let answer = Ask::get(Main, path).send(&self.h.daemon).await;
        let policy = &answer.headers["content-security-policy"];
        policy.to_str().unwrap().to_owned()
    }

    async fn close(self) {
        self.h.close().await;
    }
}

fn listeners() -> &'static [DashboardListener] {
    if LINUX { BOTH } else { &[Main] }
}

/// What an `<img>` or a `<video>` of the page asks for.
fn ask_for(to: DashboardListener, cookie: &str, file: &str) -> Ask {
    Ask::get(to, &format!("{DASHBOARD_FILES_PATH}{file}"))
        .with("sec-fetch-site", "same-origin")
        .with("cookie", cookie)
}

fn token_of_artifact(id: &str) -> String {
    let artifact_id = id.to_owned();
    file_token(&FileRef::Artifact(ArtifactFileRef { artifact_id })).unwrap()
}

fn token_of_media(run_id: &str, media_id: &str) -> String {
    let (run_id, media_id) = (run_id.to_owned(), media_id.to_owned());
    file_token(&FileRef::Media(MediaFileRef { run_id, media_id })).unwrap()
}

fn made_by(run_id: &str, step_run_id: &str) -> Json {
    json!({ "runId": run_id, "stepRunId": step_run_id, "agentId": "claude" })
}

fn header<'a>(answer: &'a Answered, name: &str) -> Option<&'a str> {
    answer.headers.get(name).map(|value| value.to_str().unwrap())
}

fn text(answer: &Answered) -> &str {
    std::str::from_utf8(&answer.body).unwrap()
}

/// A refusal's status and code.
#[track_caller]
fn refused(answer: &Answered) -> (u16, String) {
    let code = answer.json()["error"]["code"].as_str().unwrap().to_owned();
    (answer.status.as_u16(), code)
}

fn says(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

// ---------------------------------------------------------------- the bytes of a file

#[test]
fn are_sent_to_a_signed_in_session_with_the_headers_that_keep_them_inert() {
    run(async {
        let site = Site::new().await;
        let picture = picture(2 * PIECE + 17);
        let file = site
            .returned(&site.h.runs.alice, &picture, Some("../shots/plot.png"))
            .await;
        for &to in listeners() {
            let cookie = site.sign_in_on(to, &site.h.tokens.viewer).await;
            let answer = ask_for(to, &cookie, &file).send(&site.h.daemon).await;
            assert_eq!(answer.status, 200, "{to}");
            assert!(answer.body == picture, "{to}");
            for (name, value) in [
                ("content-type", "image/png"),
                ("content-length", &picture.len().to_string()),
                (
                    "content-disposition",
                    "inline; filename=\"plot.png\"; filename*=UTF-8''plot.png",
                ),
                ("content-security-policy", "default-src 'none'; sandbox"),
                ("x-content-type-options", "nosniff"),
                ("cross-origin-resource-policy", "same-origin"),
                ("x-frame-options", "DENY"),
                ("cache-control", "private, no-store"),
                ("accept-ranges", "bytes"),
                ("etag", &format!("\"{}\"", sha256_bytes(&picture))),
            ] {
                assert_eq!(header(&answer, name), Some(value), "{to}: {name}");
            }
            let mut names = answer.headers.keys();
            assert!(!names.any(|name| name.as_str().starts_with("access-control-")));
            let mut head = ask_for(to, &cookie, &file);
            head.method = Method::HEAD;
            let head = head.send(&site.h.daemon).await;
            let length = picture.len().to_string();
            assert_eq!((head.status.as_u16(), head.body.len()), (200, 0), "{to}");
            assert_eq!(header(&head, "content-length"), Some(length.as_str()), "{to}");
        }
        site.close().await;
    });
}

#[test]
fn of_html_svg_a_script_a_pdf_and_a_lie_about_a_type_are_only_ever_a_download() {
    run(async {
        let site = Site::new().await;
        let cookie = site.viewer().await;
        let script = "<script>document.title='ran'</script>";
        let drawing = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{script}</svg>");
        for (name, media_type, body, saved_as) in [
            ("page", "text/html", script, "page.html"),
            ("drawing", "image/svg+xml", &drawing, "drawing.svg"),
            ("code", "text/javascript", "alert(1)", "code"),
            ("paper", "application/pdf", "%PDF-1.7", "paper.pdf"),
            ("liar", "image/png", script, "liar"),
            ("liar2", "image/png\r\nx-injected: 1", script, "liar2"),
            ("xhtml", "application/xhtml+xml", script, "xhtml"),
        ] {
            let file = site.put(name, body, json!({ "mediaType": media_type })).await;
            let answer = site.get(&cookie, &file).await;
            assert_eq!((answer.status.as_u16(), text(&answer)), (200, body), "{name}");
            let disposition = format!("attachment; filename=\"{saved_as}\"; filename*=UTF-8''{saved_as}");
            for (header_name, value) in [
                ("content-type", Some("application/octet-stream")),
                ("content-disposition", Some(disposition.as_str())),
                ("content-security-policy", Some(FILE_CSP)),
                ("x-content-type-options", Some("nosniff")),
                ("x-injected", None),
            ] {
                assert_eq!(header(&answer, header_name), value, "{name}: {header_name}");
            }
        }
        site.close().await;
    });
}

#[test]
fn keep_a_hostile_name_inside_its_parameter() {
    run(async {
        let site = Site::new().await;
        let cookie = site.viewer().await;
        let name = "a\"; filename=evil.html\r\nset-cookie: x=1; é 'q'(1)*%41\u{202e}gnp.txt";
        let file = site.put(name, "x", json!({})).await;
        let answer = site.get(&cookie, &file).await;
        assert_eq!(header(&answer, "set-cookie"), None);
        let said = header(&answer, "content-disposition").unwrap();
        let plain = said.strip_prefix("attachment; filename=\"").unwrap();
        let (plain, encoded) = plain.split_once("\"; filename*=UTF-8''").unwrap();
        assert!(!plain.contains(['"', '\\', '%']), "{said}");
        let whole = |one: char| one.is_ascii_alphanumeric() || "%._~&+$#^`|-".contains(one);
        assert!(encoded.chars().all(whole), "{said}");
        site.close().await;
    });
}

#[test]
fn have_the_runs_protected_values_taken_out_or_are_not_sent_and_say_why() {
    run(async {
        let site = Site::new().await;
        let notes = site.put("notes", format!("before {SECRET} after"), json!({})).await;
        let dump = [PNG, SECRET.as_bytes()].concat();
        let dump = site.put("dump", dump, json!({ "mediaType": "image/png" })).await;
        site.protect(SECRET).await;
        let cookie = site.viewer().await;
        assert_eq!(text(&site.get(&cookie, &notes).await), "before [REDACTED] after");
        let answer = site.get(&cookie, &dump).await;
        let why = "this file holds a value its run protects, and is not text that the value could be taken out of";
        assert_eq!(answer.status, 409);
        assert_eq!(
            answer.json()["error"],
            json!({ "code": "NOT_SUPPORTED", "message": why })
        );

        let rows = site.list(&cookie, &site.h.runs.alice).await;
        let [withheld, shown] = &rows[..] else {
            panic!("{rows:?}")
        };
        assert_includes(
            shown,
            json!({ "file": notes, "name": "notes.txt", "preview": "text", "redacted": true, "size": 23 }),
        );
        assert_includes(withheld, json!({ "omitted": why, "mediaType": "image/png" }));
        assert!(withheld["name"].as_str().unwrap().starts_with("dump"));
        assert_eq!((withheld.get("file"), withheld.get("preview")), (None, None));
        let said = format!("{rows:?} {:?} {}", answer.headers, text(&answer));
        assert!(!said.contains(SECRET), "{said}");
        site.close().await;
    });
}

// ---------------------------------------------------------------- ranges

#[test]
fn ranges_answer_200_206_and_416_as_asked_across_pieces() {
    run(async {
        let site = Site::new().await;
        let body = [WEBM, &noise(PIECE + 5000)].concat();
        let file = site.put("clip", &body, json!({ "mediaType": "video/webm" })).await;
        let cookie = site.viewer().await;
        let (size, etag) = (body.len(), format!("\"{}\"", sha256_bytes(&body)));
        for (range, same, start, end) in [
            ("bytes=0-0".to_owned(), None, 0, 1),
            ("bytes=10-19".to_owned(), None, 10, 20),
            ("bytes=5-".to_owned(), None, 5, size),
            ("bytes=-7".to_owned(), None, size - 7, size),
            (format!("bytes=-{}", size + 99), None, 0, size),
            (format!("bytes={}-{}", PIECE - 3, PIECE + 3), None, PIECE - 3, PIECE + 4),
            (format!("bytes=100-{}", size * 2), Some(&etag), 100, size),
        ] {
            let mut headers = vec![("range", range.as_str())];
            headers.extend(same.map(|same| ("if-range", same.as_str())));
            let answer = site.get_with(&cookie, &file, &headers).await;
            assert_eq!(answer.status, 206, "{range}");
            let part = format!("bytes {start}-{}/{size}", end - 1);
            assert_eq!(header(&answer, "content-range"), Some(part.as_str()), "{range}");
            let length = (end - start).to_string();
            assert_eq!(header(&answer, "content-length"), Some(length.as_str()), "{range}");
            assert_eq!(header(&answer, "content-type"), Some("video/webm"));
            assert!(answer.body == body[start..end], "{range}");
        }
        for range in [&format!("bytes={size}-"), "bytes=-0"] {
            let answer = site.get_with(&cookie, &file, &[("range", range)]).await;
            let all = format!("bytes */{size}");
            assert_eq!(answer.status, 416, "{range}");
            assert_eq!(header(&answer, "content-range"), Some(all.as_str()), "{range}");
        }
        // Not a range this reads, several of them, or one of another version: the whole file.
        for (range, same) in [
            ("bytes=9-3", None),
            ("bytes=0-1,5-6", None),
            ("items=0-1", None),
            ("bytes=-", None),
            ("bytes=0-1", Some("\"another\"")),
            ("bytes=0-1", Some("Wed, 21 Oct 2026 07:28:00 GMT")),
        ] {
            let mut headers = vec![("range", range)];
            headers.extend(same.map(|same| ("if-range", same)));
            let answer = site.get_with(&cookie, &file, &headers).await;
            assert_eq!((answer.status.as_u16(), answer.body.len()), (200, size), "{range}");
            assert_eq!(header(&answer, "content-range"), None, "{range}");
        }
        site.close().await;
    });
}

#[test]
fn an_empty_file_is_sent_whole_and_no_part_of_it() {
    run(async {
        let site = Site::new().await;
        let file = site.put("empty", "", json!({})).await;
        let cookie = site.viewer().await;
        let whole = site.get(&cookie, &file).await;
        assert_eq!((whole.status.as_u16(), whole.body.len()), (200, 0));
        assert_eq!(header(&whole, "content-length"), Some("0"));
        let part = site.get_with(&cookie, &file, &[("range", "bytes=0-")]).await;
        assert_eq!(part.status, 416);
        site.close().await;
    });
}

// ---------------------------------------------------------------- who is refused

#[test]
fn another_runs_file_is_refused_as_a_made_up_one_and_a_session_without_the_grant_whatever_it_asks() {
    run(async {
        let site = Site::new().await;
        let alices = &*site.h.runs.alice;
        let media = site.returned(alices, PNG, None).await;
        let artifact = site.put("alices", "hers", json!({})).await;
        let missing = new_id(IdPrefix::Media);
        let made_up = [
            token_of_media(alices, &missing),
            token_of_media("run_none", &missing),
            token_of_artifact("art_none"),
            "made-up".to_owned(),
            String::new(),
            format!("{media}/x"),
            format!("{media}="),
            "%2e%2e%2fsession".to_owned(),
        ];
        let alice = site.sign_in(&site.h.tokens.alice).await;
        for file in [&media, &artifact] {
            assert_eq!(site.get(&alice, file).await.status, 200);
        }
        let bob = site.sign_in(&site.h.tokens.bob).await;
        let error = json!({ "code": "ARTIFACT_MISSING", "message": "no such file" });
        for file in [&media, &artifact].into_iter().chain(&made_up) {
            let answer = site.get(&bob, file).await;
            assert_eq!(
                (answer.status.as_u16(), &answer.json()["error"]),
                (404, &error),
                "{file}"
            );
        }
        let narrow = site.sign_in(&site.h.tokens.runs_only).await;
        for file in [&media, &artifact, &made_up[0]] {
            let answer = site.get(&narrow, file).await;
            assert_eq!(refused(&answer), says(403, "AUTH_FORBIDDEN"), "{file}");
        }
        site.close().await;
    });
}

#[test]
fn a_file_of_the_workspace_and_any_kind_the_list_does_not_name_are_refused() {
    run(async {
        let site = Site::new().await;
        let cookie = site.sign_in(&site.h.tokens.owner).await;
        let asked = |reference: &Json| to_base64url(stringify(reference).as_bytes());
        for reference in [
            json!({ "kind": "workspace", "runId": site.h.runs.alice, "path": "README.md" }),
            json!({ "kind": "artifact", "artifactId": "art_none", "path": "/etc/hostname" }),
            json!({ "kind": "host", "path": "/etc/hostname" }),
            json!(["artifact"]),
            Json::Null,
        ] {
            let file = asked(&reference);
            assert_eq!(file_of_token(&file), None, "{reference}");
            assert_eq!(site.get(&cookie, &file).await.status, 404, "{reference}");
        }
        // One address for a file: the same words in another order are not it.
        let turned = parse("{\"artifactId\":\"art_1\",\"kind\":\"artifact\"}").unwrap();
        assert_eq!(file_of_token(&asked(&turned)), None);
        site.close().await;
    });
}

#[test]
fn any_method_but_a_read_is_refused_and_a_session_with_too_many_files_open() {
    run(async {
        let site = Site::new().await;
        let small = site.returned(&site.h.runs.alice, PNG, None).await;
        let cookie = site.viewer().await;
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            let mut ask = ask_for(Main, &cookie, &small);
            ask.method = method.clone();
            assert_eq!(ask.send(&site.h.daemon).await.status, 404, "{method}");
        }
        let zip = json!({ "mediaType": "application/zip" });
        let big = site.put("stalled", noise(8 * PIECE), zip).await;
        let mut held = Vec::new();
        for _ in 0..OPEN_FILES_PER_SESSION {
            held.push(Download::begin(&site, &cookie, &big).await);
        }
        let answer = site.get(&cookie, &small).await;
        assert_eq!(refused(&answer), says(429, "RATE_LIMITED"));
        assert_eq!(header(&answer, "retry-after"), Some("1"));
        // Another session of the same credential has its own.
        assert_eq!(site.get(&site.viewer().await, &small).await.status, 200);
        drop(held);
        let mut tries = 0;
        while site.get(&cookie, &small).await.status != 200 {
            tries += 1;
            assert!(tries < 200, "still refused");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        site.close().await;
    });
}

// ---------------------------------------------------------------- a download under way

/// How many pieces the large file is.
const PIECES: usize = 24;
const LATE: &str = "protected-later-synthetic";

/// An answer that is read when the test says so, and until then holds up the daemon.
struct Download {
    stream: TcpStream,
    /// The length it promises.
    length: usize,
    read: usize,
}

impl Download {
    /// The answer's head and a little of its body.
    async fn begin(site: &Site, cookie: &str, file: &str) -> Self {
        let ask = ask_for(Main, cookie, file).with("connection", "close");
        let mut stream = ask.written(&site.h.daemon).await;
        let (mut seen, mut buffer) = (Vec::new(), [0; 4096]);
        loop {
            let read = stream.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "an answer");
            seen.extend_from_slice(&buffer[..read]);
            let head = seen.windows(4).position(|four| four == b"\r\n\r\n");
            if let Some(head) = head.filter(|head| seen.len() > head + 4) {
                let text = std::str::from_utf8(&seen[..head]).unwrap();
                assert!(text.starts_with("HTTP/1.1 200 "), "{text}");
                let length = text
                    .split("\r\n")
                    .find_map(|line| line.strip_prefix("content-length: "));
                return Download {
                    stream,
                    length: length.unwrap().parse().unwrap(),
                    read: seen.len() - head - 4,
                };
            }
        }
    }

    /// The rest of what comes until the connection ends: how much it was, and whether that is the whole.
    async fn rest(mut self) -> (usize, bool) {
        let mut buffer = vec![0; 64 * 1024];
        let all = async {
            while let Ok(read @ 1..) = self.stream.read(&mut buffer).await {
                self.read += read;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(30), all).await;
        ended.expect("the connection to end");
        (self.read, self.read == self.length)
    }
}

impl Site {
    /// A file of [`PIECES`] pieces that ends with `end`.
    async fn large(&self, end: &str) -> String {
        let body = [&noise(PIECES * PIECE - end.len()), end.as_bytes()].concat();
        self.put("large", body, json!({ "mediaType": "application/zip" })).await
    }
}

/// A connection cut before the promised length: no browser takes it for the file.
#[track_caller]
fn assert_cut((read, whole): (usize, bool), what: &str) {
    assert!(!whole && read < PIECES * PIECE, "{what}: {read}");
}

#[test]
fn goes_on_while_the_session_lives_and_holds_no_more_than_the_reader_takes() {
    run(async {
        let site = Site::new().await;
        let file = site.large("").await;
        let cookie = site.viewer().await;
        // How often describing a file looks at its record, and how often one piece does.
        let looked = async |method: Method| {
            let before = site.bodies.looked.get();
            let mut ask = ask_for(Main, &cookie, &file).with("range", "bytes=0-0");
            ask.method = method;
            ask.send(&site.h.daemon).await;
            site.bodies.looked.get() - before
        };
        let described = looked(Method::HEAD).await;
        let piece = looked(Method::GET).await - described;
        assert!(piece > 0);

        site.bodies.looked.set(0);
        let pieces = || (site.bodies.looked.get() - described) / piece;
        let download = Download::begin(&site, &cookie, &file).await;
        // Nothing more is taken: the daemon stops reading once the socket's own buffers are full.
        let mut before = 0;
        while pieces() != before {
            before = pieces();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(before < PIECES, "{before}");
        assert_eq!(download.rest().await, (PIECES * PIECE, true));
        assert_eq!(pieces(), PIECES);
        assert_eq!(site.bodies.read.get(), 1);
        site.close().await;
    });
}

#[test]
fn is_cut_short_when_the_person_signs_out_the_credential_is_revoked_or_a_value_in_it_is_protected() {
    run(async {
        let site = Site::new().await;
        let file = site.large(LATE).await;
        for what in ["signed out", "revoked", "protected"] {
            let issued = site.someone().await;
            let cookie = site.sign_in(&issued.token).await;
            let download = Download::begin(&site, &cookie, &file).await;
            match what {
                "signed out" => site.sign_out(&cookie).await,
                "revoked" => assert!(site.h.credentials.revoke(&issued.credential.id).await.unwrap()),
                _ => site.protect(LATE).await,
            }
            assert_cut(download.rest().await, what);
        }
        site.close().await;
    });
}

#[test]
fn is_withheld_when_the_credential_ends_while_a_piece_is_being_read_whichever_read_that_is() {
    run(async {
        let site = Site::new().await;
        let file = site.put("small", "synthetic body", json!({})).await;
        // One request by a credential of its own, revoked inside the `at`th look at the file's record.
        let asked = async |at: usize, method: Method| {
            let issued = site.someone().await;
            let cookie = site.sign_in(&issued.token).await;
            site.bodies.looked.set(0);
            let (looked, credentials) = (site.bodies.looked.clone(), site.h.credentials.clone());
            let id = issued.credential.id;
            site.bodies.asked.set(move || {
                let (now, credentials, id) = (looked.get() == at, credentials.clone(), id.clone());
                async move {
                    if now {
                        credentials.revoke(&id).await?;
                    }
                    Ok(())
                }
            });
            let mut ask = ask_for(Main, &cookie, &file);
            ask.method = method;
            ask.send(&site.h.daemon).await
        };
        assert_eq!(asked(0, Method::GET).await.status, 200);
        // Describing the file looks at its record, and so does reading its one piece.
        let looks = site.bodies.looked.get();
        assert!(looks >= 2, "{looks}");
        for at in 1..=looks {
            let answer = asked(at, Method::GET).await;
            assert_eq!(refused(&answer), says(401, "AUTH_INVALID"), "look {at}");
        }
        // An answer without bytes says what the file is, so it is held back the same way.
        let head = asked(1, Method::HEAD).await;
        assert_eq!(head.status, 401);
        assert_eq!(header(&head, "content-disposition"), None);
        site.close().await;
    });
}

/// The stored record of a credential that is then less than it was.
type Narrow = fn(&mut Json);
const NARROWER: [(&str, Narrow); 3] = [
    ("lost artifacts.read", |record| {
        record["permissions"] = json!(["runs.read"])
    }),
    ("lost a permission files do not need", |record| {
        record["permissions"] = json!(["runs.read", "artifacts.read"]);
    }),
    ("has another scope, this run still in it", |record| {
        record["scope"] = json!({ "workflows": ["gated"], "runs": "all" });
    }),
];

#[test]
fn is_cut_short_when_the_same_credential_may_do_less() {
    run(async {
        let site = Site::new().await;
        let file = site.large("").await;
        for (what, narrow) in NARROWER {
            let issued = site.someone().await;
            let cookie = site.sign_in(&issued.token).await;
            let download = Download::begin(&site, &cookie, &file).await;
            rewrite_credential(&site.credentials_file(), &issued.credential.id, narrow);
            assert_cut(download.rest().await, what);
        }
        site.close().await;
    });
}

#[test]
fn is_withheld_when_the_same_credential_may_do_less_while_it_is_read() {
    run(async {
        let site = Site::new().await;
        let file = site.put("small", "synthetic body", json!({})).await;
        for (what, narrow) in NARROWER {
            let asked = async |at: usize, method: Method, range: Option<&str>| {
                let issued = site.someone().await;
                let cookie = site.sign_in(&issued.token).await;
                site.bodies.looked.set(0);
                let (looked, credentials) = (site.bodies.looked.clone(), site.credentials_file());
                let id = issued.credential.id;
                site.bodies.found.set(move || {
                    if looked.get() == at {
                        rewrite_credential(&credentials, &id, narrow);
                    }
                    async { Ok(()) }
                });
                let mut ask = ask_for(Main, &cookie, &file);
                ask.method = method;
                if let Some(range) = range {
                    ask = ask.with("range", range);
                }
                ask.send(&site.h.daemon).await
            };
            assert_eq!(asked(0, Method::GET, None).await.status, 200);
            let looks = site.bodies.looked.get();
            for at in 1..=looks {
                let answer = asked(at, Method::GET, None).await;
                assert_eq!(refused(&answer), says(403, "AUTH_FORBIDDEN"), "{what}, look {at}");
            }
            // What the file is, and how long, are held back the same way.
            for answer in [
                asked(1, Method::HEAD, None).await,
                asked(1, Method::GET, Some("bytes=900-")).await,
            ] {
                assert_eq!(answer.status, 403, "{what}");
                for told in ["content-disposition", "content-range", "etag"] {
                    assert_eq!(header(&answer, told), None, "{what}: {told}");
                }
            }
        }
        site.close().await;
    });
}

#[test]
fn does_not_keep_its_session_from_going_idle() {
    run(async {
        let site = Site::new().await;
        let file = site.large("").await;
        let cookie = site.viewer().await;
        // The most recently used session, which is the one just made.
        let mine = async || {
            let listed = site
                .h
                .rpc(&site.h.tokens.owner, "dashboard.sessions.list", json!({}))
                .await;
            listed["result"]["sessions"][0].clone()
        };
        let download = Download::begin(&site, &cookie, &file).await;
        // Later than the request itself, so that a piece counted as a use would show.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let during = mine().await;
        assert!(during["lastSeenAt"].is_string(), "{during}");
        assert_eq!(download.rest().await, (PIECES * PIECE, true));
        assert_eq!(mine().await, during);
        site.close().await;
    });
}

// ---------------------------------------------------------------- dashboard.files

#[test]
fn lists_a_runs_deliverables_and_what_its_agents_returned_newest_first_each_with_a_working_address() {
    run(async {
        let site = Site::new().await;
        let run_id = site.run().await;
        let state = site.h.orchestrator.get_state(&run_id).await.unwrap();
        let step = state.steps.values().next().unwrap();
        let by = |media_type: &str| json!({ "mediaType": media_type, "producedBy": made_by(&run_id, &step.id) });
        let plan = site.put("reports/plan", "# Plan\n", by("text/markdown")).await;
        let mut second = by("image/svg+xml");
        second["version"] = json!(2);
        let drawing = site.put("drawing", "<svg/>", second).await;
        let bundle = site.put("bundle", "PK", by("application/zip")).await;
        let shot = site.returned(&run_id, PNG, Some("shot.png")).await;
        let cookie = site.sign_in(&site.h.tokens.alice).await;
        let rows = site.list(&cookie, &run_id).await;
        let files: Vec<_> = rows.iter().map(|row| row["file"].as_str().unwrap()).collect();
        assert_eq!(files, [&shot, &bundle, &drawing, &plan]);
        let in_step = json!({ "stepRunId": step.id, "nodeId": step.node_id });
        assert_includes(
            &rows[0],
            json!({ "name": "shot.png", "mediaType": "image/png", "size": PNG.len(), "preview": "image" }),
        );
        assert_eq!(rows[1].get("preview"), None);
        // An SVG is text to read, never a picture: a picture would have to be served as one.
        assert_includes(
            &rows[2],
            json!({ "name": "drawing.svg", "preview": "text", "version": 2 }),
        );
        assert_includes(
            &rows[3],
            json!({
                "name": "plan.md", "mediaType": "text/markdown", "size": 7, "preview": "text", "version": 1,
                "step": in_step,
            }),
        );
        for row in &rows {
            let answer = site.get(&cookie, row["file"].as_str().unwrap()).await;
            assert_eq!(json!(answer.body.len()), row["size"]);
        }
        // No path and no content, whatever the file holds.
        let said = stringify(&json!(rows));
        for never in ["reports", "# Plan", "contentHash"] {
            assert!(!said.contains(never), "{never} in {said}");
        }
        site.close().await;
    });
}

#[test]
fn answers_anothers_run_a_missing_run_and_a_dry_run_alike_and_needs_the_grant() {
    run(async {
        let site = Site::new().await;
        let alices = &*site.h.runs.alice;
        site.put("alices", "hers", json!({})).await;
        let bob = site.sign_in(&site.h.tokens.bob).await;
        let of = |run_id: &str| json!({ "runId": run_id });
        let missing = site.rpc(&bob, "dashboard.files", of("run_none")).await;
        assert_eq!(missing["error"]["code"], json!("RUN_NOT_FOUND"));
        let hers = site.rpc(&bob, "dashboard.files", of(alices)).await;
        assert_eq!(stringify(&hers).replace(alices, "run_none"), stringify(&missing));

        let narrow = site.sign_in(&site.h.tokens.runs_only).await;
        for run_id in [alices, "run_none"] {
            let answer = site.rpc(&narrow, "dashboard.files", of(run_id)).await;
            let forbidden = json!({ "files": { "state": "forbidden" } });
            assert_eq!(answer["result"]["data"], forbidden, "{run_id}");
        }

        // A dry run is left out of the list, and only there.
        let simulated = start_dry_run(site.h.engine.clone(), DryRunRequest::new(gated("gated")));
        let simulated = simulated.await.unwrap();
        let _ = simulated.done.clone().await;
        let dry = &*simulated.run_id;
        let recorded = json!({ "producedBy": made_by(dry, "s-1") });
        let file = site.put("dry", "recorded by a dry run", recorded).await;
        let cookie = site.viewer().await;
        let missing = site.rpc(&cookie, "dashboard.files", of("run_none")).await;
        let refused = site.rpc(&cookie, "dashboard.files", of(dry)).await;
        assert_eq!(refused["error"]["code"], json!("RUN_NOT_FOUND"));
        assert_eq!(stringify(&refused).replace(dry, "run_none"), stringify(&missing));
        // The address gives what `files.read` gives the same credential, and nobody else.
        assert_eq!(text(&site.get(&cookie, &file).await), "recorded by a dry run");
        assert_eq!(site.get(&bob, &file).await.status, 404);
        site.close().await;
    });
}

#[test]
fn says_another_revision_when_a_value_of_the_same_length_becomes_protected_and_not_otherwise() {
    run(async {
        let site = Site::new().await;
        let value = "ten-bytes!";
        assert_eq!(value.len(), "[REDACTED]".len());
        let body = format!("before {value} after");
        let file = site.put("same-size", &body, json!({})).await;
        let cookie = site.viewer().await;
        let row = async || site.list(&cookie, &site.h.runs.alice).await.remove(0);
        let before = row().await;
        assert_eq!((&before["file"], &before["preview"]), (&json!(file), &json!("text")));
        let revision = before["revision"].as_str().unwrap();
        let in_hex = |one: char| matches!(one, '0'..='9' | 'a'..='f');
        assert!(revision.len() == 32 && revision.chars().all(in_hex), "{revision}");
        // No hash of the contents, whole or in part.
        assert!(!sha256(&body).contains(revision));
        assert_eq!(row().await, before);
        site.protect(value).await;
        let after = row().await;
        assert_includes(
            &after,
            json!({ "size": before["size"], "file": file, "redacted": true, "preview": "text" }),
        );
        assert_ne!(after["revision"], before["revision"]);
        assert_eq!(row().await, after);
        site.close().await;
    });
}

#[test]
fn answers_unchanged_for_the_revision_it_gave_until_a_file_is_added() {
    run(async {
        let site = Site::new().await;
        let cookie = site.viewer().await;
        let run_id = &*site.h.runs.alice;
        let first = site.rpc(&cookie, "dashboard.files", json!({ "runId": run_id })).await;
        let asked = json!({ "runId": run_id, "since": first["result"]["revision"] });
        let again = site.rpc(&cookie, "dashboard.files", asked.clone()).await;
        assert_eq!(again["result"]["data"], json!({ "unchanged": true }));
        site.put("one-more", "x", json!({})).await;
        let more = site.rpc(&cookie, "dashboard.files", asked).await;
        assert_eq!(more["result"]["data"]["files"]["state"], json!("ok"));
        site.close().await;
    });
}

#[test]
fn describes_the_newest_files_up_to_its_budget_lists_the_rest_as_recorded_and_says_when_there_are_more() {
    run(async {
        let site = Site::new().await;
        let run_id = site.run().await;
        let produced_by = made_by(&run_id, "s-1");
        let cookie = site.sign_in(&site.h.tokens.alice).await;
        // The older one is recorded as a picture and is none; reading it to find out is past the budget.
        let older = json!({ "mediaType": "image/png", "producedBy": produced_by });
        site.put("folder/older", "not a picture", older).await;
        // Nor is a text offered to be shown that nobody would say has changed.
        site.put("unread", "some text", json!({ "producedBy": produced_by }))
            .await;
        let newer = json!({ "producedBy": produced_by, "size": DESCRIBED_MAX_BYTES });
        site.put("newer", "x", newer).await;
        site.bodies.read.set(0);
        let rows = site.list(&cookie, &run_id).await;
        let shown: Vec<_> = rows
            .iter()
            .map(|row| json!([row["name"], row["mediaType"], row.get("preview")]))
            .collect();
        let expected = [
            json!(["newer.txt", "text/plain", "text"]),
            json!(["unread", "text/plain", null]),
            json!(["older", "image/png", "image"]),
        ];
        assert_eq!(shown, expected);
        assert_eq!(site.bodies.read.get(), 1);
        // The address has the last word, and it checks.
        let older = site.get(&cookie, rows[2]["file"].as_str().unwrap()).await;
        assert_eq!(header(&older, "content-type"), Some("application/octet-stream"));

        for n in 0..PROJECTION_MAX_PAGE_SIZE {
            site.put(&format!("file-{n}"), "x", json!({ "producedBy": produced_by }))
                .await;
        }
        let answer = site.rpc(&cookie, "dashboard.files", json!({ "runId": run_id })).await;
        let list = &answer["result"]["data"]["files"]["value"];
        assert_eq!(list["completeness"], json!("truncated"));
        assert_eq!(list["items"].as_array().unwrap().len() as i64, PROJECTION_MAX_PAGE_SIZE);
        let newest = format!("file-{}.txt", PROJECTION_MAX_PAGE_SIZE - 1);
        assert_eq!(list["items"][0]["name"], json!(newest));
        site.close().await;
    });
}

#[test]
fn says_that_a_file_whose_stored_contents_changed_is_not_sent_and_lists_the_others() {
    run(async {
        let site = Site::new().await;
        let run_id = site.run().await;
        let produced_by = json!({ "producedBy": made_by(&run_id, "s-1") });
        site.put("good", "x", produced_by.clone()).await;
        site.put("bad", "y", produced_by).await;
        // The newest is read first.
        site.bodies.before.once(|| async {
            let error = OrreryError::new(ErrorCode::ArtifactInvalid, "hash of bad does not match");
            Err(error)
        });
        let cookie = site.sign_in(&site.h.tokens.alice).await;
        let rows = site.list(&cookie, &run_id).await;
        let [bad, good] = &rows[..] else { panic!("{rows:?}") };
        let why = "the stored contents of this file do not match its record";
        assert_includes(bad, json!({ "name": "bad", "omitted": why }));
        assert_includes(good, json!({ "name": "good.txt", "preview": "text" }));
        site.close().await;
    });
}

// ---------------------------------------------------------------- the page's own policy and the flags

#[test]
fn lets_the_page_play_from_its_own_origin_and_says_so_in_the_session() {
    run(async {
        let site = Site::new().await;
        assert!(site.methods().await.contains(&"dashboard.files".to_owned()));
        let csp = site.csp("/dashboard/").await;
        assert!(csp.contains("img-src 'self' data:;"), "{csp}");
        assert!(csp.ends_with("; media-src 'self'"), "{csp}");
        let cookie = site.viewer().await;
        let session = site.rpc(&cookie, "dashboard.session", json!({})).await;
        assert_eq!(session["result"]["data"]["files"], json!(true));
        // The policy of everything else under the path is as it was.
        assert!(!site.csp("/dashboard/none.js").await.contains("media-src"));
        site.close().await;
    });
}

#[test]
fn with_remote_files_off_there_is_no_method_no_address_and_no_word_of_either() {
    run(async {
        let off = Site::with(&["daemon-dashboard"]).await;
        let cookie = off.sign_in(&off.h.tokens.owner).await;
        let address = off.get(&cookie, &token_of_artifact("art_1")).await;
        let unknown = Ask::get(Main, "/dashboard/api/nothing-here").with("cookie", &cookie);
        let unknown = unknown.send(&off.h.daemon).await;
        assert_eq!((address.status.as_u16(), text(&address)), (404, text(&unknown)));
        let asked = json!({ "runId": off.h.runs.alice });
        let reply = off.rpc(&cookie, "dashboard.files", asked.clone()).await;
        let nothing = off.rpc(&cookie, "dashboard.nothing-here", asked.clone()).await;
        assert_eq!(reply, nothing);
        let owner = &off.h.tokens.owner;
        let reply = off.h.rpc(owner, "dashboard.files", asked.clone()).await;
        let nothing = off.h.rpc(owner, "dashboard.nothing-here", asked).await;
        assert_eq!(reply["error"]["code"], nothing["error"]["code"]);
        assert!(!off.methods().await.contains(&"dashboard.files".to_owned()));
        let session = off.rpc(&cookie, "dashboard.session", json!({})).await;
        assert_eq!(session["result"]["data"].get("files"), None);
        assert!(!off.csp("/dashboard/").await.contains("media-src"));
        off.close().await;
    });
}

#[test]
fn with_the_dashboard_off_there_is_neither_though_files_stat_is_there() {
    run(async {
        let off = Site::with(&["remote-files"]).await;
        let file = token_of_artifact("art_1");
        let answer = ask_for(Main, "", &file).send(&off.h.daemon).await;
        assert_eq!(answer.status, 404);
        assert!(!off.methods().await.contains(&"dashboard.files".to_owned()));
        let reference = json!({ "ref": { "kind": "artifact", "artifactId": "art_1" } });
        let stat = off.h.rpc(&off.h.tokens.owner, "files.stat", reference).await;
        assert_eq!(stat["error"]["code"], json!("ARTIFACT_MISSING"));
        off.close().await;
    });
}
