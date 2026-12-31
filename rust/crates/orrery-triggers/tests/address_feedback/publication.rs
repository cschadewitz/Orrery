//! Publication of the run's own candidate, from the end of
//! packages/engine/test/address-feedback-e2e-1852.test.ts: the run's artifacts as it recorded them,
//! against the real upstream.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, json, system_clock};
use orrery_model::{Artifact, FeedbackBatch, FeedbackBinding, FeedbackEffectIntent, FeedbackReasonCode};
use orrery_store::{EffectOutbox, EffectState, InMemoryDurableInbox, feedback_effect_record_schema};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use orrery_triggers::address_feedback::FEEDBACK_VERIFY_KIND;
use orrery_triggers::address_feedback_candidate::FEEDBACK_CANDIDATE_KIND;
use orrery_triggers::github::read_client::GitHubPullRequestState;
use orrery_triggers::publish::comment_publisher::{
    CommentCreateResult, CommentListResult, CommentTarget, FeedbackCommentPort, FeedbackCommentReviewer, ListedComment,
};
use orrery_triggers::publish::evidence::feedback_run_evidence;
use orrery_triggers::publish::gates::{
    FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE, FeedbackGateInput, FeedbackGateLimits, FeedbackGateOptions,
    FeedbackPublicationEvidence, check_feedback_publication_gates,
};
use orrery_triggers::publish::git_publisher::{FeedbackPushIntent, PublishResult, spawn_git};
use orrery_triggers::publish::publication::{
    FeedbackPublication, FeedbackPublicationOptions, FeedbackPublicationResult, FeedbackPublicationSource,
    FeedbackPublisher as _, FeedbackPushPlace, FeedbackRunEnd, FeedbackRunEndStatus, FeedbackRunEvidence,
    feedback_effect_ids,
};
use orrery_triggers::router::FeedbackPullRequestFacts;
use pretty_assertions::assert_eq;
use url::Url;

use crate::run_fixture::{Ended, Fixture, Options, PR_REF, fixture, prepare, script, verify};
use crate::support::*;

const PUBLISHER: i64 = 5002;
const OUTBOX: &str = "github-7001";

/// What publication reads.
struct Source {
    binding: FeedbackBinding,
    evidence: Option<FeedbackRunEvidence>,
    place: FeedbackPushPlace,
}

fn pull_request() -> FeedbackPullRequestFacts {
    FeedbackPullRequestFacts {
        repository_id: 7001,
        pr_number: 42,
        pr_node_id: "PR_42".to_owned(),
        state: GitHubPullRequestState::Open,
        draft: false,
        head_repository_id: Some(7001),
        head_branch: "feature/login".to_owned(),
        default_branch: "main".to_owned(),
        label_ids: Vec::new(),
    }
}

#[async_trait(?Send)]
impl FeedbackPublicationSource for Source {
    async fn binding(&self, _: &str) -> Result<Option<FeedbackBinding>> {
        Ok(Some(self.binding.clone()))
    }
    async fn profile_digest(&self, _: &FeedbackBinding) -> Result<String> {
        Ok(digest("d"))
    }
    async fn evidence(&self, _: &str, _: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        Ok(self.evidence.clone())
    }
    async fn pull_request(&self, _: i64, _: i64) -> Result<FeedbackPullRequestFacts> {
        Ok(pull_request())
    }
    async fn reviewers(&self, _: &FeedbackBatch) -> Result<Vec<FeedbackCommentReviewer>> {
        Ok(vec![FeedbackCommentReviewer {
            id: 5001,
            login: "reviewer".to_owned(),
        }])
    }
    async fn secret_values(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn publisher_token(&self, _: &FeedbackBinding, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn publisher_account_id(&self, _: &FeedbackBinding) -> Result<i64> {
        Ok(PUBLISHER)
    }
    async fn push_target(&self, _: &FeedbackBinding, _: &str) -> Result<FeedbackPushPlace> {
        Ok(self.place.clone())
    }
}

/// The pull request's comments.
#[derive(Default)]
struct Comments(RefCell<Vec<String>>);

#[async_trait(?Send)]
impl FeedbackCommentPort for Comments {
    async fn create(&self, _: CommentTarget, body: &str) -> Result<CommentCreateResult> {
        let mut comments = self.0.borrow_mut();
        comments.push(body.to_owned());
        Ok(CommentCreateResult::Created {
            comment_id: comments.len() as i64,
        })
    }

    async fn list(&self, _: CommentTarget) -> Result<CommentListResult> {
        let comments = self.0.borrow();
        let listed = (1..).zip(comments.iter()).map(|(id, body)| ListedComment {
            id,
            body: body.clone(),
            author_id: Some(PUBLISHER),
        });
        Ok(CommentListResult::Listed {
            comments: listed.collect(),
            complete: true,
        })
    }
}

struct Published {
    evidence: FeedbackRunEvidence,
    result: FeedbackPublicationResult,
    /// The push as the outbox has it.
    intent: FeedbackPushIntent,
    recorded: (EffectState, Option<Json>),
    comments: Vec<String>,
    objects_dir: String,
    scratch: TempWorkspace,
}

/// Publish what the run recorded, as `rewrite` makes it.
async fn publish(f: &Fixture, ended: &Ended, rewrite: impl Fn(&mut Artifact)) -> Published {
    let mut artifacts: Vec<Artifact> = ended.state.artifacts.values().cloned().collect();
    artifacts.iter_mut().for_each(rewrite);
    let run_id = &ended.state.run.id;
    let evidence = feedback_run_evidence(&f.batch, run_id, &artifacts, ended.state.steps.values());
    let evidence = evidence.expect("the run's evidence");
    let common = git(&ended.cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let objects_dir = Path::new(&common).join("objects").to_str().unwrap().to_owned();
    let source = Source {
        binding: f.source.0.borrow().binding.clone(),
        evidence: Some(evidence.clone()),
        place: FeedbackPushPlace {
            remote_url: Url::from_file_path(&f.upstream).unwrap().into(),
            objects_dir: objects_dir.clone(),
        },
    };
    let comments: Rc<Comments> = Rc::default();
    let scratch = TempWorkspace::new();
    let outbox = EffectOutbox::new(Rc::new(InMemoryDurableInbox::new(feedback_effect_record_schema, None)));
    let publication = FeedbackPublication::new(FeedbackPublicationOptions {
        outbox: outbox.clone(),
        outbox_id: OUTBOX.to_owned(),
        source: Rc::new(source),
        comments: comments.clone(),
        effect_key: vec![7; 32],
        scratch_root: scratch.path().to_str().unwrap().to_owned(),
        write_options: None,
        git: spawn_git(),
        gates: FeedbackGateLimits::default(),
        clock: system_clock(),
    });
    let end = FeedbackRunEnd {
        batch: f.batch.clone(),
        run_id: run_id.clone(),
        status: FeedbackRunEndStatus::Completed,
    };
    let result = publication.publish(end).await.unwrap();
    let push = outbox.get(OUTBOX, &feedback_effect_ids(&f.batch.batch_id).push).await;
    let push = push.unwrap().expect("a push in the outbox");
    let FeedbackEffectIntent::Push(intent) = push.intent else {
        panic!("a push has a push's intent")
    };
    Published {
        evidence,
        result,
        intent,
        recorded: (
            push.state,
            push.outcome.map(|outcome| orrery_js::json::to_value(&outcome)),
        ),
        comments: comments.0.take(),
        objects_dir,
        scratch,
    }
}

impl Published {
    fn push(&self) -> &PublishResult {
        self.result.push.as_ref().expect("a push")
    }

    /// The push is held because the evidence is only provisional, and the comment says no more.
    #[track_caller]
    fn assert_held_as_provisional(&self, f: &Fixture, ended: &Ended) {
        // The candidate is read, and said not to be publication authority.
        let FeedbackPublicationEvidence {
            candidate,
            inputs_bound,
            ..
        } = &self.evidence.publication;
        assert_eq!(candidate.as_ref().unwrap().commit, ended.commit());
        assert!(!inputs_bound);
        assert_eq!(self.push().state, EffectState::Held);
        assert_includes(&self.push().outcome, json!({ "reason": "verify-provisional" }));
        assert_eq!(git(&f.upstream, &["rev-parse", PR_REF]), f.head);
        let [comment] = &self.comments[..] else {
            panic!("one comment: {:?}", self.comments)
        };
        for claim in ["Verification", "passed"] {
            assert!(!comment.contains(claim), "{comment}");
        }
    }
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn holds_the_candidate_as_verify_provisional_nothing_pushed_no_verification_claimed() {
    local(async {
        let f = fixture(Options::default());
        let ended = f.run().await;
        ended.assert_status("completed");
        assert_includes(&ended.candidate, json!({ "v": 2, "assurance": "provisional" }));
        let published = publish(&f, &ended, |_| {}).await;
        published.assert_held_as_provisional(&f, &ended);
        assert!(published.result.complete);
        assert_eq!(published.result.reason, Some(FeedbackReasonCode::VerifyProvisional));
        assert_eq!(published.recorded.0, EffectState::Held);
        assert_includes(&published.recorded.1, json!({ "reason": "verify-provisional" }));
        let comment = &published.comments[0];
        assert!(
            comment.contains("No commit was pushed (`verify-provisional`)."),
            "{comment}"
        );

        // Provisional is the only refusal: once the inputs are bound (and the receipts carry the
        // input-bound assurance that binding would give them), every other gate passes this real
        // candidate.
        let mut evidence = published.evidence.publication.clone();
        evidence.inputs_bound = true;
        for receipt in &mut evidence.verify {
            receipt.assurance = Some(FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE.to_owned());
            receipt.inputs = Some(digest("9"));
        }
        let binding = f.source.0.borrow().binding.clone();
        let input = FeedbackGateInput {
            intent: &published.intent,
            batch: &f.batch,
            binding: &binding,
            profile_digest: &digest("d"),
            pr: &pull_request(),
            evidence: &evidence,
            secrets: &|| Box::pin(async { Ok(Vec::new()) }),
            objects_dir: &published.objects_dir,
        };
        let options = FeedbackGateOptions {
            scratch_root: published.scratch.path().to_str().unwrap(),
            git: spawn_git(),
            limits: FeedbackGateLimits::default(),
        };
        let refusal = check_feedback_publication_gates(&input, &options).await.unwrap();
        assert_eq!(refusal, None);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn holds_an_unmarked_candidate_from_unmarked_receipts_the_same_way() {
    local(async {
        let f = fixture(Options::default());
        let ended = f.run().await;
        let published = publish(&f, &ended, |artifact| {
            let is_candidate = artifact.kind == FEEDBACK_CANDIDATE_KIND;
            if is_candidate || artifact.kind == FEEDBACK_VERIFY_KIND {
                artifact.data.shift_remove("assurance").expect("an assurance");
            }
            if is_candidate {
                artifact.data.insert("v".to_owned(), json!(1));
            }
        });
        published.await.assert_held_as_provisional(&f, &ended);
    });
}

/// Verify on bound inputs (#2150), where the host offers it: a Linux host whose system bubblewrap may
/// make a user namespace. `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow)
/// makes its absence a failure.
mod on_bound_inputs {
    use std::fs;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread::JoinHandle;

    use orrery_js::{buffer, regexp};
    use orrery_triggers::verify_inputs::{
        FeedbackVerifyHostRoot, FeedbackVerifyIsolation, system_feedback_verify_isolation,
    };
    use pretty_assertions::assert_eq;
    use sha2::{Digest as _, Sha512};
    use tempfile::TempDir;

    use super::*;

    /// The npm that comes with the Node of the tests, so it is in the toolchain.
    fn npm() -> &'static str {
        static NPM: OnceLock<String> = OnceLock::new();
        NPM.get_or_init(|| {
            let install = Path::new(node()).ancestors().nth(2).unwrap();
            let npm = install.join("lib/node_modules/npm/bin/npm-cli.js");
            npm.to_str().unwrap().to_owned()
        })
    }

    /// A project locked to one dependency, and an npm cache that holds it.
    struct DependencyProject {
        cache: TempDir,
        files: Vec<(&'static str, String)>,
    }

    /// The cache is filled from a registry on loopback, which is gone when this returns. It is outside
    /// the system's temporary directory, which a verify command's namespace covers.
    fn dependency_project() -> DependencyProject {
        let cache = tempfile::Builder::new()
            .prefix("orrery-feedback-npm-cache-")
            .tempdir_in("/var/tmp")
            .unwrap();
        let dir = TempWorkspace::new();
        dir.write("package/package.json", r#"{ "name": "dep", "version": "1.0.0" }"#);
        dir.write("package/index.js", "module.exports = \"parseArgs\";\n");
        let run = |program: &str, args: &[&str], cwd: &Path| {
            let output = Command::new(program).args(args).current_dir(cwd).output().unwrap();
            assert!(output.status.success(), "{program} {args:?}: {output:?}");
        };
        run("tar", &["-czf", "dep.tgz", "package"], dir.path());
        let registry = Registry::serve(fs::read(dir.join("dep.tgz")).unwrap());

        let manifest = json!({ "name": "project", "private": true, "dependencies": { "dep": "1.0.0" } }).to_string();
        dir.write("project/package.json", &manifest);
        let from = format!("--registry={}", registry.url);
        let cache_dir = cache.path().to_str().unwrap();
        let args = [npm(), "install", "--no-audit", "--no-fund", "--cache", cache_dir, &from];
        run(node(), &args, &dir.join("project"));
        let lock = fs::read_to_string(dir.join("project/package-lock.json")).unwrap();
        DependencyProject {
            cache,
            files: vec![
                ("package.json", manifest),
                ("package-lock.json", lock),
                (".gitignore", ".cache/\nnode_modules/\n".to_owned()),
            ],
        }
    }

    /// An npm registry of one package, on a thread of its own until it is dropped.
    struct Registry {
        url: String,
        port: u16,
        is_closing: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Registry {
        fn serve(tarball: Vec<u8>) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let url = format!("http://127.0.0.1:{port}/");
            let integrity = format!("sha512-{}", buffer::to_base64(&Sha512::digest(&tarball)));
            let dist = json!({ "tarball": format!("{url}dep.tgz"), "integrity": integrity });
            let package = json!({
                "name": "dep",
                "dist-tags": { "latest": "1.0.0" },
                "versions": { "1.0.0": { "name": "dep", "version": "1.0.0", "dist": dist } },
            });
            let is_closing = Arc::new(AtomicBool::new(false));
            let closing = is_closing.clone();
            let thread = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if closing.load(Ordering::SeqCst) {
                        return;
                    }
                    answer_npm(stream.unwrap(), &tarball, &package.to_string());
                }
            });
            Registry {
                url,
                port,
                is_closing,
                thread: Some(thread),
            }
        }
    }

    /// One request of npm's, whose head is all there is to it.
    fn answer_npm(mut stream: TcpStream, tarball: &[u8], package: &str) {
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let Some(Ok(request)) = lines.next() else { return };
        while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
        let (media, body) = if request.starts_with("GET /dep.tgz ") {
            ("application/octet-stream", tarball)
        } else {
            ("application/json", package.as_bytes())
        };
        let length = body.len();
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {media}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        );
        // npm may have gone.
        let _ = stream.write_all(&[head.as_bytes(), body].concat());
    }

    impl Drop for Registry {
        fn drop(&mut self) {
            self.is_closing.store(true, Ordering::SeqCst);
            // Wakes the thread, which then sees that it is over.
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            let _ = self.thread.take().map(JoinHandle::join);
        }
    }

    async fn offered() -> Option<Rc<FeedbackVerifyIsolation>> {
        // The toolchain is the install directory of the Node that runs the vectors.
        let install = Path::new(node())
            .ancestors()
            .nth(2)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let isolation = system_feedback_verify_isolation(&[install], &[]).await.unwrap();
        let required = std::env::var("ORRERY_REQUIRE_VERIFY_ISOLATION").is_ok_and(|value| value == "1");
        assert!(
            isolation.is_some() || !required,
            "bound verify inputs are required on this host and not offered"
        );
        isolation.map(Rc::new)
    }

    #[test]
    fn verifies_the_bound_snapshot_records_input_bound_evidence_and_publication_pushes_exactly_it() {
        local(async {
            let Some(isolation) = offered().await else { return };
            let f = fixture(Options {
                isolation: Some(isolation),
                ..Options::default()
            });
            let ended = f.run().await;
            ended.assert_status("completed");
            // Prepare in the run's checkout, then prepare and verify on the bound work directory.
            f.assert_commands(&[prepare(), prepare(), verify()]);
            let work = format!("{}.verify/work", ended.cwd);
            assert_eq!(*f.ran.cwds.borrow(), [ended.cwd.clone(), work.clone(), work.clone()]);
            let tree = ended.candidate.as_ref().unwrap()["tree"].clone();
            let receipt = ended.receipt();
            assert_includes(
                &receipt,
                json!({
                    "argv": verify(),
                    "tree": tree,
                    "treeAfter": tree,
                    "exitCode": 0,
                    "assurance": "input-bound",
                    "inputs": {
                        "tree": tree,
                        "prepare": [prepare()],
                        "env": { "HOME": "/orrery/home", "TMPDIR": "/tmp", "LANG": "C.UTF-8" },
                        "network": "none",
                    },
                }),
            );
            let inputs = &receipt["inputs"];
            assert!(regexp!("^sha256:[0-9a-f]{64}$").test(inputs["work"].as_str().unwrap()));
            assert!(inputs["env"]["PATH"].is_string());
            assert!(inputs["isolation"].as_str().unwrap().starts_with("bubblewrap "));
            let step = ended
                .state
                .steps
                .values()
                .find(|step| step.node_id == "verify")
                .unwrap();
            assert_includes(
                &step.result.as_ref().unwrap().data,
                json!({ "passed": true, "assurance": "input-bound", "inputs": inputs }),
            );
            assert_includes(&ended.candidate, json!({ "v": 2, "assurance": "input-bound" }));
            // The bound work directory is gone; the run's checkout and HEAD are as they were.
            let gone = fs::read_to_string(Path::new(&work).join("src.txt")).unwrap_err();
            assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
            assert_eq!(git(&ended.cwd, &["rev-parse", "HEAD"]), f.head);

            let published = publish(&f, &ended, |_| {}).await;
            let evidence = &published.evidence.publication;
            assert!(evidence.inputs_bound);
            let assurances = evidence.verify.iter().map(|receipt| receipt.assurance.as_deref());
            assert_eq!(assurances.collect::<Vec<_>>(), [Some("input-bound")]);
            assert!(published.result.complete);
            assert_eq!(published.push().state, EffectState::Success);
            assert_eq!(git(&f.upstream, &["rev-parse", PR_REF]), ended.commit());
            assert_eq!(published.comments.len(), 1);
        });
    }

    #[test]
    fn a_verify_command_reads_the_snapshot_but_never_writes_it() {
        local(async {
            let Some(isolation) = offered().await else { return };
            let tries = script(
                "try{require('fs').writeFileSync('src.txt','x');process.exit(5)}catch(e){process.exit(e.code==='EROFS'\
                 &&require('fs').readFileSync('src.txt','utf8').includes('parseArgs')?0:6)}",
            );
            let f = fixture(Options {
                isolation: Some(isolation),
                verify: vec![tries],
                ..Options::default()
            });
            let ended = f.run().await;
            assert_includes(
                &ended.report,
                json!({ "verifyPassed": true, "verify": [{ "exitCode": 0 }] }),
            );
            assert_includes(&ended.candidate, json!({ "assurance": "input-bound" }));
        });
    }

    #[test]
    fn verifies_a_repository_with_dependencies_an_offline_install_then_a_check_that_writes_beside_them() {
        local(async {
            let Some(host) = offered().await else { return };
            let project = dependency_project();
            let cache = project.cache.path().to_str().unwrap();
            let npm = [node(), npm(), "ci", "--offline", "--ignore-scripts", "--cache", cache];
            let install = npm.map(str::to_owned).to_vec();
            // As vite does: a temporary directory in node_modules, whatever the rest of it is.
            let check = script(
                "const fs=require('fs');fs.writeFileSync('node_modules/.tool-temp/t','');\
                 try{fs.writeFileSync('node_modules/dep/x','');process.exit(5)}catch{}\
                 process.exit(fs.readFileSync('src.txt','utf8').includes(require('dep'))?0:3)",
            );
            let mut with_store = (*host).clone();
            with_store.host_roots.push(FeedbackVerifyHostRoot {
                path: cache.to_owned(),
                link: None,
            });
            let options = |scratch: &[&str]| Options {
                isolation: Some(Rc::new(FeedbackVerifyIsolation {
                    scratch: scratch.iter().map(|&path| path.to_owned()).collect(),
                    ..with_store.clone()
                })),
                files: project.files.clone(),
                prepare: install.clone(),
                verify: vec![check.clone(), check.clone()],
                ..Options::default()
            };

            let scratch = ["node_modules/.tool-temp"];
            let f = fixture(options(&scratch));
            let ended = f.run().await;
            assert_includes(
                &ended.report,
                json!({ "verifyPassed": true, "verify": [{ "exitCode": 0 }, { "exitCode": 0 }] }),
            );
            assert_includes(&ended.candidate, json!({ "assurance": "input-bound" }));
            assert_eq!(ended.commit().len(), 40);
            let checks = ended.report.as_ref().unwrap()["verify"].as_array().unwrap();
            for check in checks {
                let receipt = &ended.state.artifacts[check["artifactId"].as_str().unwrap()];
                let receipt = json!(receipt.data);
                assert_includes(
                    &receipt,
                    json!({
                        "assurance": "input-bound",
                        "inputs": { "scratch": scratch, "prepare": [install], "network": "none" },
                    }),
                );
                let roots = receipt["inputs"]["hostRoots"].as_array().unwrap();
                assert!(roots.iter().any(|root| root == cache), "{roots:?}");
            }
            let published = publish(&f, &ended, |_| {}).await;
            assert!(published.evidence.publication.inputs_bound);
            assert_eq!(published.push().state, EffectState::Success);

            // Without the scratch directory the same check cannot write there: verify does not pass.
            let bare = fixture(options(&[])).run().await;
            assert_includes(
                &bare.report,
                json!({ "verifyPassed": false, "verify": [{ "exitCode": 1 }] }),
            );
            assert_includes(&bare.candidate, json!({ "candidate": null, "reason": "verify-failed" }));
        });
    }

    #[test]
    fn verify_fails_when_a_scratch_directory_would_hide_what_the_snapshot_or_prepare_put_there() {
        local(async {
            let Some(host) = offered().await else { return };
            // Prepare leaves a file in `.cache`; `src.txt` is the snapshot's.
            for (path, message) in [
                (".cache", ".cache is not empty"),
                ("src.txt", "src.txt holds files the snapshot tracks"),
            ] {
                let f = fixture(Options {
                    isolation: Some(Rc::new(FeedbackVerifyIsolation {
                        scratch: vec![path.to_owned()],
                        ..(*host).clone()
                    })),
                    ..Options::default()
                });
                let ended = f.run().await;
                ended.assert_status("failed");
                ended.assert_failed_at("verify", "RUN_STATE", message);
                f.assert_commands(&[prepare(), prepare()]);
                assert_eq!(ended.candidate, None);
            }
        });
    }

    #[test]
    fn verify_fails_when_the_session_runs_the_command_some_other_way_than_the_bound_runner() {
        local(async {
            let Some(isolation) = offered().await else { return };
            let f = fixture(Options {
                isolation: Some(isolation),
                ignore_runner: true,
                ..Options::default()
            });
            let ended = f.run().await;
            ended.assert_status("failed");
            // The session ran prepare itself: nothing it did counts, and nothing is verified or
            // committed.
            f.assert_commands(&[prepare(), prepare()]);
            ended.assert_failed_at("verify", "RUN_STATE", "bound verify inputs");
            assert_eq!(ended.candidate, None);
        });
    }

    #[test]
    fn verify_fails_when_prepare_changes_a_file_of_the_snapshot() {
        local(async {
            let Some(isolation) = offered().await else { return };
            let f = fixture(Options {
                isolation: Some(isolation),
                prepare: script("require('fs').writeFileSync('src.txt','prepared\\n')"),
                ..Options::default()
            });
            let ended = f.run().await;
            ended.assert_status("failed");
            let error = failure(&ended.state, "verify").expect("verify failed");
            assert!(error.message.contains("src.txt"), "{error:?}");
            assert_eq!(ended.candidate, None);
        });
    }
}
