//! The Codex IPC caveat (#1026): potential host communication endpoints observed from the Orrery
//! daemon when an opted-in Codex session opens, and the warning made of them. A diagnostic: these
//! tests show where it looks, how it says what it could not check, that it stops at its deadline,
//! and how it is worded; not that anything is isolated or reachable from Codex's sandbox.
//!
//! Ported from packages/agents/test/host-ipc-inventory-1026.test.ts. How the tables are read is also
//! held to the TypeScript by recorded cases.

// The inventory is taken on Linux only, and its paths are read there.
#![cfg(unix)]

mod common;

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{Value, json, local};
use orrery_base::{AbortController, AbortReason, NodeError, OrreryError, Result};
use orrery_guards::host_ipc_inventory::*;
use orrery_vectors::Answer;

const UNIX_HEADER: &str = "Num       RefCount Protocol Flags    Type St Inode Path";
const TCP_HEADER: &str =
    "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";

/// What a table or a directory answers: what is in it, or the code it fails with.
type Held<T> = std::result::Result<Vec<T>, &'static str>;
type Step = Rc<dyn Fn()>;

/// One thing a directory does when it is asked for its next entry.
#[derive(Clone)]
enum Next {
    Entry(HostIpcEntry),
    /// Does something, then goes on to the next.
    Do(Step),
    Never,
}

/// A host made of the tables and directories given.
#[derive(Default)]
struct FakeHost {
    unix: Option<Held<&'static str>>,
    tcp: Option<Held<&'static str>>,
    tcp6: Option<Held<&'static str>>,
    dirs: HashMap<String, Held<Next>>,
    unwritable: Option<&'static str>,
}

fn errno(code: &'static str) -> OrreryError {
    NodeError::of(code, "read").into()
}

fn table(header: &str, rows: &Option<Held<&'static str>>) -> Result<String> {
    let rows = rows.clone().unwrap_or(Ok(vec![])).map_err(errno)?;
    Ok([&[header], rows.as_slice(), &[""]].concat().join("\n"))
}

struct FakeEntries(std::result::Result<std::vec::IntoIter<Next>, &'static str>);

#[async_trait(?Send)]
impl HostIpcEntries for FakeEntries {
    async fn next(&mut self) -> Result<Option<HostIpcEntry>> {
        let steps = self.0.as_mut().map_err(|code| errno(code))?;
        loop {
            match steps.next() {
                None => return Ok(None),
                Some(Next::Entry(entry)) => return Ok(Some(entry)),
                Some(Next::Do(step)) => step(),
                Some(Next::Never) => std::future::pending().await,
            }
        }
    }
}

#[async_trait(?Send)]
impl HostIpcReads for FakeHost {
    async fn read_file(&self, path: &str) -> Result<String> {
        match path {
            "/proc/net/unix" => table(UNIX_HEADER, &self.unix),
            "/proc/net/tcp" => table(TCP_HEADER, &self.tcp),
            "/proc/net/tcp6" => table(TCP_HEADER, &self.tcp6),
            _ => Err(errno("ENOENT")),
        }
    }

    fn readdir(&self, path: &str) -> Box<dyn HostIpcEntries> {
        let held = self.dirs.get(path).cloned().unwrap_or(Ok(vec![]));
        Box::new(FakeEntries(held.map(Vec::into_iter)))
    }

    async fn writable(&self, path: &str) -> Result<bool> {
        Ok(self.unwritable != Some(path))
    }
}

fn entry(name: &str, r#type: HostIpcEntryType) -> Next {
    Next::Entry(HostIpcEntry {
        name: name.to_owned(),
        r#type,
    })
}

fn fifo(name: &str) -> Next {
    entry(name, HostIpcEntryType::Fifo)
}

fn dir(name: &str) -> Next {
    entry(name, HostIpcEntryType::Dir)
}

fn other(name: &str) -> Next {
    entry(name, HostIpcEntryType::Other)
}

fn dirs<const N: usize>(dirs: [(&str, Held<Next>); N]) -> HashMap<String, Held<Next>> {
    dirs.into_iter().map(|(path, held)| (path.to_owned(), held)).collect()
}

fn env(name: &str) -> Option<String> {
    let value = match name {
        "XDG_RUNTIME_DIR" => "/run/user/1000",
        "HOME" => "/home/u",
        _ => return None,
    };
    Some(value.to_owned())
}

const ROOTS: [&str; 5] = ["/run/user/1000", "/tmp", "/var/tmp", "/dev/shm", "/home/u"];

async fn look(host: impl HostIpcReads + 'static) -> HostIpcInventory {
    local(host_ipc_inventory(env, reading(host))).await
}

fn reading(host: impl HostIpcReads + 'static) -> HostIpcInventoryOptions {
    HostIpcInventoryOptions {
        reads: Some(Rc::new(host)),
        ..HostIpcInventoryOptions::default()
    }
}

fn found(inventory: &HostIpcInventory) -> Vec<(&str, &str)> {
    let endpoints = inventory.endpoints.iter();
    endpoints
        .map(|endpoint| (endpoint.kind.as_str(), endpoint.name.as_str()))
        .collect()
}

mod where_the_inventory_looks {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn counts_listening_unix_sockets_the_daemons_user_may_open_every_abstract_one_and_nothing_else() {
        let inventory = look(FakeHost {
            unix: Some(Ok(vec![
                "0000000000000001: 00000002 00000000 00010000 0001 01  101 /run/user/1000/bus",
                "0000000000000002: 00000002 00000000 00010000 0001 01  102 /run/root-only.sock",
                "0000000000000003: 00000002 00000000 00010000 0001 01  103 @/tmp/.X11-unix/X0",
                // Connected, not listening: one end of a conversation, not an endpoint.
                "0000000000000004: 00000003 00000000 00000000 0001 03  104 /run/user/1000/connected",
                "0000000000000005: 00000003 00000000 00000000 0001 03  105",
                "0000000000000006: 00000002 00000000 00010000 0001 01  106 /tmp/with space.sock",
            ])),
            unwritable: Some("/run/root-only.sock"),
            ..FakeHost::default()
        })
        .await;
        assert_eq!(
            found(&inventory),
            [
                ("unix-socket", "/run/user/1000/bus"),
                ("abstract-socket", "@/tmp/.X11-unix/X0"),
                ("unix-socket", "/tmp/with space.sock"),
            ]
        );
        assert!(inventory.incomplete.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn counts_tcp_listeners_on_any_address_ipv4_and_ipv6() {
        let inventory = look(FakeHost {
            tcp: Some(Ok(vec![
                "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1",
                "   1: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 2 1",
                // Established, not listening.
                "   2: 0100007F:1F90 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1000        0 3 1",
            ])),
            tcp6: Some(Ok(vec![
                "   0: 00000000000000000000000001000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 4 1",
            ])),
            ..FakeHost::default()
        })
        .await;
        assert_eq!(
            found(&inventory),
            [
                ("tcp", "127.0.0.1:8080"),
                ("tcp", "0.0.0.0:22"),
                ("tcp", "[0:0:0:0:0:0:0:1]:80")
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn looks_for_named_pipes_the_daemons_user_may_write_under_the_runtime_directory_the_temporary_ones_and_home()
    {
        let inventory = look(FakeHost {
            dirs: dirs([
                ("/run/user/1000", Ok(vec![fifo("pipe"), dir("deep")])),
                ("/run/user/1000/deep", Ok(vec![dir("deeper")])),
                ("/run/user/1000/deep/deeper", Ok(vec![fifo("found"), dir("deepest")])),
                ("/run/user/1000/deep/deeper/deepest", Ok(vec![fifo("too-deep")])),
                ("/tmp", Ok(vec![fifo("theirs"), other("file")])),
            ]),
            unwritable: Some("/tmp/theirs"),
            ..FakeHost::default()
        })
        .await;
        assert_eq!(HOST_IPC_PIPE_DEPTH, 3);
        assert_eq!(
            found(&inventory),
            [
                ("named-pipe", "/run/user/1000/pipe"),
                ("named-pipe", "/run/user/1000/deep/deeper/found"),
            ]
        );
        assert_eq!(inventory.pipes_searched, ROOTS);
        assert!(inventory.incomplete.is_empty());
    }
}

mod what_it_could_not_check {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn names_unreadable_tables_and_every_directory_it_could_not_list_at_any_depth() {
        let host = FakeHost {
            unix: Some(Err("EACCES")),
            tcp: Some(Err("EACCES")),
            tcp6: Some(Err("ENOENT")),
            dirs: dirs([
                ("/tmp", Ok(vec![dir("a"), dir("b")])),
                ("/tmp/a", Err("EACCES")),
                ("/tmp/b", Err("EACCES")),
                ("/var/tmp", Err("ENOENT")),
            ]),
            unwritable: None,
        };
        let env = |name: &str| (name == "HOME").then(|| "relative".to_owned());
        let inventory = local(host_ipc_inventory(env, reading(host))).await;
        // A home that is not an absolute path is not looked through, and so not listed as searched.
        assert_eq!(inventory.pipes_searched, ["/tmp", "/var/tmp", "/dev/shm"]);
        assert!(inventory.endpoints.is_empty());
        assert_eq!(
            inventory.incomplete,
            [
                "unix sockets: /proc/net/unix could not be read (EACCES)",
                "TCP: /proc/net/tcp could not be read (EACCES)",
                "named pipes: 3 directories could not be listed: /tmp/a (EACCES), /tmp/b (EACCES), /var/tmp (ENOENT)",
            ]
        );
        // Nothing found and the check incomplete: the warning says both.
        let caveat = host_ipc_caveat(&inventory);
        assert!(
            caveat.starts_with("None detected at startup; isolation has not been verified. "),
            "{caveat}"
        );
        let incomplete = format!(" The check was incomplete: {}.", inventory.incomplete.join("; "));
        assert!(caveat.ends_with(&incomplete), "{caveat}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn names_the_first_five_directories_it_could_not_list_and_counts_the_rest_a_missing_root_among_them() {
        let names: Vec<_> = (0..6).map(|i| format!("d{i}")).collect();
        let mut held = dirs([
            ("/tmp", Ok(names.iter().map(|name| dir(name)).collect())),
            // Home is looked through last, so here it is one of those counted, not named.
            ("/home/u", Err("ENOENT")),
        ]);
        held.extend(names.iter().map(|name| (format!("/tmp/{name}"), Err("EACCES"))));
        let inventory = look(FakeHost {
            dirs: held,
            ..FakeHost::default()
        })
        .await;
        assert_eq!(inventory.pipes_searched, ROOTS);
        assert_eq!(
            inventory.incomplete,
            [
                "named pipes: 7 directories could not be listed: /tmp/d0 (EACCES), /tmp/d1 (EACCES), /tmp/d2 (EACCES), \
                 /tmp/d3 (EACCES), /tmp/d4 (EACCES), and 2 more"
            ]
        );
        // Still incomplete, and the warning says so.
        let caveat = host_ipc_caveat(&inventory);
        assert!(
            caveat.contains(" The check was incomplete: named pipes: 7 directories "),
            "{caveat}"
        );
        assert!(caveat.ends_with(", and 2 more."), "{caveat}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn says_where_it_stopped_when_there_are_too_many_entries_to_look_through() {
        let many = (0..=HOST_IPC_PIPE_ENTRIES).map(|i| other(&format!("f{i}"))).collect();
        let inventory = look(FakeHost {
            dirs: dirs([("/run/user/1000", Ok(many))]),
            ..FakeHost::default()
        })
        .await;
        assert_eq!(inventory.pipes_searched, ["/run/user/1000"]);
        let stopped =
            format!("named pipes: the search stopped after {HOST_IPC_PIPE_ENTRIES} entries, in /run/user/1000");
        assert_eq!(inventory.incomplete, [stopped]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn answers_at_its_deadline_with_what_it_had_when_a_read_never_returns() {
        let host = FakeHost {
            dirs: dirs([("/run/user/1000", Ok(vec![fifo("pipe"), Next::Never]))]),
            ..FakeHost::default()
        };
        let options = HostIpcInventoryOptions {
            deadline_ms: Some(50),
            ..reading(host)
        };
        let started = Instant::now();
        let inventory = local(host_ipc_inventory(env, options)).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(found(&inventory), [("named-pipe", "/run/user/1000/pipe")]);
        assert_eq!(
            inventory.incomplete,
            ["stopped: the inventory's 50 ms deadline passed before the inventory finished"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stops_between_entries_when_the_session_ends_and_says_so() {
        let ended = AbortController::new();
        let signal = ended.signal();
        let end = Next::Do(Rc::new(move || ended.abort(AbortReason::Default)));
        let host = FakeHost {
            dirs: dirs([("/run/user/1000", Ok(vec![fifo("first"), end, fifo("second")]))]),
            ..FakeHost::default()
        };
        let options = HostIpcInventoryOptions {
            signal: Some(signal),
            ..reading(host)
        };
        let inventory = local(host_ipc_inventory(env, options)).await;
        assert_eq!(found(&inventory), [("named-pipe", "/run/user/1000/first")]);
        assert_eq!(
            inventory.incomplete,
            ["stopped: the session ended first while named pipes were looked for, in /run/user/1000"]
        );
    }

    /// A host whose permission checks fail in a way nobody expects.
    struct Broken;

    #[async_trait(?Send)]
    impl HostIpcReads for Broken {
        async fn read_file(&self, _: &str) -> Result<String> {
            let listening = "0000000000000001: 00000002 00000000 00010000 0001 01  101 /run/s";
            Ok(format!("{UNIX_HEADER}\n{listening}\n"))
        }

        fn readdir(&self, _: &str) -> Box<dyn HostIpcEntries> {
            Box::new(FakeEntries(Ok(vec![].into_iter())))
        }

        async fn writable(&self, _: &str) -> Result<bool> {
            Err(OrreryError::plain("broken"))
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn turns_a_failure_it_did_not_expect_into_an_incomplete_answer() {
        assert_eq!(look(Broken).await.incomplete, ["the inventory failed (broken)"]);
    }
}

mod the_caveat {
    use super::*;

    const SCOPE: &str = "Searched from the Orrery daemon: unix sockets (abstract ones, and path ones the daemon's user \
        may open for writing) and TCP listeners in the daemon's network namespace, and named pipes the daemon's user \
        may write under /run/user/1000, /tmp (3 levels, 20000 entries at most). Not searched: named pipes elsewhere, \
        UDP, and connections the agent inherited.";

    fn caveat(endpoints: &[(HostIpcKind, String)], incomplete: &[&str]) -> String {
        let endpoints = endpoints.iter().cloned();
        host_ipc_caveat(&HostIpcInventory {
            endpoints: endpoints.map(|(kind, name)| HostIpcEndpoint { kind, name }).collect(),
            pipes_searched: vec!["/run/user/1000".into(), "/tmp".into()],
            incomplete: incomplete.iter().map(|what| (*what).to_owned()).collect(),
        })
    }

    #[test]
    fn says_exactly_that_none_was_detected_that_isolation_has_not_been_verified_and_what_it_measured() {
        assert_eq!(
            caveat(&[], &[]),
            format!(
                "None detected at startup; isolation has not been verified. No potential host communication endpoint \
                 was observed from the Orrery daemon where it looked; sandbox reachability was not tested. {SCOPE}"
            )
        );
    }

    #[test]
    fn names_what_it_found_as_potential_endpoints_observed_from_the_daemon_a_few_by_name() {
        let endpoints: Vec<_> = (0..10)
            .map(|i| (HostIpcKind::UnixSocket, format!("/run/s{i}")))
            .collect();
        let named: Vec<_> = (0..8).map(|i| format!("unix-socket /run/s{i}")).collect();
        assert_eq!(
            caveat(&endpoints, &[]),
            format!(
                "10 potential host communication endpoints observed from the Orrery daemon at startup; sandbox \
                 reachability was not tested: {}, and 2 more. A command Codex runs may be able to use them without a \
                 tool call Orrery's hook sees. This is an inventory, not isolation: it can miss inherited connections \
                 and endpoints made later. {SCOPE}",
                named.join(", ")
            )
        );
        let one = caveat(&endpoints[..1], &["TCP: /proc/net/tcp6 could not be read (EACCES)"]);
        assert!(
            one.starts_with("1 potential host communication endpoint observed "),
            "{one}"
        );
        assert!(one.contains(": unix-socket /run/s0. "), "{one}");
        let incomplete = " The check was incomplete: TCP: /proc/net/tcp6 could not be read (EACCES).";
        assert!(one.ends_with(incomplete), "{one}");
    }

    #[test]
    fn names_each_kind_it_found_as_it_was_found_a_socket_and_a_named_pipe_alike() {
        let both = caveat(
            &[
                (HostIpcKind::UnixSocket, "/run/user/1000/listening.sock".into()),
                (HostIpcKind::NamedPipe, "/run/user/1000/pipe".into()),
            ],
            &[],
        );
        assert_eq!(
            both,
            format!(
                "2 potential host communication endpoints observed from the Orrery daemon at startup; sandbox \
                 reachability was not tested: unix-socket /run/user/1000/listening.sock, named-pipe \
                 /run/user/1000/pipe. A command Codex runs may be able to use them without a tool call Orrery's hook \
                 sees. This is an inventory, not isolation: it can miss inherited connections and endpoints made \
                 later. {SCOPE}"
            )
        );
    }
}

#[test]
fn reads_the_tables_as_typescript_does() {
    /// The case's tables, and no directory with anything in it.
    struct Given(HashMap<String, String>);

    #[async_trait(?Send)]
    impl HostIpcReads for Given {
        async fn read_file(&self, path: &str) -> Result<String> {
            self.0.get(path).cloned().ok_or_else(|| errno("ENOENT"))
        }

        fn readdir(&self, _: &str) -> Box<dyn HostIpcEntries> {
            Box::new(FakeEntries(Ok(vec![].into_iter())))
        }

        async fn writable(&self, path: &str) -> Result<bool> {
            Ok(path != "/closed")
        }
    }

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let runtime = runtime.expect("a runtime");
    orrery_vectors::load("guards/host-probes.inventory").check(|case| {
        let input: Value = case.input();
        let files = orrery_js::json::from_value(input["files"].clone()).expect("files");
        let env = |name: &str| input["env"][name].as_str().map(str::to_owned);
        let inventory = runtime.block_on(local(host_ipc_inventory(env, reading(Given(files)))));
        let endpoints = found(&inventory)
            .into_iter()
            .map(|(kind, name)| json!({ "kind": kind, "name": name }));
        Answer::json(&json!({
            "inventory": {
                "endpoints": endpoints.collect::<Vec<_>>(),
                "pipesSearched": inventory.pipes_searched,
                "incomplete": inventory.incomplete,
            },
            "caveat": host_ipc_caveat(&inventory),
        }))
    });
}

#[cfg(target_os = "linux")]
mod on_this_machine {
    use super::*;
    use common::Dir;
    use orrery_base::node_path::{join, relative};

    /// The real reads over a fixture: directories in it are read as they are, a directory holding it
    /// shows only the way down to it, and any other directory is empty, so what else is on the
    /// machine (another user's unreadable directories under /tmp, say: #1084) cannot change what the
    /// named pipe search finds or could not list. The machine's own sockets and TCP listeners are
    /// still in the answer, so the tests look for theirs among them.
    struct Within(String);

    fn within(path: &str, dir: &str) -> bool {
        let rel = relative(dir, path);
        rel.is_empty() || (rel != ".." && !rel.starts_with("../") && !rel.starts_with('/'))
    }

    #[async_trait(?Send)]
    impl HostIpcReads for Within {
        async fn read_file(&self, path: &str) -> Result<String> {
            HostIpcHostReads.read_file(path).await
        }

        fn readdir(&self, path: &str) -> Box<dyn HostIpcEntries> {
            if within(path, &self.0) {
                return HostIpcHostReads.readdir(path);
            }
            if !within(&self.0, path) {
                return Box::new(FakeEntries(Ok(vec![].into_iter())));
            }
            Box::new(WayDown {
                entries: HostIpcHostReads.readdir(path),
                path: path.to_owned(),
                fixture: self.0.clone(),
            })
        }

        async fn writable(&self, path: &str) -> Result<bool> {
            HostIpcHostReads.writable(path).await
        }
    }

    struct WayDown {
        entries: Box<dyn HostIpcEntries>,
        path: String,
        fixture: String,
    }

    #[async_trait(?Send)]
    impl HostIpcEntries for WayDown {
        async fn next(&mut self) -> Result<Option<HostIpcEntry>> {
            while let Some(entry) = self.entries.next().await? {
                if entry.r#type == HostIpcEntryType::Dir && within(&self.fixture, &join(&[&self.path, &entry.name])) {
                    return Ok(Some(entry));
                }
            }
            Ok(None)
        }
    }

    async fn look_within(fixture: String, runtime: &str, home: &str) -> HostIpcInventory {
        let env = |name: &str| match name {
            "XDG_RUNTIME_DIR" => Some(runtime.to_owned()),
            "HOME" => Some(home.to_owned()),
            _ => None,
        };
        local(host_ipc_inventory(env, reading(Within(fixture)))).await
    }

    fn mkfifo(path: &str) {
        let made = std::process::Command::new("mkfifo").arg(path).status().expect("mkfifo");
        assert!(made.success());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn finds_a_socket_listening_and_a_named_pipe_it_may_write_not_a_pipe_reached_only_by_a_link_once_each() {
        let dir = Dir::new();
        // Home holds the runtime directory, so what is in it is under two roots; the link's target is
        // under neither, and outside what the reads show.
        let runtime = dir.mkdir("home/runtime");
        let (home, elsewhere) = (dir.at("home"), dir.mkdir("elsewhere"));
        let socket = format!("{runtime}/listening.sock");
        let _server = std::os::unix::net::UnixListener::bind(&socket).expect("a listener");
        let (pipe, linked) = (format!("{runtime}/pipe"), format!("{elsewhere}/linked"));
        mkfifo(&pipe);
        mkfifo(&linked);
        let link = dir.link(&linked, "home/runtime/link");
        let inventory = look_within(home.clone(), &runtime, &home).await;
        let found = found(&inventory);
        assert!(found.contains(&("unix-socket", &socket)));
        // Found under the runtime directory and under home both, and named once.
        assert_eq!(found.iter().filter(|at| **at == ("named-pipe", &pipe)).count(), 1);
        assert!(found.iter().all(|(_, name)| *name != link && *name != linked));
        assert_eq!(
            inventory.pipes_searched,
            [&runtime, "/tmp", "/var/tmp", "/dev/shm", &home]
        );
        // The named pipe search was complete (this host's socket tables are not the fixture's to vouch for).
        let others = |entry: &&String| !entry.starts_with("unix sockets") && !entry.starts_with("TCP");
        assert_eq!(inventory.incomplete.iter().find(others), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn names_a_missing_home_as_a_directory_it_could_not_list() {
        let dir = Dir::new();
        let (runtime, home) = (dir.mkdir("runtime"), dir.at("missing-home"));
        let inventory = look_within(dir.path().to_owned(), &runtime, &home).await;
        assert_eq!(
            inventory.pipes_searched,
            [&runtime, "/tmp", "/var/tmp", "/dev/shm", &home]
        );
        let pipes = inventory
            .incomplete
            .iter()
            .filter(|entry| entry.starts_with("named pipes"));
        let unlisted = format!("named pipes: 1 directory could not be listed: {home} (ENOENT)");
        assert_eq!(pipes.collect::<Vec<_>>(), [&unlisted]);
        assert!(host_ipc_caveat(&inventory).contains("The check was incomplete: "));
    }

    /// More entries than are read at once.
    #[tokio::test(flavor = "current_thread")]
    async fn reads_a_long_directory_to_its_end() {
        let dir = Dir::new();
        for i in 0..200 {
            dir.write(&format!("file{i}"), "");
        }
        mkfifo(&dir.at("pipe"));
        let mut entries = HostIpcHostReads.readdir(dir.path());
        let (mut files, mut pipes) = (0, 0);
        while let Some(entry) = entries.next().await.expect("readable") {
            match entry.r#type {
                HostIpcEntryType::Fifo => pipes += 1,
                HostIpcEntryType::Other => files += 1,
                HostIpcEntryType::Dir => panic!("{entry:?}"),
            }
        }
        assert_eq!((files, pipes), (200, 1));
        assert_eq!(entries.next().await.expect("still at its end"), None);
    }
}
