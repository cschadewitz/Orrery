//! What the stages, the run's nodes and publication read of the daemon: the provider and the stores
//! as they are at each call.

use orrery_base::node_path;
use orrery_guards::secrets::{source_missing, source_not_text};
use orrery_model::{FeedbackBindingState, FeedbackLaneKey};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;

use super::world::Daemon;
use super::*;
use crate::address_feedback::FeedbackRunActor;
use crate::batcher::{FeedbackBatcherHost, FeedbackRevalidation};
use crate::dispatcher::{FeedbackDispatcherHost, FeedbackPullRequestNow};
use crate::github::GITHUB_DEFAULT_LIST_LIMIT;
use crate::publish::comment_publisher::FeedbackCommentReviewer;
use crate::publish::publication::FeedbackPublicationSource;
use crate::recovery::FeedbackRecoveryHost;
use crate::testing::bare_remote::BareRemote;

fn wired(daemon: &Daemon) -> Rc<Wired> {
    daemon.pipeline.0.wired.clone()
}

async fn stand(world: &World) -> (Daemon, Rc<Wired>) {
    let daemon = world.reviewed(FeedbackPipelineOptions::default()).await;
    let wired = wired(&daemon);
    (daemon, wired)
}

#[tokio::test(flavor = "local")]
async fn revalidates_the_pending_feedback_against_the_pull_request_as_it_is_now() {
    let world = World::new().await;
    let (daemon, wired) = stand(&world).await;
    let (key, binding) = (world.key(), world.binding().await);
    let pending = daemon.lane(&key).await.pending;
    let revalidate = || FeedbackBatcherHost::revalidate(&*wired, &binding, &key, &pending);
    let FeedbackRevalidation::Eligible { head_sha, events } = revalidate().await.unwrap() else {
        panic!("the pull request is eligible");
    };
    assert_eq!(head_sha, SHA_A);
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].kind, &events[0].event_id),
        (FeedbackEventKind::Review, &pending[0])
    );

    // Its review was dismissed since, and the head moved.
    world.gh.move_head(world.repository_id, world.pr_number, SHA_B);
    world.gh.dismiss_review(events[0].native_id);
    let nothing_left = FeedbackRevalidation::Eligible {
        head_sha: SHA_B.to_owned(),
        events: vec![],
    };
    assert_eq!(revalidate().await.unwrap(), nothing_left);

    world.gh.set_draft(world.repository_id, world.pr_number, true);
    let draft = FeedbackRevalidation::Ineligible(FeedbackReasonCode::PrDraft);
    assert_eq!(revalidate().await.unwrap(), draft);
    daemon.close().await;
}

/// The pull request and its repository are both asked for, each with a token of its own, so a refusal is
/// audited for each.
#[tokio::test(flavor = "local")]
async fn asks_for_both_tokens_though_the_first_is_refused() {
    let world = World::new().await;
    let (daemon, wired) = stand(&world).await;
    let (key, binding) = (world.key(), world.binding().await);
    world.tokens.1.set(true);
    world.tokens.0.borrow_mut().clear();
    let read = FeedbackBatcherHost::revalidate(&*wired, &binding, &key, &[]);
    assert!(read.await.is_err());
    assert_eq!(world.tokens.0.borrow().len(), 2);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn seals_nothing_while_the_reviews_cannot_be_read_in_full() {
    let world = World::new().await;
    let (daemon, wired) = stand(&world).await;
    for _ in 0..GITHUB_DEFAULT_LIST_LIMIT {
        world.submit_review();
    }
    let (key, binding) = (world.key(), world.binding().await);
    let read = FeedbackBatcherHost::revalidate(&*wired, &binding, &key, &[]);
    let refused = read.await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale), "{refused}");
    assert_eq!(refused.message(), "the reviews were not read in full");
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn answers_the_dispatcher_with_the_pull_request_the_principal_and_the_workflow_now() {
    let world = World::new().await;
    let (daemon, wired) = stand(&world).await;
    let host: &dyn FeedbackDispatcherHost = &*wired;
    let (key, binding) = (world.key(), world.binding().await);
    let open = FeedbackPullRequestNow::Eligible {
        head_sha: SHA_A.to_owned(),
        head_branch: "feature".to_owned(),
    };
    assert_eq!(host.pull_request(&binding, &key).await.unwrap(), open);
    world.gh.close_pull_request(world.repository_id, world.pr_number);
    let closed = FeedbackPullRequestNow::Ineligible(FeedbackReasonCode::PrNotOpen);
    assert_eq!(host.pull_request(&binding, &key).await.unwrap(), closed);

    let revision = host.workflow_revision(&binding).await.unwrap().unwrap();
    assert!(revision.starts_with("sha256:"), "{revision}");
    let other = FeedbackBinding {
        workflow_id: "elsewhere".to_owned(),
        ..binding.clone()
    };
    assert_eq!(host.workflow_revision(&other).await.unwrap(), None);

    assert!(host.profile_current(&binding).await.unwrap());
    *world.profile_digest.borrow_mut() = Ok(None);
    assert!(!host.profile_current(&binding).await.unwrap());

    assert!(host.principal_current(&binding).await.unwrap());
    let credential = &binding.principal.as_ref().unwrap().credential_id;
    assert!(world.credentials.revoke(credential).await.unwrap());
    assert!(!host.principal_current(&binding).await.unwrap());

    host.suspend(&binding, FeedbackReasonCode::ProfileChanged)
        .await
        .unwrap();
    let suspended = world.binding().await;
    assert_eq!(suspended.state, FeedbackBindingState::Suspended);
    assert_eq!(suspended.reason, Some(FeedbackReasonCode::ProfileChanged));

    let anonymous = FeedbackBinding {
        principal: None,
        ..binding
    };
    let refused = host.pull_request(&anonymous, &key).await.unwrap_err();
    assert_eq!(refused.message(), "the binding names no trigger principal");
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn recovers_only_lanes_of_its_own_workspace() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    let host = wired(&daemon);
    let own = FeedbackRecoveryHost::binding(&*host, &world.key()).await.unwrap();
    assert_eq!(own, Some(world.binding().await));
    let elsewhere = FeedbackLaneKey {
        workspace_id: "ws_2".to_owned(),
        ..world.key()
    };
    assert_eq!(FeedbackRecoveryHost::binding(&*host, &elsewhere).await.unwrap(), None);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn gives_the_runs_nodes_the_binding_and_batch_of_their_own_principal() {
    let world = World::new().await;
    let daemon = world.reviewed(FeedbackPipelineOptions::default()).await;
    let did = daemon.cycle().await;
    let [FeedbackSealOutcome::Sealed(batch)] = &did.sealed[..] else {
        panic!("{:?}", did.sealed);
    };
    let source = daemon.pipeline.node_source();
    assert!(source.verify_isolation().is_none());
    let binding = world.binding().await;
    let principal = binding.principal.clone().unwrap();
    let actor = FeedbackRunActor {
        principal_id: principal.id,
        credential_id: Some(principal.credential_id.clone()),
    };
    assert_eq!(source.trigger_binding(&actor).await.unwrap(), Some(binding.clone()));
    let digest = source.current_profile_digest(&binding).await.unwrap();
    assert_eq!(digest.as_ref(), Some(&binding.profile_digest));
    for other in [
        FeedbackRunActor {
            credential_id: None,
            ..actor.clone()
        },
        FeedbackRunActor {
            principal_id: "feedback-trigger.fb-2".to_owned(),
            ..actor.clone()
        },
    ] {
        assert_eq!(source.trigger_binding(&other).await.unwrap(), None);
    }

    let sealed = source.batch("fb-1", &batch.batch_id).await.unwrap().unwrap();
    assert_eq!(sealed.batch, **batch);
    let [item] = &sealed.items[..] else {
        panic!("{:?}", sealed.items);
    };
    assert_eq!(item["eventId"], batch.events[0].event_id);
    assert_eq!(item["reviewerLogin"], "cal");
    assert!(item["payload"].to_string().contains("Please fix the typo."), "{item}");
    assert!(source.batch("fb-2", &batch.batch_id).await.unwrap().is_none());
    assert!(source.batch("fb-1", &lanes::digest("0")).await.unwrap().is_none());

    assert!(world.credentials.revoke(&principal.credential_id).await.unwrap());
    assert_eq!(source.trigger_binding(&actor).await.unwrap(), None);
    daemon.close().await;
}

/// What publication reads, over a wiring that `change` made of the default one.
async fn publication(
    world: &World,
    options: FeedbackPipelineOptions,
    change: impl FnOnce(&mut FeedbackPipelineWiring),
) -> publishing::Repository {
    let logger = orrery_testkit::Lines::new();
    let mut wiring = world.wiring("daemon-1", Rc::default(), logger, options).await;
    change(&mut wiring);
    publishing::Repository {
        wired: Rc::new(Wired::new(wiring)),
        repository_id: world.repository_id,
    }
}

#[tokio::test(flavor = "local")]
async fn reads_the_values_of_this_hosts_secrets_for_the_gate_but_those_not_set() {
    let world = World::new().await;
    let env = |host: &str, name: &str| json!({ "host": host, "provider": "env", "name": name });
    let config = |secrets| {
        let hosts = json!([
            { "id": "local", "type": "local" },
            { "id": "far", "type": "ssh", "host": "far.example" },
        ]);
        Rc::new(OrreryConfig::parse(&json!({ "hosts": hosts, "secrets": secrets })).unwrap())
    };
    let options = FeedbackPipelineOptions {
        read_secret: Some(Rc::new(|id, source, host| {
            assert_eq!(host, "local");
            let read = match &*id {
                "set" => Ok("value-of-set".to_owned()),
                "unset" => Err(source_missing(&id, &source, &host)),
                _ => Err(source_not_text(&id, &source, &host)),
            };
            Box::pin(async move { read })
        })),
        ..FeedbackPipelineOptions::default()
    };
    let readable = config(json!({
        "unset": env("local", "UNSET"), "set": env("local", "SET"), "far": env("far", "FAR"),
    }));
    let source = publication(&world, options.clone(), |wiring| {
        wiring.catalog = Rc::new(move || readable.clone())
    });
    assert_eq!(source.await.secret_values().await.unwrap(), ["value-of-set"]);

    // One that is there and cannot be read could be in the candidate: no answer, not a shorter one.
    let unreadable = config(json!({ "set": env("local", "SET"), "damaged": env("local", "DAMAGED") }));
    let source = publication(&world, options, |wiring| {
        wiring.catalog = Rc::new(move || unreadable.clone())
    });
    let refused = source.await.secret_values().await.unwrap_err();
    assert!(refused.message().contains("damaged"), "{refused}");
}

#[tokio::test(flavor = "local")]
async fn pushes_to_the_providers_remote_from_the_workspaces_objects() {
    let world = World::new().await;
    let remote = BareRemote::new();
    let clone = remote.clone_to_disk().to_str().unwrap().to_owned();
    let binding = world.binding().await;
    let of_clone = |wiring: &mut FeedbackPipelineWiring| {
        let repo = clone.clone();
        wiring.workspace_repo = Rc::new(move || Some(repo.clone()));
    };

    let source = publication(&world, FeedbackPipelineOptions::default(), of_clone).await;
    let target = source.push_target(&binding, "run_1").await.unwrap();
    assert_eq!(target.remote_url, "https://github.com/octo/widgets.git");
    assert_eq!(target.objects_dir, node_path::join(&[&clone, ".git", "objects"]));

    let elsewhere = FeedbackPipelineOptions {
        base_url: Some(world.gh.url()),
        ..FeedbackPipelineOptions::default()
    };
    let source = publication(&world, elsewhere.clone(), of_clone).await;
    let refused = source.push_target(&binding, "run_1").await.unwrap_err();
    assert!(refused.is(ErrorCode::ConfigInvalid), "{refused}");
    assert_eq!(refused.message(), "no push remote is known for this provider endpoint");

    let given = FeedbackPipelineOptions {
        push_remote: Some(Rc::new(|binding| {
            Box::pin(async move { Ok(format!("/remotes/{}", binding.repository_name)) })
        })),
        ..elsewhere
    };
    let source = publication(&world, given.clone(), of_clone).await;
    let target = source.push_target(&binding, "run_1").await.unwrap();
    assert_eq!(target.remote_url, "/remotes/octo/widgets");

    let source = publication(&world, given, |_| {}).await;
    let refused = source.push_target(&binding, "run_1").await.unwrap_err();
    assert_eq!(refused.message(), "the workspace has no git repository");
}

#[tokio::test(flavor = "local")]
async fn reads_the_publishers_account_and_the_batchs_reviewers() {
    let world = World::new().await;
    let daemon = world.reviewed(FeedbackPipelineOptions::default()).await;
    let did = daemon.cycle().await;
    let [FeedbackSealOutcome::Sealed(batch)] = &did.sealed[..] else {
        panic!("{:?}", did.sealed);
    };
    let source = publishing::Repository {
        wired: wired(&daemon),
        repository_id: world.repository_id,
    };
    let binding = world.binding().await;
    assert_eq!(source.publisher_account_id(&binding).await.unwrap(), world.publisher_id);
    let reviewer = FeedbackCommentReviewer {
        id: world.reviewer_id,
        login: "cal".to_owned(),
    };
    assert_eq!(source.reviewers(batch).await.unwrap(), [reviewer]);
    let unknown = FeedbackBatch {
        events: vec![FeedbackBatchEvent {
            event_id: "fev_0".to_owned(),
            ..batch.events[0].clone()
        }],
        ..(**batch).clone()
    };
    let refused = source.reviewers(&unknown).await.unwrap_err();
    assert!(refused.is(ErrorCode::InboxInvalid), "{refused}");

    // The binding was removed since: nothing says who may be asked.
    world.disable(&binding).await;
    let revision = world.binding().await.revision;
    world.bindings.remove("fb-1", revision).await.unwrap();
    let refused = source
        .pull_request(world.repository_id, world.pr_number)
        .await
        .unwrap_err();
    assert_eq!(reason(&refused), Some("binding-not-current"));
    daemon.close().await;
}
