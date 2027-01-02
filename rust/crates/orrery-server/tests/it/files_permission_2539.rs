//! Who may read a file of a run's workspace (#2539), over HTTP: `files.read` beside seeing the run,
//! where an artifact needs `artifacts.read` as before. From
//! packages/daemon/test/files-permission-2539.test.ts, whose other cases are in
//! crates/orrery-auth/tests/it/files_permission_2539.rs.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, json};
use orrery_core::features::only_features;
use orrery_js::json::{from_value, stringify};
use orrery_reads::files::WorkspaceFileOptions;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::files_workspace_2539::this_machine;
use crate::security_harness::{Extra, Harness, Work, harness_with, issue, issue_only};
use crate::support::run;

const FLAG: &str = "remote-files";

struct Files {
    h: Harness,
    _dir: TempDir,
}

impl Files {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("ws")).unwrap();
        std::fs::write(dir.path().join("ws").join("a.txt"), "text").unwrap();
        let named = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let copies = Snapshots::new(named("copies"), SnapshotOptions::default());
        let extra = Extra {
            work: Work {
                cwd: Some(named("ws")),
                hosts: vec![Rc::new(this_machine())],
                files: Some(WorkspaceFileOptions {
                    refuse: Vec::new(),
                    named: None,
                    copies: Rc::new(copies),
                    delegated: None,
                }),
                ..Work::default()
            },
            ..Extra::default()
        };
        let h = harness_with(extra).await;
        h.put_artifact("art", &h.runs.alice, "spec").await;
        Files { h, _dir: dir }
    }

    /// The code `files.stat` is refused with, or that the file is served.
    async fn answer(&self, token: &str, named: &Json) -> String {
        let body = self.h.rpc(token, "files.stat", json!({ "ref": named })).await;
        match body.get("error") {
            Some(error) => error["code"].as_str().unwrap().to_owned(),
            None => {
                assert!(body["result"].get("file").is_some(), "{body}");
                "served".to_owned()
            }
        }
    }

    async fn given(&self, permissions: &[Permission]) -> String {
        let issued = issue_only(&self.h.credentials, "alice", permissions, RunScope::Owned);
        issued.await.token
    }
}

fn a(run_id: &str) -> Json {
    json!({ "kind": "workspace", "runId": run_id, "path": "a.txt" })
}

fn recorded() -> Json {
    json!({ "kind": "artifact", "artifactId": "art" })
}

#[test]
fn refuses_a_client_credential_from_before_the_grant_and_lets_a_new_one_read_the_runs_it_may_see() {
    run(async {
        let _on = only_features(&[FLAG]);
        let f = Files::new().await;
        let old = {
            let _off = only_features(&[]);
            issue(&f.h.credentials, "alice", PresetName::Client).await.token
        };
        let (runs, tokens) = (&f.h.runs, &f.h.tokens);
        assert_eq!(f.answer(&old, &a(&runs.alice)).await, "AUTH_FORBIDDEN");
        // What it could read, it still can.
        assert_eq!(f.answer(&old, &recorded()).await, "served");
        assert_eq!(f.answer(&tokens.alice, &a(&runs.alice)).await, "served");
        for run_id in [&runs.bob, &runs.legacy, "run_nothing"] {
            assert_eq!(f.answer(&tokens.alice, &a(run_id)).await, "FILE_NOT_FOUND", "{run_id}");
        }
        assert_eq!(f.answer(&tokens.owner, &a(&runs.bob)).await, "served");
        // Without the grant it is the same whether the run is there, and whose it is.
        let mut refused = HashSet::new();
        for run_id in [&runs.alice, &runs.bob, "run_nothing"] {
            let params = json!({ "ref": a(run_id) });
            let answer = f.h.send(Some(&old), "files.stat", params, &[]).await;
            refused.insert((answer.status, stringify(&answer.json())));
        }
        assert_eq!(refused.len(), 1, "{refused:?}");
        f.h.close().await;
    });
}

#[test]
fn asks_for_the_grants_of_the_kind_that_is_named_and_those_only() {
    run(async {
        let _on = only_features(&[FLAG]);
        let f = Files::new().await;
        let (served, refused) = ("served", "AUTH_FORBIDDEN");
        use Permission::{ArtifactsRead, FilesRead, RunsRead};
        for (permissions, workspace, artifact) in [
            (&[RunsRead, FilesRead][..], served, refused),
            (&[RunsRead, ArtifactsRead], refused, served),
            (&[FilesRead], refused, refused),
            (&[FilesRead, ArtifactsRead], refused, served),
            (&[RunsRead], refused, refused),
            (&[RunsRead, FilesRead, ArtifactsRead], served, served),
        ] {
            let token = f.given(permissions).await;
            assert_eq!(
                [
                    f.answer(&token, &a(&f.h.runs.alice)).await,
                    f.answer(&token, &recorded()).await
                ],
                [workspace, artifact],
                "{permissions:?}"
            );
            let hello = json!({ "client": "test", "protocol": { "major": 2, "minor": 195 } });
            let hello = f.h.rpc(&token, "hello", hello).await;
            let methods: Vec<String> = from_value(hello["result"]["methods"].clone()).unwrap();
            assert_eq!(
                methods.iter().any(|method| method == "files.read"),
                [workspace, artifact].contains(&served),
                "{permissions:?}"
            );
        }
        let legacy = a(&f.h.runs.legacy);
        assert_eq!(f.answer(&f.h.tokens.viewer, &legacy).await, "AUTH_FORBIDDEN");
        f.h.close().await;
    });
}

#[test]
fn stops_at_the_next_piece_when_the_credential_is_revoked() {
    run(async {
        let _on = only_features(&[FLAG]);
        let f = Files::new().await;
        let issued = issue(&f.h.credentials, "alice", PresetName::Client).await;
        let named = a(&f.h.runs.alice);
        let body = f.h.rpc(&issued.token, "files.stat", json!({ "ref": named })).await;
        let hash = &body["result"]["file"]["contentHash"];
        let piece = json!({ "ref": named, "contentHash": hash, "offset": 0, "length": 2 });
        let first = f.h.rpc(&issued.token, "files.read", piece.clone()).await;
        assert_eq!(first.get("error"), None, "{first}");
        assert!(f.h.credentials.revoke(&issued.credential.id).await.unwrap());
        let next = f.h.rpc(&issued.token, "files.read", piece).await;
        assert_eq!(next["error"]["code"], "AUTH_INVALID");
        f.h.close().await;
    });
}

#[test]
fn writes_down_who_asked_for_a_run_they_may_not_see_and_for_which() {
    run(async {
        let _on = only_features(&[FLAG]);
        let f = Files::new().await;
        f.h.audit.records.borrow_mut().clear();
        f.answer(&f.h.tokens.alice, &a(&f.h.runs.bob)).await;
        let mut records = f.h.audited();
        records.retain(|record| record["operation"] == "files.stat");
        assert_eq!(records.len(), 1, "{records:#?}");
        assert_includes(
            &records[0],
            json!({ "event": "authz.denied", "outcome": "denied", "reason": "file-not-visible" }),
        );
        // Not the path: nothing was looked up, so what it might give away is not known.
        assert_eq!(records[0]["target"], json!({ "runId": f.h.runs.bob }));
        f.h.close().await;
    });
}
