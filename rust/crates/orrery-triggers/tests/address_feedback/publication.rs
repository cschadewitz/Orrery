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

    use orrery_js::regexp;
    use orrery_triggers::verify_inputs::{FeedbackVerifyIsolation, system_feedback_verify_isolation};
    use pretty_assertions::assert_eq;

    use super::*;

    async fn offered() -> Option<Rc<FeedbackVerifyIsolation>> {
        // The toolchain is the install directory of the Node that runs the vectors.
        let install = Path::new(node())
            .ancestors()
            .nth(2)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let isolation = system_feedback_verify_isolation(&[install]).await.unwrap();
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
