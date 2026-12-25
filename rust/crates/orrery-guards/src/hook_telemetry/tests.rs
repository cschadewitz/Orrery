//! The hook telemetry spool (#1000): Orrery makes it, the hook only appends to it, and Orrery
//! reads it back as untrusted input.

use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;
use tokio::task::LocalSet;

use super::*;

struct Dir {
    _root: TempDir,
    root: String,
    path: String,
    protected: ProtectedPaths,
}

/// A spool directory as Orrery keeps one: owner-only, inside an agent-denied path.
fn dir() -> Dir {
    let made = tempfile::tempdir().unwrap();
    let root = made.path().canonicalize().unwrap().to_str().unwrap().to_owned();
    let path = format!("{root}/private-execution/tool-hooks");
    fs::create_dir_all(&path).unwrap();
    chmod(&path, 0o700);
    Dir {
        protected: ProtectedPaths {
            read_only: vec![root.clone()],
            no_access: vec![format!("{root}/private-execution")],
            agent_areas: None,
        },
        _root: made,
        root,
        path,
    }
}

impl Dir {
    fn file(&self, name: &str) -> String {
        format!("{}/{name}", self.path)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    async fn open(&self, dir: &str) -> Result<HookTelemetrySpool> {
        open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
            dir: dir.to_owned(),
            protected_paths: self.protected.clone(),
            on_report: None,
        })
        .await
    }

    async fn collecting(&self) -> Collecting {
        self.collecting_with(None).await
    }

    async fn collecting_with(&self, on_report: Option<Rc<dyn Fn(&HookTelemetryDrainReport)>>) -> Collecting {
        let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
            dir: self.path.clone(),
            protected_paths: self.protected.clone(),
            on_report,
        })
        .await
        .unwrap();
        let got: Rc<RefCell<Vec<HookTelemetryLine>>> = Rc::default();
        spool.attach(Rc::new({
            let got = got.clone();
            move |lines| {
                got.borrow_mut().extend(lines);
                Box::pin(async { Ok(()) })
            }
        }));
        Collecting { spool, got }
    }
}

struct Collecting {
    spool: HookTelemetrySpool,
    got: Rc<RefCell<Vec<HookTelemetryLine>>>,
}

impl Collecting {
    fn tools(&self) -> Vec<String> {
        self.got.borrow().iter().map(|line| line.tool.clone()).collect()
    }

    fn record(&self, over: Value) -> bool {
        record_hook_telemetry(self.spool.target(), &line(over))
    }
}

fn chmod(path: &str, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn append(path: &str, text: &str) {
    let mut file = fs::File::options().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn size(path: &str) -> u64 {
    fs::metadata(path).unwrap().len()
}

fn fifo(path: &str) {
    let made = std::process::Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// A target with no identity Orrery recorded: no file can match it.
fn at(file: &str) -> HookTelemetryTarget {
    HookTelemetryTarget {
        file: file.to_owned(),
        dev: "0".to_owned(),
        ino: "0".to_owned(),
    }
}

fn line(over: Value) -> Value {
    let mut line = json!({
        "v": 1,
        "at": "2026-11-23T10:00:00.000Z",
        "tool": "Bash",
        "title": "npm test",
        "input": { "command": "npm test" },
        "decision": "allow",
        "latencyMs": 4,
    });
    for (name, value) in over.as_object().unwrap() {
        line[name] = value.clone();
    }
    line
}

fn report(accepted: i64, rejected: i64, dropped: i64) -> HookTelemetryDrainReport {
    HookTelemetryDrainReport {
        accepted,
        rejected,
        dropped,
        refused: None,
    }
}

async fn local<T>(work: impl Future<Output = T>) -> T {
    LocalSet::new().run_until(work).await
}

#[tokio::test]
async fn is_made_empty_and_owner_only_and_hands_the_lines_over_in_order() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        assert!(c.spool.file().starts_with(&dir.path));
        let made = fs::metadata(c.spool.file()).unwrap();
        assert_eq!((made.len(), made.permissions().mode() & 0o077), (0, 0));
        assert!(c.record(json!({ "tool": "Bash" })));
        assert!(c.record(json!({ "tool": "Edit", "decision": "deny", "rule": "deny-edit" })));
        assert_eq!(c.spool.drain().await, report(2, 0, 0));
        let got: Vec<_> = c
            .got
            .borrow()
            .iter()
            .map(|l| (l.tool.clone(), l.decision.as_str()))
            .collect();
        assert_eq!(got, [("Bash".to_owned(), "allow"), ("Edit".to_owned(), "deny")]);
        // A second drain reads only what came after.
        c.record(json!({ "tool": "Read" }));
        assert_eq!(c.spool.drain().await, report(1, 0, 0));
        assert_eq!(c.tools(), ["Bash", "Edit", "Read"]);
    })
    .await;
}

#[test]
fn the_hook_never_creates_a_spool_and_never_follows_a_link() {
    let dir = dir();
    assert!(!record_hook_telemetry(
        &at(&dir.file("missing.spool")),
        &line(json!({}))
    ));
    assert_eq!(dir.names(), [""; 0]);
    let target = dir.file("target");
    fs::write(&target, "").unwrap();
    let link = dir.file("link.spool");
    symlink(&target, &link).unwrap();
    assert!(!record_hook_telemetry(&at(&link), &line(json!({}))));
    assert_eq!(size(&target), 0);
    assert!(!record_hook_telemetry(&at(&dir.path), &line(json!({}))));
}

#[tokio::test]
async fn the_hook_skips_a_line_over_the_line_limit_and_stops_at_the_spool_limit() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        assert!(!c.record(json!({ "title": "x".repeat(LINE_LIMIT) })));
        assert_eq!(size(c.spool.file()), 0);
        let nearly = HOOK_TELEMETRY_SPOOL_LIMIT - 10;
        fs::write(c.spool.file(), vec![b'\n'; nearly as usize]).unwrap();
        assert!(!c.record(json!({})));
        assert_eq!(size(c.spool.file()), nearly);
    })
    .await;
}

#[tokio::test]
async fn drops_every_line_that_is_not_a_valid_v1_line_and_counts_it() {
    local(async {
        let dir = dir();
        let reports: Rc<RefCell<Vec<HookTelemetryDrainReport>>> = Rc::default();
        let c = dir
            .collecting_with(Some(Rc::new({
                let reports = reports.clone();
                move |report| reports.borrow_mut().push(report.clone())
            })))
            .await;
        let mut bad = vec!["not json".to_owned(), "[]".to_owned(), "null".to_owned()];
        for over in [
            json!({ "v": 2 }),
            // Where a record belongs is Orrery's to say: a line that tries is not a line.
            json!({ "runId": "run_other", "sessionId": "sess_other" }),
            json!({ "decision": "approve" }),
            json!({ "latencyMs": -1 }),
            json!({ "latencyMs": 86_400_001 }),
            json!({ "latencyMs": "4" }),
            json!({ "at": "yesterday" }),
            json!({ "at": "2026-11-23T10:00:00" }),
            json!({ "at": "2026-02-30T10:00:00Z" }),
            json!({ "tool": "" }),
            json!({ "title": null }),
            json!({ "title": "y".repeat(LINE_LIMIT) }),
        ] {
            bad.push(stringify(&line(over)));
        }
        for missing in ["v", "at", "tool", "decision", "latencyMs"] {
            let mut line = line(json!({}));
            line.as_object_mut().unwrap().shift_remove(missing);
            bad.push(stringify(&line));
        }
        let good = stringify(&line(json!({ "tool": "Good" })));
        append(c.spool.file(), &format!("{}\n{good}\n", bad.join("\n")));
        let expected = report(1, bad.len() as i64, 0);
        assert_eq!(c.spool.drain().await, expected);
        assert_eq!(c.tools(), ["Good"]);
        assert_eq!(*reports.borrow(), [expected]);
        for text in bad {
            assert_eq!(parse_hook_telemetry_line(&text), None, "{text}");
        }
    })
    .await;
}

#[test]
fn takes_the_optional_fields_of_a_line() {
    let over = json!({
        "at": "2026-11-23T10:00:00+01:00", "toolUseId": "t", "kind": "execute", "rule": "policy",
        "hookError": "x", "input": null, "latencyMs": 0,
    });
    let parsed = parse_hook_telemetry_line(&stringify(&line(over))).unwrap();
    assert_eq!(parsed.input, Some(Value::Null));
    assert_eq!(parsed.tool_use_id.as_deref(), Some("t"));
}

#[tokio::test]
async fn holds_a_partial_last_line_until_it_ends_and_rejects_it_if_the_session_ends_first() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        let text = stringify(&line(json!({ "tool": "Split" })));
        append(c.spool.file(), &text[..20]);
        assert_eq!(c.spool.drain().await, report(0, 0, 0));
        append(c.spool.file(), &format!("{}\n{}", &text[20..], &text[..10]));
        assert_eq!(c.spool.drain().await, report(1, 0, 0));
        assert_eq!(c.tools(), ["Split"]);
        assert_eq!(c.spool.finish().await, report(0, 1, 0));
    })
    .await;
}

#[tokio::test]
async fn rejects_a_line_that_runs_on_past_the_limit_without_losing_the_lines_after_it() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        append(c.spool.file(), &"z".repeat(LINE_LIMIT * 2));
        assert_eq!(c.spool.drain().await, report(0, 1, 0));
        let after = stringify(&line(json!({ "tool": "After" })));
        append(c.spool.file(), &format!("{}\n{after}\n", "z".repeat(100)));
        assert_eq!(c.spool.drain().await, report(1, 0, 0));
        assert_eq!(c.tools(), ["After"]);
    })
    .await;
}

#[tokio::test]
async fn reads_a_spool_longer_than_one_chunk_and_drops_lines_past_the_session_limit() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        let lines = format!("{}\n", stringify(&line(json!({})))).repeat(HOOK_TELEMETRY_SESSION_LINES + 3);
        assert!(lines.len() as u64 > 4 * DRAIN_CHUNK);
        assert!((lines.len() as u64) < HOOK_TELEMETRY_SPOOL_LIMIT);
        append(c.spool.file(), &lines);
        let all = HOOK_TELEMETRY_SESSION_LINES as i64;
        assert_eq!(c.spool.drain().await, report(all, 0, 3));
    })
    .await;
}

#[tokio::test]
async fn stops_reading_a_spool_that_is_no_longer_the_file_orrery_made() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        c.record(json!({}));
        let other = dir.file("other");
        fs::write(&other, format!("{}\n", stringify(&line(json!({ "tool": "Forged" }))))).unwrap();
        fs::rename(&other, c.spool.file()).unwrap();
        let refused = Some("spool is not the file Orrery made".to_owned());
        assert_eq!(c.spool.drain().await.refused, refused);
        assert_eq!(c.tools(), [""; 0]);
        // Refused for good, and not removed: it is not Orrery's file.
        assert_eq!(c.spool.drain().await.refused, refused);
        c.spool.finish().await;
        assert!(fs::symlink_metadata(c.spool.file()).unwrap().is_file());
    })
    .await;
}

#[tokio::test]
async fn refuses_a_spool_replaced_by_a_link() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        let target = dir.file("target");
        fs::write(&target, format!("{}\n", stringify(&line(json!({}))))).unwrap();
        fs::remove_file(c.spool.file()).unwrap();
        symlink(&target, c.spool.file()).unwrap();
        assert!(c.spool.drain().await.refused.is_some());
        assert_eq!(c.tools(), [""; 0]);
    })
    .await;
}

#[tokio::test]
async fn drops_lines_when_no_consumer_is_attached_or_the_consumer_fails() {
    local(async {
        let dir = dir();
        let spool = dir.open(&dir.path).await.unwrap();
        record_hook_telemetry(spool.target(), &line(json!({})));
        assert_eq!(spool.drain().await, report(0, 0, 1));
        spool.attach(Rc::new(|_| {
            Box::pin(async { Err(OrreryError::plain("store is full")) })
        }));
        record_hook_telemetry(spool.target(), &line(json!({})));
        assert_eq!(spool.drain().await, report(0, 0, 1));
    })
    .await;
}

#[tokio::test]
async fn finish_drains_once_more_and_removes_the_spool_once() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        c.record(json!({ "tool": "Last" }));
        let (a, b) = tokio::join!(c.spool.finish(), c.spool.finish());
        assert_eq!((&a, &b), (&report(1, 0, 0), &report(1, 0, 0)));
        assert_eq!(c.tools(), ["Last"]);
        assert_eq!(dir.names(), [""; 0]);
        // After finish, the hook's writes go nowhere and nothing reads.
        assert!(!c.record(json!({})));
        assert_eq!(c.spool.drain().await, a);
    })
    .await;
}

#[tokio::test]
async fn a_drain_goes_on_when_its_caller_leaves_and_the_next_waits_for_it() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        c.record(json!({ "tool": "First" }));
        {
            let mut left = c.spool.drain();
            assert!(futures_util::poll!(&mut left).is_pending());
        }
        assert_eq!(c.spool.drain().await, report(0, 0, 0));
        assert_eq!(c.tools(), ["First"]);
    })
    .await;
}

#[tokio::test]
async fn goes_only_in_an_owner_only_directory_agents_may_not_access() {
    local(async {
        let dir = dir();
        // Somewhere an agent may read: the store itself is only read-only to agents.
        let open = format!("{}/visible", dir.root);
        fs::create_dir(&open).unwrap();
        chmod(&open, 0o700);
        assert!(dir.open(&open).await.err().unwrap().is(ErrorCode::ConfigInvalid));
        chmod(&dir.path, 0o755);
        let error = dir.open(&dir.path).await.err().unwrap();
        assert!(error.message().ends_with("is open to group or others"), "{error}");
        chmod(&dir.path, 0o700);
        let linked = format!("{}/private-execution/linked", dir.root);
        symlink(&open, &linked).unwrap();
        assert!(dir.open(&linked).await.is_err());
        assert_eq!(fs::read_dir(&open).unwrap().count(), 0);
        // A link inside the denied area to a directory inside it is not a directory of Orrery's.
        let inner = format!("{}/private-execution/inner", dir.root);
        symlink(&dir.path, &inner).unwrap();
        let error = dir.open(&inner).await.err().unwrap();
        assert!(error.message().ends_with("is not a directory"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn stops_reading_a_spool_that_is_opened_up_to_others_or_given_a_second_name() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        c.record(json!({}));
        chmod(c.spool.file(), 0o644);
        let open = c.spool.drain().await.refused;
        assert_eq!(open.as_deref(), Some("spool is open to group or others"));
        let other = dir.collecting().await;
        other.record(json!({}));
        fs::hard_link(other.spool.file(), dir.file("alias")).unwrap();
        let named = other.spool.drain().await.refused;
        assert_eq!(named.as_deref(), Some("spool has another name"));
        assert_eq!((c.tools().len(), other.tools().len()), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn after_a_crash_discards_spools_whose_process_is_gone_and_leaves_live_ones() {
    local(async {
        let dir = dir();
        let live = dir.collecting().await;
        let name = |pid: u32, last: u32| format!("tool-calls-{pid}-00000000-0000-4000-8000-00000000000{last}.spool");
        let other_live = name(424_242, 1);
        for file in [
            name(999_999, 0),
            other_live.clone(),
            name(std::process::id(), 2),
            "context.json".to_owned(),
        ] {
            fs::write(dir.file(&file), "x\n").unwrap();
            chmod(&dir.file(&file), 0o600);
        }
        let sweep = |alive: &'static dyn Fn(i64) -> bool| {
            let (path, protected) = (dir.path.clone(), dir.protected.clone());
            async move {
                sweep_hook_telemetry_spools(&path, &protected, Some(alive))
                    .await
                    .unwrap()
            }
        };
        assert_eq!(sweep(&|pid| pid == 424_242).await, 2);
        let mut left = vec![
            live.spool.file()[dir.path.len() + 1..].to_owned(),
            other_live,
            "context.json".to_owned(),
        ];
        left.sort();
        assert_eq!(dir.names(), left);
        // A finished spool is no longer live, and is gone anyway.
        live.spool.finish().await;
        assert_eq!(sweep(&|_| true).await, 0);
    })
    .await;
}

#[tokio::test]
async fn the_hook_writes_only_to_the_very_file_orrery_made() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        // Replaced by another file at the same path.
        let (other, saved) = (dir.file("other"), dir.file("saved"));
        fs::write(&other, "").unwrap();
        chmod(&other, 0o600);
        fs::rename(c.spool.file(), &saved).unwrap();
        fs::rename(&other, c.spool.file()).unwrap();
        assert!(!c.record(json!({})));
        assert_eq!(size(c.spool.file()), 0);
        fs::rename(&saved, c.spool.file()).unwrap();
        assert!(c.record(json!({})));
        chmod(c.spool.file(), 0o644);
        assert!(!c.record(json!({})));
        chmod(c.spool.file(), 0o600);
        fs::hard_link(c.spool.file(), dir.file("alias")).unwrap();
        assert!(!c.record(json!({})));
        fs::remove_file(dir.file("alias")).unwrap();
        // A FIFO in the spool's place: the hook neither waits on it nor writes to it.
        fifo(&dir.file("fifo"));
        let started = Instant::now();
        let target = HookTelemetryTarget {
            file: dir.file("fifo"),
            ..c.spool.target().clone()
        };
        assert!(!record_hook_telemetry(&target, &line(json!({}))));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(c.spool.drain().await, report(1, 0, 0));
        assert_eq!(c.got.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_drain_does_not_wait_on_a_fifo_put_in_the_spools_place() {
    local(async {
        let dir = dir();
        let c = dir.collecting().await;
        fs::remove_file(c.spool.file()).unwrap();
        fifo(c.spool.file());
        let refused = c.spool.drain().await.refused;
        assert_eq!(refused.as_deref(), Some("spool is not the file Orrery made"));
    })
    .await;
}

fn fitted(over: Value) -> Option<HookTelemetryLine> {
    let mut line = json!({
        "v": 1,
        "at": "2026-11-23T10:00:00.000Z",
        "tool": "Write",
        "kind": "edit",
        "title": "Write /w/a.txt",
        "decision": "allow",
        "latencyMs": 1,
    });
    for (name, value) in over.as_object().unwrap() {
        line[name] = value.clone();
    }
    let fitted = fit_hook_telemetry_line(js::from_value(line).unwrap());
    assert!(fitted.as_ref().is_none_or(|line| spool_line(line).len() <= LINE_LIMIT));
    fitted
}

#[test]
fn keeps_a_line_that_fits_as_it_is() {
    let input = json!({ "file_path": "/w/a.txt", "content": "hi" });
    let line = fitted(json!({ "input": input })).unwrap();
    assert_eq!(
        (line.input, line.title.as_deref()),
        (Some(input), Some("Write /w/a.txt"))
    );
}

#[test]
fn leaves_out_long_input_values_whole_and_keeps_the_short_ones() {
    let secretish = format!("sk-{}", "x".repeat(20_000));
    let line = fitted(json!({ "input": { "file_path": "/w/a.txt", "content": secretish } })).unwrap();
    let kept = json!({ "file_path": "/w/a.txt", "content": "[left out: 20005 characters]" });
    assert_eq!(line.input, Some(kept));
}

#[test]
fn leaves_out_the_title_then_the_whole_input_when_that_is_still_too_much() {
    let many: serde_json::Map<String, Value> = (0..400).map(|i| (format!("k{i}"), "v".repeat(40).into())).collect();
    let length = stringify(&many).len();
    let line = fitted(json!({ "input": many })).unwrap();
    assert_eq!(line.input, Some(format!("[left out: {length} characters]").into()));
    assert_eq!(line.title.as_deref(), Some("[left out: 14 characters]"));

    let command = format!("echo {}", "y".repeat(10_000));
    let line = fitted(json!({ "tool": "Bash", "title": command, "input": { "command": command } })).unwrap();
    assert_eq!(line.title, Some(format!("[left out: {} characters]", command.len())));
    let left = format!("[left out: {} characters]", command.len() + 2);
    assert_eq!(line.input, Some(json!({ "command": left })));
}

#[test]
fn gives_up_on_a_line_whose_bare_fields_do_not_fit() {
    assert_eq!(fitted(json!({ "tool": "t".repeat(LINE_LIMIT) })), None);
}

#[tokio::test]
async fn a_report_goes_out_only_when_something_was_lost() {
    local(async {
        let dir = dir();
        let told = Rc::new(Cell::new(0));
        let c = dir
            .collecting_with(Some(Rc::new({
                let told = told.clone();
                move |_| told.set(told.get() + 1)
            })))
            .await;
        c.record(json!({}));
        c.spool.drain().await;
        assert_eq!(told.get(), 0);
        append(c.spool.file(), "x\n");
        c.spool.drain().await;
        assert_eq!(told.get(), 1);
    })
    .await;
}
