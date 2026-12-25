//! packages/engine/test/feedback-git-publisher.test.ts: the publisher against a real bare remote. An
//! exact-lease push that is never forced, and reconciliation by object identity after a moved branch,
//! a lost acknowledgement, a crash before the push, a duplicate publication and a withdrawn
//! credential. How the token reaches git is in `credential`; the kill points are in `kill`.

use std::cell::Cell;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::testing::publishing::{
    OUTBOX, PublishFixture, SpyGit, from_the_second_read, memory_inbox, memory_outbox, push_intent, push_target,
};
use orrery_store::{DurableInbox as _, EffectOutbox, InboxFenceOptions};

// Where a child's extra descriptor is a pipe that a shell can read.
#[cfg(unix)]
mod credential;
#[cfg(unix)]
mod kill;

use FeedbackReasonCode as Reason;

const HTTPS: &str = "https://github.test/acme/widgets.git";

struct World {
    f: Rc<PublishFixture>,
    spy: Rc<SpyGit>,
    outbox: FeedbackEffectOutbox,
    publisher: GitPublisher,
    target: GitPushTarget,
    scratch: TempDir,
}

impl World {
    fn new() -> Self {
        Self::with(memory_outbox(), None)
    }

    fn with(outbox: FeedbackEffectOutbox, write_options: Option<EffectWriteOptions>) -> Self {
        let (f, spy) = (Rc::new(PublishFixture::new()), SpyGit::new());
        let scratch = tempfile::tempdir().unwrap();
        let publisher = GitPublisher::new(GitPublisherOptions {
            git: spy.runner(),
            write_options,
            ..GitPublisherOptions::new(outbox.clone(), OUTBOX, scratch.path().to_str().unwrap())
        });
        World {
            target: f.target(),
            f,
            spy,
            outbox,
            publisher,
            scratch,
        }
    }

    async fn publish(&self, target: &GitPushTarget) -> Result<PublishResult> {
        self.publisher.publish(&self.f.intent, target).await
    }

    async fn reconcile(&self, target: &GitPushTarget) -> PublishResult {
        self.publisher.reconcile(&self.f.intent, target, None).await.unwrap()
    }

    /// The intent recorded, as by a daemon that crashed before or after its push.
    async fn recorded(&self) {
        self.record(&self.f.intent).await;
    }

    async fn record(&self, intent: &FeedbackPushIntent) {
        let options = InboxWriteOptions::default();
        self.outbox
            .record_intent(OUTBOX, intent.clone().into(), options)
            .await
            .unwrap();
    }

    async fn states(&self) -> Vec<EffectState> {
        let views = self.outbox.list(OUTBOX).await.unwrap();
        views.iter().map(|view| view.state).collect()
    }
}

fn push_of(result: &PublishResult) -> &FeedbackEffectOutcomePush {
    match &result.outcome {
        Some(FeedbackEffectOutcome::Push(push)) => push,
        other => panic!("not a push's outcome: {other:?}"),
    }
}

/// The state and the reason of a result.
fn verdict(result: &PublishResult) -> (EffectState, Option<Reason>) {
    (
        result.state,
        result.outcome.as_ref().and_then(FeedbackEffectOutcome::reason),
    )
}

fn pushed(result: &PublishResult) -> String {
    assert_eq!(result.state, EffectState::Success);
    push_of(result).remote_head.clone().unwrap()
}

#[tokio::test(flavor = "local")]
async fn pushes_the_candidate_with_an_exact_lease_once_and_a_duplicate_publication_runs_no_git() {
    let world = World::new();
    let f = &world.f;
    let result = world.publish(&world.target).await.unwrap();
    assert_eq!(pushed(&result), f.candidate);
    assert_eq!(f.feature().as_ref(), Some(&f.candidate));
    {
        let calls = world.spy.calls.borrow();
        let push = calls.iter().find(|call| call.args[0] == "push").unwrap();
        // The lease: the scratch repository's tracking ref names exactly the expected head.
        let pins: Vec<_> = calls.iter().filter(|call| call.args[0] == "update-ref").collect();
        let pinned = |line: String| pins.iter().any(|call| call.input.as_ref() == Some(&line));
        assert!(pinned(format!("update refs/remotes/origin/feature {}\n", f.head)));
        assert!(pinned(format!("update refs/publisher/candidate {}\n", f.candidate)));
        assert!(push.args.iter().any(|arg| arg == "--force-with-lease"));
        assert_eq!(push.args[push.args.len() - 2..], ["--", "origin"]);
        let forced = |arg: &String| arg == "--force" || arg == "-f" || arg.starts_with('+');
        assert!(!push.args.iter().any(forced));
        let configured = |value: &str| push.env.values().any(|found| found == value);
        assert!(configured("refs/publisher/candidate:refs/heads/feature"));
        assert!(configured(&f.remote.url));
        // No caller value is ever on argv: not the remote, the ref or an object id.
        let scratch = world.scratch.path().to_str().unwrap();
        for value in [&f.remote.url, &f.head, &f.candidate, "refs/heads/feature", scratch] {
            assert!(!calls.iter().flat_map(|call| &call.args).any(|arg| arg.contains(value)));
        }
    }

    let before = world.spy.calls.borrow().len();
    let again = FeedbackPushIntent {
        created_at: "2026-12-11T00:00:00.000Z".to_owned(),
        ..f.intent.clone()
    };
    assert_eq!(world.publisher.publish(&again, &world.target).await.unwrap(), result);
    assert_eq!(world.spy.calls.borrow().len(), before);
    assert_eq!(world.states().await, [EffectState::Success]);
    assert_eq!(std::fs::read_dir(world.scratch.path()).unwrap().count(), 0);
}

/// The config that an environment gives git, in order.
fn config(env: &GitEnv) -> Vec<(&str, &str)> {
    let value = |name: String| env[&name].as_str();
    (0..config_count(env))
        .map(|i| {
            (
                value(format!("GIT_CONFIG_KEY_{i}")),
                value(format!("GIT_CONFIG_VALUE_{i}")),
            )
        })
        .collect()
}

#[test]
fn runs_git_with_no_system_or_global_config_helpers_hooks_or_prompts() {
    let env = publisher_git_env(Some(HTTPS)).unwrap();
    let config = config(&env);
    for entry in [
        ("credential.helper", ""),
        ("core.fsmonitor", "false"),
        ("http.followRedirects", "false"),
        ("core.hooksPath", DEV_NULL),
        ("remote.origin.url", HTTPS),
    ] {
        assert!(config.contains(&entry), "{entry:?}");
    }
    assert!(!config.iter().any(|(key, _)| *key == "http.extraHeader"));
    assert!(!env.contains_key("SSH_ASKPASS") && !env.contains_key("GIT_ASKPASS"));
}

#[tokio::test(flavor = "local")]
async fn refuses_a_remote_url_that_carries_credentials_or_another_transport_recording_nothing() {
    let world = World::new();
    for url in [
        "https://user:pw@github.test/o/r.git",
        "ssh://git@github.test/o/r.git",
        "not a url",
    ] {
        let target = push_target(url, &world.f.objects_dir, Some);
        let error = world.publish(&target).await.unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid), "{url}: {error}");
    }
    assert_eq!(world.states().await, []);
}

#[test]
fn a_remote_may_not_have_a_query_a_fragment_or_a_control_character() {
    for url in [
        "https://github.test/o/r.git?x=1",
        "https://github.test/o/r.git#x",
        "https://github.test/o/r%0A.git",
        "https://github.test/o/%E0%A4%A.git",
        "https://user@github.test/o/r.git",
    ] {
        let error = check_remote_url(url).unwrap_err();
        assert_eq!(error.detail("reason"), Some(&"remote-url".into()), "{url}");
    }
    for url in ["https://github.test/o/r.git?", "file:///srv/a%20b.git", HTTPS] {
        check_remote_url(url).unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_an_intent_whose_values_could_read_as_git_options_running_no_git() {
    let world = World::new();
    let intent = || world.f.intent.clone();
    for bad in [
        FeedbackPushIntent {
            r#ref: "--upload-pack=touch /tmp/x".to_owned(),
            ..intent()
        },
        FeedbackPushIntent {
            candidate: "--exec=x".to_owned(),
            ..intent()
        },
        FeedbackPushIntent {
            expected_head: "HEAD".to_owned(),
            ..intent()
        },
        FeedbackPushIntent {
            r#ref: "refs/tags/v1".to_owned(),
            ..intent()
        },
    ] {
        let error = world.publisher.publish(&bad, &world.target).await.unwrap_err();
        assert!(error.is(ErrorCode::InboxInvalid), "{error}");
    }
    let target = push_target("--upload-pack=x", &world.f.objects_dir, Some);
    let error = world.publish(&target).await.unwrap_err();
    assert!(error.is(ErrorCode::ConfigInvalid), "{error}");
    assert_eq!(world.spy.subcommands(), Vec::<String>::new());
    assert_eq!(world.states().await, []);
}

#[tokio::test(flavor = "local")]
async fn never_overwrites_a_branch_that_moved_the_lease_refuses_and_the_effect_fails_head_moved() {
    let world = World::new();
    let f = world.f.clone();
    world.spy.before(move |subcommand| {
        // Another pusher moves the branch between the intent and the push.
        if subcommand == "push" {
            f.remote.commit("feature", &[("other.txt", Some("theirs\n"))]);
        }
        Box::pin(async { None })
    });
    let result = world.publish(&world.target).await.unwrap();
    assert_eq!(verdict(&result), (EffectState::Failed, Some(Reason::HeadMoved)));
    let moved = world.f.feature().unwrap();
    assert!(moved != world.f.head && moved != world.f.candidate);
}

#[tokio::test(flavor = "local")]
async fn holds_a_candidate_that_is_not_a_fast_forward_of_the_expected_head_pushing_nothing() {
    let world = World::new();
    let f = &world.f;
    let sideways = f.commit(&f.remote.seed, "side.txt");
    // A candidate the source does not hold is held the same way.
    for (id, candidate) in [("push-1", sideways), ("push-2", "e".repeat(40))] {
        let intent = push_intent(&f.head, &candidate, id);
        let result = world.publisher.publish(&intent, &world.target).await.unwrap();
        assert_eq!(verdict(&result), (EffectState::Held, Some(Reason::CandidateMismatch)));
    }
    assert_eq!(world.spy.count("push"), 0);
    assert_eq!(f.feature().as_ref(), Some(&f.head));
}

#[tokio::test(flavor = "local")]
async fn settles_a_push_whose_acknowledgement_was_lost_by_reading_the_remote_ref() {
    let world = World::new();
    world.spy.after(|subcommand, result| match subcommand {
        "push" => GitResult {
            code: Some(128),
            ..result
        },
        _ => result,
    });
    let result = world.publish(&world.target).await.unwrap();
    assert_eq!(pushed(&result), world.f.candidate);
    assert_eq!(world.spy.count("push"), 1);
}

#[tokio::test(flavor = "local")]
async fn stays_uncertain_when_the_remote_cannot_be_read_and_settles_on_a_later_reconcile() {
    let world = World::new();
    let failing = Rc::new(Cell::new(true));
    let broken = failing.clone();
    world.spy.before(move |subcommand| {
        let lost = GitResult {
            timed_out: true,
            ..GitResult::default()
        };
        let lost = (subcommand == "push" && broken.get()).then_some(lost);
        Box::pin(async { lost })
    });
    let broken = failing.clone();
    world.spy.after(move |subcommand, result| {
        let code = if subcommand == "ls-remote" && broken.get() {
            Some(128)
        } else {
            result.code
        };
        GitResult { code, ..result }
    });
    let result = world.publish(&world.target).await.unwrap();
    assert_eq!(
        verdict(&result),
        (EffectState::Uncertain, Some(Reason::EffectUncertain))
    );
    assert_eq!(world.states().await, [EffectState::Uncertain]);
    // The remote is reachable again and still names the expected head: not applied, pushed now.
    failing.set(false);
    assert_eq!(pushed(&world.reconcile(&world.target).await), world.f.candidate);
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.candidate));
    let view = world.outbox.get(OUTBOX, "push-1").await.unwrap().unwrap();
    assert_eq!(view.state, EffectState::Success);
    let history = view.uncertain.map(|record| record.outcome());
    assert_eq!(history, Some(FeedbackEffectOutcomeKind::Uncertain));
}

#[tokio::test(flavor = "local")]
async fn reconciles_a_pending_intent_by_pushing_it() {
    let world = World::new();
    world.recorded().await;
    assert_eq!(pushed(&world.reconcile(&world.target).await), world.f.candidate);
    assert_eq!(world.spy.count("push"), 1);
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.candidate));
}

#[tokio::test(flavor = "local")]
async fn counts_a_candidate_someone_already_built_on_as_pushed_and_a_branch_that_left_it_as_moved() {
    let world = World::new();
    let f = &world.f;
    // The push landed (its outcome was never recorded), then someone pushed on top of it.
    world.recorded().await;
    f.push_candidate();
    let on_top = f.remote.commit("feature", &[("more.txt", Some("more\n"))]);
    assert_eq!(pushed(&world.reconcile(&world.target).await), on_top);
    assert_eq!(world.spy.count("push"), 0);

    // Another effect whose branch was reset elsewhere: never overwritten.
    let second = push_intent(&f.head, &f.commit(&f.head, "again.txt"), "push-2");
    world.record(&second).await;
    let result = world.publisher.reconcile(&second, &world.target, None).await.unwrap();
    assert_eq!(verdict(&result), (EffectState::Failed, Some(Reason::HeadMoved)));
    assert_eq!(f.feature(), Some(on_top));
}

#[tokio::test(flavor = "local")]
async fn fails_head_moved_when_the_branch_is_gone_and_never_recreates_it() {
    let world = World::new();
    world.recorded().await;
    world.f.remote.git(&["update-ref", "-d", "refs/heads/feature"]);
    let result = world.reconcile(&world.target).await;
    assert_eq!(verdict(&result), (EffectState::Failed, Some(Reason::HeadMoved)));
    assert_eq!(world.f.feature(), None);
}

/// A resolver of the publish token.
fn token(answer: impl Fn() -> Result<Option<String>> + 'static) -> Option<PublishTokenReader> {
    Some(Rc::new(move |_| {
        let answer = answer();
        Box::pin(async move { answer })
    }))
}

#[tokio::test(flavor = "local")]
async fn holds_a_push_to_a_network_remote_with_no_credential_contacting_nothing() {
    let world = World::new();
    let f = &world.f;
    // A resolver that has nothing to give, or that fails, is as none; its error is not kept.
    let failing = || Err(OrreryError::plain("secret feedback-publisher is not available"));
    for (i, credential) in [None, token(|| Ok(None)), token(failing)].into_iter().enumerate() {
        let target = GitPushTarget {
            credential,
            ..push_target(HTTPS, &f.objects_dir, Some)
        };
        let intent = push_intent(&f.head, &f.candidate, &format!("push-{i}"));
        let result = world.publisher.publish(&intent, &target).await.unwrap();
        let held = (EffectState::Held, Some(Reason::PublisherSecretUnavailable));
        assert_eq!(verdict(&result), held);
    }
    for contact in ["push", "ls-remote", "fetch"] {
        assert_eq!(world.spy.count(contact), 0);
    }
    assert_eq!(world.states().await, [EffectState::Held; 3]);
    let stored = format!("{:?}", world.outbox.list(OUTBOX).await.unwrap());
    assert!(!stored.contains("not available"));
    assert_eq!(f.feature().as_ref(), Some(&f.head));
}

#[tokio::test(flavor = "local")]
async fn never_asks_for_a_credential_for_a_file_remote() {
    let world = World::new();
    let asked = Rc::new(Cell::new(0));
    let asking = asked.clone();
    let target = GitPushTarget {
        credential: token(move || {
            asking.set(asking.get() + 1);
            Ok(Some("unused".to_owned()))
        }),
        ..world.target.clone()
    };
    pushed(&world.publish(&target).await.unwrap());
    assert_eq!(asked.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn reads_an_open_push_to_a_network_remote_with_no_credential_and_never_sends_it_again() {
    // The https remote is reached as the local bare one, so the read is real.
    let world = World::new();
    let (spy, local) = (world.spy.runner(), world.f.remote.url.clone());
    let publisher = GitPublisher::new(GitPublisherOptions {
        git: Rc::new(move |mut call| {
            for value in call.env.values_mut().filter(|value| *value == HTTPS) {
                value.clone_from(&local);
            }
            spy(call)
        }),
        ..GitPublisherOptions::new(world.outbox.clone(), OUTBOX, world.scratch.path().to_str().unwrap())
    });
    world.recorded().await;
    let target = push_target(HTTPS, &world.f.objects_dir, Some);
    let read = publisher.reconcile(&world.f.intent, &target, None).await.unwrap();
    assert_eq!(read.state, EffectState::Pending);
    assert_eq!(read.blocked, Some(Reason::PublisherSecretUnavailable));
    assert_eq!((world.spy.count("ls-remote"), world.spy.count("push")), (1, 0));
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.head));
    // A push that did land is still settled by the read.
    world.f.push_candidate();
    let read = publisher.reconcile(&world.f.intent, &target, None).await.unwrap();
    assert_eq!(pushed(&read), world.f.candidate);
    assert_eq!(world.spy.count("push"), 0);
}

// ------------------------------------------------- authority and lease at the effect boundary

type Change = fn(FeedbackPushAuthority) -> FeedbackPushAuthority;

const OTHER_REPOSITORY: Change = |now| FeedbackPushAuthority {
    repository_id: 43,
    ..now
};
const OTHER_REVISION: Change = |now| FeedbackPushAuthority {
    binding_revision: 2,
    ..now
};
const DISABLED: Change = |now| FeedbackPushAuthority {
    refusal: Some(Reason::BindingDisabled),
    ..now
};
const RENAMED: Change = |now| FeedbackPushAuthority {
    r#ref: Some("refs/heads/renamed".to_owned()),
    ..now
};
const OTHER_REMOTE: Change = |now| FeedbackPushAuthority {
    remote_url: format!("{}.other", now.remote_url),
    ..now
};

#[tokio::test(flavor = "local")]
async fn holds_a_new_intent_whose_authority_names_another_repository_contacting_nothing() {
    let world = World::new();
    let elsewhere = world.f.target_under(|now| Some(OTHER_REPOSITORY(now)));
    let result = world.publish(&elsewhere).await.unwrap();
    assert_eq!(verdict(&result), (EffectState::Held, Some(Reason::RepositoryMismatch)));
    assert_eq!(world.spy.subcommands(), Vec::<String>::new());
    assert_eq!(world.states().await, [EffectState::Held]);
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.head));
}

#[tokio::test(flavor = "local")]
async fn holds_a_new_intent_under_a_changed_binding_revision_a_refusal_or_another_ref() {
    let world = World::new();
    let f = &world.f;
    for (i, (change, reason)) in [
        (OTHER_REVISION, Reason::BindingNotCurrent),
        (DISABLED, Reason::BindingDisabled),
        (RENAMED, Reason::ProtectedRef),
    ]
    .into_iter()
    .enumerate()
    {
        let intent = push_intent(&f.head, &f.candidate, &format!("push-{i}"));
        let target = f.target_under(move |now| Some(change(now)));
        let result = world.publisher.publish(&intent, &target).await.unwrap();
        assert_eq!(verdict(&result), (EffectState::Held, Some(reason)));
    }
    assert_eq!(world.spy.count("push"), 0);
    assert_eq!(f.feature().as_ref(), Some(&f.head));
}

#[tokio::test(flavor = "local")]
async fn rereads_the_authority_right_before_the_push_a_change_since_the_first_read_holds_it() {
    let world = World::new();
    let f = &world.f;
    for (i, (change, reason)) in [
        (OTHER_REVISION, Reason::BindingNotCurrent),
        (OTHER_REMOTE, Reason::RepositoryMismatch),
    ]
    .into_iter()
    .enumerate()
    {
        let reads = Rc::new(Cell::new(0));
        let (counted, changed) = (reads.clone(), from_the_second_read(change));
        let target = f.target_under(move |now| {
            counted.set(counted.get() + 1);
            changed(now)
        });
        let intent = push_intent(&f.head, &f.candidate, &format!("push-{i}"));
        let result = world.publisher.publish(&intent, &target).await.unwrap();
        assert_eq!(verdict(&result), (EffectState::Held, Some(reason)));
        assert_eq!(reads.get(), 2);
    }
    assert_eq!(world.spy.count("push"), 0);
    assert_eq!(f.feature().as_ref(), Some(&f.head));
}

#[tokio::test(flavor = "local")]
async fn never_reads_another_repository_for_an_open_intent_and_leaves_the_effect_open() {
    let world = World::new();
    world.recorded().await;
    let gone = world.f.target_under(|_| None);
    let elsewhere = world.f.target_under(|now| Some(OTHER_REPOSITORY(now)));
    for (target, reason) in [
        (gone, Reason::BindingNotCurrent),
        (elsewhere, Reason::RepositoryMismatch),
    ] {
        let result = world.reconcile(&target).await;
        assert_eq!((result.state, result.blocked), (EffectState::Pending, Some(reason)));
    }
    assert_eq!(world.spy.subcommands(), Vec::<String>::new());
    assert_eq!(world.states().await, [EffectState::Pending]);
}

#[tokio::test(flavor = "local")]
async fn reconciles_an_open_intent_read_only_once_its_binding_changed_never_pushed_again() {
    let world = World::new();
    world.recorded().await;
    let uncertain = FeedbackEffectOutcomePush {
        effect_id: "push-1".to_owned(),
        outcome: FeedbackEffectOutcomeKind::Uncertain,
        reason: Some(Reason::EffectUncertain),
        at: "2026-12-10T00:00:01.000Z".to_owned(),
        remote_head: None,
    };
    let any = InboxWriteOptions::default();
    world
        .outbox
        .record_outcome(OUTBOX, uncertain.into(), any)
        .await
        .unwrap();
    let disabled = world.f.target_under(|now| Some(DISABLED(OTHER_REVISION(now))));
    // The remote still names the expected head: not applied, and not retried without authority.
    let result = world.reconcile(&disabled).await;
    let open = (EffectState::Uncertain, Some(Reason::BindingDisabled));
    assert_eq!((result.state, result.blocked), open);
    assert_eq!((world.spy.count("ls-remote"), world.spy.count("push")), (1, 0));
    // A push that did land is still settled by the read, under any authority that names the repository.
    world.f.push_candidate();
    assert_eq!(pushed(&world.reconcile(&disabled).await), world.f.candidate);
    assert_eq!(world.spy.count("push"), 0);
}

#[tokio::test(flavor = "local")]
async fn refuses_the_push_when_the_outbox_fence_moved_after_the_intent_leaving_it_pending() {
    let inbox = memory_inbox();
    let any = InboxFenceOptions::default;
    let mine = inbox.acquire_fence(OUTBOX, "publisher-a", any()).await.unwrap();
    let options = move || InboxWriteOptions {
        fence: Some(mine.clone()),
        ..InboxWriteOptions::default()
    };
    let outbox = EffectOutbox::new(inbox.clone());
    let world = World::with(outbox.clone(), Some(Rc::new(options)));
    world.spy.before(move |subcommand| {
        let (inbox, outbox) = (inbox.clone(), outbox.clone());
        Box::pin(async move {
            // Another daemon takes the lease once the intent is durable, before git pushes.
            if subcommand == "update-ref" && outbox.get(OUTBOX, "push-1").await.unwrap().is_some() {
                inbox.acquire_fence(OUTBOX, "publisher-b", any()).await.unwrap();
            }
            None
        })
    });
    let error = world.publish(&world.target).await.unwrap_err();
    assert!(error.is(ErrorCode::RevisionStale), "{error}");
    assert_eq!(error.detail("reason"), Some(&"fence-stale".into()));
    assert_eq!(world.spy.count("push"), 0);
    assert_eq!(world.states().await, [EffectState::Pending]);
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.head));
}

/// Write options whose guard fails once `leased` is false.
fn guarded(leased: &Rc<Cell<bool>>, lost: fn() -> OrreryError) -> EffectWriteOptions {
    let leased = leased.clone();
    Rc::new(move || {
        let leased = leased.clone();
        InboxWriteOptions {
            guard: Some(Rc::new(move || {
                let held = if leased.get() { Ok(()) } else { Err(lost()) };
                Box::pin(async move { held })
            })),
            ..InboxWriteOptions::default()
        }
    })
}

#[tokio::test(flavor = "local")]
async fn refuses_the_push_when_the_callers_lease_guard_fails_at_the_boundary() {
    let leased = Rc::new(Cell::new(true));
    let lost = || OrreryError::plain("publisher lease lost");
    let world = World::with(memory_outbox(), Some(guarded(&leased, lost)));
    let spy = world.spy.clone();
    world.spy.before(move |subcommand| {
        // The third is the lease's own ref, after the intent was recorded.
        if subcommand == "update-ref" {
            leased.set(spy.count("update-ref") < 3);
        }
        Box::pin(async { None })
    });
    let error = world.publish(&world.target).await.unwrap_err();
    assert_eq!(error.message(), "publisher lease lost");
    assert_eq!(world.spy.count("push"), 0);
    assert_eq!(world.states().await, [EffectState::Pending]);
}

// ------------------------------------------------- the runner

#[tokio::test(flavor = "local")]
async fn the_runner_keeps_a_prefix_of_long_output_and_answers_a_git_that_cannot_start() {
    let dir = tempfile::tempdir().unwrap();
    let call = |cwd: &str| GitInvocation {
        args: vec!["--help".to_owned()],
        cwd: cwd.to_owned(),
        env: publisher_git_env(None).unwrap(),
        timeout_ms: 30_000,
        max_output_bytes: Some(10),
        input: None,
        credential: None,
    };
    let kept = spawn_git()(call(dir.path().to_str().unwrap())).await;
    assert_eq!((kept.code, kept.truncated, kept.raw.len()), (Some(0), true, 10));
    assert_eq!(kept.stdout.as_bytes(), kept.raw);
    let missing = spawn_git()(call(dir.path().join("missing").to_str().unwrap())).await;
    assert_eq!(missing, GitResult::default());
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn the_runner_kills_a_git_past_its_time() {
    let dir = tempfile::tempdir().unwrap();
    // Nobody ever writes to this file, so git waits in opening it.
    let pipe = dir.path().join("pipe").to_str().unwrap().to_owned();
    let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let call = GitInvocation {
        args: ["config", "--list", "--file", &pipe].map(str::to_owned).into(),
        cwd: dir.path().to_str().unwrap().to_owned(),
        env: publisher_git_env(None).unwrap(),
        timeout_ms: 100,
        max_output_bytes: None,
        input: None,
        credential: None,
    };
    let result = spawn_git()(call).await;
    assert_eq!((result.code, result.timed_out), (None, true));
}
