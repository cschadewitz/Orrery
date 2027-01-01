//! From packages/daemon/test/mobile-files.test.ts: the cases over a device and a run that the test
//! changes at will. Those over a running daemon are in orrery-server's tests/it/mobile/files.rs.

use std::cell::{Cell, RefCell};

use indexmap::IndexMap;
use orrery_auth::devices::ArtifactBodies;
use orrery_auth::principal::{Grant, MobilePermission, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::FakeClock;
use orrery_core::util::hash::sha256_bytes;
use orrery_js::buffer::to_base64;
use orrery_protocol::errors::wire_error;
use orrery_protocol::{FileView, HelloResultIdentity};
use orrery_reads::files::prepared_bodies::{Body, Prepared, PreparedBodies};
use orrery_reads::files::run_files::RunFile;
use orrery_reads::run_detail::{RunDetailIndex, RunHead};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::*;
use crate::mobile_facade::{
    MobileCapability, MobileFacadeOptions, MobileProjectionSource, MobileRunsProjection, MobileSourceRun, MobileViewer,
};

/// Who is asking and what they may see, as it is now.
struct State {
    viewer: RefCell<MobileViewer>,
    allowed: Cell<bool>,
}

impl MobileReadAuthority for State {
    fn current(&self) -> Result<MobileViewer> {
        Ok(self.viewer.borrow().clone())
    }
}

#[async_trait(?Send)]
impl MobileRunAccess for State {
    async fn allows_run(&self, _: &Principal, run_id: &str) -> Result<bool> {
        assert_eq!(run_id, "run_1");
        Ok(self.allowed.get())
    }
}

/// A source of no runs: nothing here asks for one.
struct NoRuns;

#[async_trait(?Send)]
impl MobileRunsProjection for NoRuns {
    async fn list(&self, _: &Principal, _: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        Ok(Vec::new())
    }
    async fn head(&self, _: &str) -> Result<Option<RunHead>> {
        Ok(None)
    }
    async fn detail(&self, _: &str, _: usize) -> Result<Option<RunDetailIndex>> {
        Ok(None)
    }
}

/// The bytes of the artifact `a<n>`.
fn contents(n: usize) -> Vec<u8> {
    format!("{n:04}").into_bytes()
}

/// Pictures of four bytes behind the real cache of prepared files, which has room for one of them here,
/// and what happens while one is read.
struct Files {
    state: Rc<State>,
    during: fn(&State),
    bodies: PreparedBodies,
    prepared: Cell<usize>,
    read: Cell<usize>,
}

impl Files {
    async fn body(&self, r#ref: &FileRef, before: BeforePrepare<'_>) -> Result<Body> {
        let FileRef::Artifact(ArtifactFileRef { artifact_id }) = r#ref else {
            panic!("{ref:?}");
        };
        let prepare = async || {
            before.map_or(Ok(()), |before| before())?;
            self.prepared.set(self.prepared.get() + 1);
            let bytes = contents(artifact_id[1..].parse().unwrap());
            Ok(Prepared::Body(Body {
                content_hash: sha256_bytes(&bytes),
                media_type: "image/png".to_owned(),
                bytes: bytes.into(),
                ..Body::default()
            }))
        };
        match self.bodies.get(artifact_id, "r1", prepare).await? {
            Prepared::Body(body) => Ok(body),
            Prepared::Omitted(omitted) => panic!("{omitted:?}"),
        }
    }
}

#[async_trait(?Send)]
impl MobileFileSource for Files {
    async fn owner(&self, _: &FileRef) -> Result<Option<String>> {
        Ok(Some("run_1".to_owned()))
    }

    async fn stat(&self, r#ref: FileRef, before: BeforePrepare<'_>) -> Result<FilesStatResult> {
        let Body {
            media_type,
            content_hash,
            ..
        } = self.body(&r#ref, before).await?;
        Ok(FilesStatResult {
            file: Some(FileView::new(r#ref, "a.png".to_owned(), media_type, 4, content_hash)),
            ..FilesStatResult::default()
        })
    }

    async fn read(&self, params: FilesReadParams, before: BeforePrepare<'_>) -> Result<FilesReadResult> {
        let body = self.body(&params.r#ref, before).await?;
        assert_eq!((&body.content_hash, params.offset), (&params.content_hash, 0));
        self.read.set(self.read.get() + 1);
        (self.during)(&self.state);
        Ok(FilesReadResult {
            content_hash: params.content_hash,
            offset: params.offset,
            data: to_base64(&body.bytes),
            size: 4,
        })
    }
}

/// The phone of this enrollment.
struct As<'a>(&'a State, &'a str);

impl MobileReadAuthority for As<'_> {
    fn current(&self) -> Result<MobileViewer> {
        let mut viewer = self.0.current()?;
        viewer.enrollment_id = self.1.to_owned();
        Ok(viewer)
    }
}

/// The two methods over the real facade.
struct Phone {
    state: Rc<State>,
    files: Rc<Files>,
    facade: Rc<MobileFacade>,
    methods: MobileFileMethods,
    clock: FakeClock,
}

impl Phone {
    fn new(during: fn(&State)) -> Self {
        let scope = ResourceScope {
            workflows: Grant::All,
            runs: RunScope::All,
            plans: None,
        };
        let principal = Principal {
            id: "owner".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some("c1".to_owned()),
            permissions: IndexMap::<_, ()>::new().into_keys().collect(),
            scope,
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: None,
            mobile_permissions: Some([MobilePermission::Read].into_iter().collect()),
        };
        let viewer = MobileViewer {
            principal,
            enrollment_id: "e1".to_owned(),
            policy_revision: "p1".to_owned(),
            artifact_bodies: Some(ArtifactBodies::Allowlisted),
            credential_expires_at: "2026-11-04T10:00:00Z".to_owned(),
            last_seen_at: None,
            policy: None,
            confirm_key: None,
        };
        let state = Rc::new(State {
            viewer: RefCell::new(viewer),
            allowed: Cell::new(true),
        });
        let clock = FakeClock::new();
        let identity = HelloResultIdentity {
            workspace_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            instance_id: "22222222-2222-4222-8222-222222222222".to_owned(),
        };
        let source = MobileProjectionSource {
            runs: Rc::new(NoRuns),
            attention: Vec::new(),
            artifact: None,
        };
        let mut options = MobileFacadeOptions::new(identity, source, state.clone());
        options.clock = Rc::new(clock.clone());
        let facade = Rc::new(MobileFacade::new(options));
        let files = Rc::new(Files {
            state: state.clone(),
            during,
            bodies: PreparedBodies::new(4, 60_000),
            prepared: Cell::new(0),
            read: Cell::new(0),
        });
        let mut options = MobileFilesOptions::new(facade.clone(), files.clone(), state.clone());
        options.clock = Rc::new(clock.clone());
        Phone {
            state,
            files,
            facade,
            methods: MobileFileMethods::new(options),
            clock,
        }
    }

    fn params(n: usize) -> Json {
        let r#ref = json!({ "kind": "artifact", "artifactId": format!("a{n}") });
        let hash = sha256_bytes(&contents(n));
        json!({ "ref": r#ref, "contentHash": hash, "offset": 0, "length": MOBILE_FILE_PIECE_BYTES })
    }

    async fn piece(&self, n: usize) -> String {
        self.piece_to(n, "e1").await
    }

    async fn piece_to(&self, n: usize, enrollment: &str) -> String {
        outcome(self.methods.piece(&Self::params(n), &As(&self.state, enrollment)).await)
    }

    async fn stat(&self, n: usize) -> String {
        let params = json!({ "ref": Self::params(n)["ref"] });
        outcome(self.methods.stat(&params, &*self.state).await)
    }

    fn admits(&self, bucket: MobileBucket, calls: i64) {
        for n in 0..calls {
            let admitted = self.facade.admit_device(&*self.state, &[bucket]);
            assert!(admitted.is_ok(), "{bucket:?}: call {n} of {calls}");
        }
    }
}

/// `ok`, or the code of the refusal.
fn outcome(answer: Result<Json>) -> String {
    match answer {
        Ok(_) => "ok".to_owned(),
        Err(error) => wire_error(&error).code,
    }
}

const LIMITED: &str = "MOBILE_RATE_LIMITED";

#[test]
fn a_change_while_the_piece_is_being_read_keeps_the_piece_on_the_daemon() {
    local(async {
        assert_eq!(Phone::new(|_| {}).piece(1).await, "ok");
        let taken_away = Phone::new(|state| state.allowed.set(false));
        assert_eq!(taken_away.piece(1).await, "ARTIFACT_MISSING");
        let changes: [fn(&State); 3] = [
            |state| state.viewer.borrow_mut().artifact_bodies = Some(ArtifactBodies::None),
            |state| state.viewer.borrow_mut().policy_revision = "p2".to_owned(),
            |state| state.viewer.borrow_mut().principal.scope.runs = RunScope::Owned,
        ];
        for during in changes {
            let changed = Phone::new(during);
            assert_eq!(changed.piece(1).await, "AUTH_FORBIDDEN");
            assert_eq!(changed.files.read.get(), 1);
        }
    });
}

#[test]
fn pieces_spend_an_allowance_of_their_own_120_and_then_two_a_second_and_the_other_reads_keep_theirs() {
    local(async {
        let phone = Phone::new(|_| {});
        assert_eq!(phone.stat(1).await, "ok");
        for n in 0..MobileBucket::Pieces.limit() {
            assert_eq!(phone.piece(1).await, "ok", "piece {n}");
        }
        assert_eq!(phone.piece(1).await, LIMITED);
        phone.clock.advance(1_000);
        let after = [phone.piece(1).await, phone.piece(1).await, phone.piece(1).await];
        assert_eq!(after, ["ok", "ok", LIMITED]);
        // The description spent one read and one artifact read, and no piece spent another: that one
        // artifact read is back after three seconds, a twentieth of a minute.
        phone.clock.advance(2_000);
        phone.admits(MobileBucket::Reads, 120);
        phone.admits(MobileBucket::Artifacts, 20);
        for (bucket, most) in [(MobileBucket::Reads, 120), (MobileBucket::Artifacts, 20)] {
            assert_eq!(bucket.limit(), most);
        }
    });
}

#[test]
fn pieces_of_many_files_do_not_get_past_the_artifact_allowance() {
    local(async {
        let phone = Phone::new(|_| {});
        let most = MobileBucket::Artifacts.limit() as usize;
        // Alternating between two files that do not fit together has one prepared each time.
        for n in 0..most {
            assert_eq!(phone.piece(n % 2).await, "ok", "piece {n}");
        }
        assert_eq!(phone.piece(0).await, LIMITED);
        assert_eq!(phone.stat(0).await, LIMITED);
        // The file in hand goes on: it was the last one prepared.
        assert_eq!(phone.piece(1).await, "ok");
        assert_eq!((phone.files.read.get(), phone.files.prepared.get()), (most + 1, most));
    });
}

#[test]
fn two_phones_do_not_have_each_others_file_prepared_again_and_again() {
    local(async {
        let both = Phone::new(|_| {});
        let most = MobileBucket::Artifacts.limit() as usize;
        let (mut first, mut second) = (Vec::new(), Vec::new());
        // Each reads on in the one file it named first, and each piece pushes the other's file out.
        for _ in 0..60 {
            first.push(both.piece_to(0, "e1").await);
            second.push(both.piece_to(1, "e2").await);
        }
        assert_eq!(both.files.prepared.get(), 2 * most);
        // Then one waits, and its file pushes out the other's no more.
        assert!(first[most..].iter().all(|given| given == LIMITED), "{first:?}");
        assert!(second.iter().all(|given| given == "ok"), "{second:?}");
        // What is held costs nobody anything.
        assert_eq!(both.piece_to(1, "e1").await, "ok");
        both.clock.advance(3_000);
        assert_eq!(both.piece_to(0, "e1").await, "ok");
        assert_eq!(both.files.prepared.get(), 2 * most + 1);
    });
}

#[test]
fn a_row_the_contract_cannot_hold_is_left_out_and_the_list_says_that_it_is_not_whole() {
    let file = |name: &str, media_type: &str| RunFile {
        r#ref: FileRef::Artifact(ArtifactFileRef {
            artifact_id: "a1".to_owned(),
        }),
        step_run_id: "s1".to_owned(),
        name: name.to_owned(),
        media_type: media_type.to_owned(),
        size: 4,
    };
    let of = |files: Vec<_>, truncated| to_value(&listed(RunFiles { files, truncated }));
    let row = |media_type: &str| {
        json!({
            "ref": { "kind": "artifact", "artifactId": "a1" },
            "stepRunId": "s1",
            "name": "a.png",
            "mediaType": media_type,
            "size": 4,
        })
    };
    let kept = || file("a.png", "image/png");
    for (files, truncated, completeness, items) in [
        (vec![], false, "complete", json!([])),
        (vec![kept()], false, "complete", json!([row("image/png")])),
        (vec![kept()], true, "truncated", json!([row("image/png")])),
        (
            vec![kept(), file("", "image/png")],
            false,
            "truncated",
            json!([row("image/png")]),
        ),
        // A type the contract cannot hold is bytes of no known type, and its row stays.
        (
            vec![file("a.png", "")],
            false,
            "complete",
            json!([row("application/octet-stream")]),
        ),
    ] {
        assert_eq!(
            of(files, truncated),
            json!({ "completeness": completeness, "items": items })
        );
    }
}

/// `files` and `fileBodies` are no read capabilities: a consumer that checks those does not know them.
#[test]
fn the_files_capabilities_are_apart_from_the_read_contracts() {
    for name in [MOBILE_FILES_CAPABILITY, MOBILE_FILE_BODIES_CAPABILITY] {
        assert_eq!(MobileCapability::parse(name), None);
    }
}
