//! #701 trusted target check for plain-language rules: only reads and searches whose real targets are
//! inside the workspace and outside protected paths are verified. Real temporary directories and links.
//!
//! Ported from packages/agents/test/verified-targets-701.test.ts. Its judge half is in orrery-judge
//! (tests/it/judge.rs).

#[cfg(unix)]
use std::cell::Cell;
#[cfg(unix)]
use std::collections::HashMap;

use orrery_contracts::agents::ProtectedPaths;
#[cfg(unix)]
use orrery_guards::verified_targets::PlainRuleTargetIo;
use orrery_guards::verified_targets::{
    PlainRuleTargetRefusal as Refusal, PlainRuleTargets, SystemTargetIo, verify_plain_rule_targets,
};
use orrery_sys::fs::{LinkKind, sync};

use crate::common::Dir;

type Verified = Result<PlainRuleTargets, Refusal>;

struct World {
    base: Dir,
    protected: ProtectedPaths,
}

impl World {
    fn new() -> Self {
        let base = Dir::new();
        base.write("ws/src/a.ts", "a");
        base.write("ws/README.md", "r");
        base.write("ws/.orrery/orrery.permissions.json", "{}");
        base.write("ws/secrets/key.pem", "k");
        base.write("outside/passwd", "p");
        let protected = ProtectedPaths {
            read_only: vec![base.at("ws/.orrery")],
            no_access: vec![base.at("ws/secrets")],
            agent_areas: None,
        };
        World { base, protected }
    }

    fn at(&self, name: &str) -> String {
        self.base.at(name)
    }

    /// Links are made as junctions, which need no privilege on Windows.
    fn link_directory(&self, target: &str, name: &str) {
        sync::symlink(self.at(target), self.at(name), LinkKind::Junction).expect("a link");
    }

    fn hard_link(&self, existing: &str, name: &str) {
        sync::link(self.at(existing), self.at(name)).expect("a hard link");
    }

    fn check(&self, kind: &str, locations: &[&str]) -> Verified {
        self.check_in(kind, locations, Some(&self.at("ws")), Some(&self.protected))
    }

    fn check_in(
        &self,
        kind: &str,
        locations: &[&str],
        cwd: Option<&str>,
        protected: Option<&ProtectedPaths>,
    ) -> Verified {
        let locations: Vec<_> = locations.iter().map(|path| (*path).to_owned()).collect();
        verify_plain_rule_targets(kind, &locations, cwd, protected, &SystemTargetIo)
    }
}

#[track_caller]
fn verifies(found: Verified, locations: &[&str]) {
    assert_eq!(found.expect("verified").locations, locations);
}

#[track_caller]
fn refuses(found: Verified, refusal: Refusal) {
    assert_eq!(found, Err(refusal));
}

#[test]
fn verifies_reads_and_searches_of_files_inside_the_workspace_returning_real_relative_paths() {
    let world = World::new();
    let found = world.check("read", &["src/a.ts"]).expect("verified");
    assert_eq!(found.locations, ["src/a.ts"]);
    // Each verified target carries its file-system identity, which an allow is bound to (#702 review).
    let [identity] = &found.identities[..] else {
        panic!("{:?}", found.identities)
    };
    let (dev, ino) = identity.split_once(':').expect("dev:ino");
    assert!(dev.parse::<u64>().is_ok() && ino.parse::<u64>().is_ok(), "{identity}");
    verifies(
        world.check("search", &["src/a.ts", "README.md"]),
        &["src/a.ts", "README.md"],
    );
    verifies(world.check("read", &[&world.at("ws/src/a.ts")]), &["src/a.ts"]);
    // A directory link inside the workspace to a directory inside it is reported as its real target.
    world.link_directory("ws/src", "ws/srclink");
    verifies(world.check("read", &["srclink/a.ts"]), &["src/a.ts"]);
}

/// File links need a privilege on Windows; directory links use junctions, which do not.
#[cfg(unix)]
#[test]
fn reports_a_file_link_inside_the_workspace_as_its_real_target() {
    let world = World::new();
    world.base.link(&world.at("ws/src/a.ts"), "ws/alias.ts");
    verifies(world.check("read", &["alias.ts"]), &["src/a.ts"]);
}

#[test]
fn refuses_every_other_kind() {
    let world = World::new();
    // A call with no kind has an empty one here.
    for kind in ["execute", "delete", "move", "fetch", "other", ""] {
        refuses(world.check(kind, &["src/a.ts"]), Refusal::Kind);
    }
}

#[test]
fn verifies_one_existing_file_for_an_edit_and_keeps_it_from_read_only_as_well_as_no_access_paths() {
    let world = World::new();
    verifies(world.check("edit", &["src/a.ts"]), &["src/a.ts"]);
    // One file per write: Orrery's file gate writes one.
    refuses(
        world.check("edit", &["src/a.ts", "README.md"]),
        Refusal::TooManyLocations,
    );
    // A read-only path can be read but never judged writable.
    let sidecar = ".orrery/orrery.permissions.json";
    verifies(world.check("read", &[sidecar]), &[sidecar]);
    refuses(world.check("edit", &[sidecar]), Refusal::Protected);
    refuses(world.check("edit", &["secrets/key.pem"]), Refusal::Protected);
    // A new file is not an existing one: it stays with the person.
    refuses(world.check("edit", &["src/new.ts"]), Refusal::Missing);
    refuses(
        world.check("edit", &[&world.at("outside/passwd")]),
        Refusal::OutsideWorkspace,
    );
}

#[test]
fn refuses_missing_facts() {
    let world = World::new();
    refuses(world.check("read", &[]), Refusal::NoLocation);
    refuses(world.check("read", &["src/a.ts"; 33]), Refusal::TooManyLocations);
    let nope = world.at("nope");
    for cwd in [None, Some("ws"), Some(nope.as_str())] {
        let found = world.check_in("read", &["src/a.ts"], cwd, Some(&world.protected));
        refuses(found, Refusal::NoWorkspace);
    }
    let found = world.check_in("read", &["src/a.ts"], Some(&world.at("ws")), None);
    refuses(found, Refusal::NoProtectedPaths);
    refuses(world.check("read", &["src/missing.ts"]), Refusal::Missing);
    refuses(world.check("read", &["src/a.ts\0x"]), Refusal::Missing);
}

#[cfg(unix)]
#[test]
fn refuses_a_file_link_that_leads_outside_the_workspace() {
    let world = World::new();
    world.base.link(&world.at("outside/passwd"), "ws/src/innocent.ts");
    refuses(world.check("read", &["src/innocent.ts"]), Refusal::OutsideWorkspace);
}

#[test]
fn refuses_anything_whose_real_path_leaves_the_workspace() {
    let world = World::new();
    let is = |location: &str, refusal| assert_eq!(world.check("read", &[location]), Err(refusal), "{location}");
    is(&world.at("outside/passwd"), Refusal::OutsideWorkspace);
    is("../outside/passwd", Refusal::OutsideWorkspace);
    // A linked directory, then `..` taken from where the link leads.
    world.link_directory("outside", "ws/linkdir");
    is("linkdir/passwd", Refusal::OutsideWorkspace);
    world.base.mkdir("outside/deep");
    world.link_directory("outside/deep", "ws/deeplink");
    // Windows, and so Node there, takes `..` from the text before it follows a link: that is `ws/passwd`.
    let through_link = if cfg!(windows) {
        Refusal::Missing
    } else {
        Refusal::OutsideWorkspace
    };
    is("deeplink/../passwd", through_link);
    // A prefix that only looks like the workspace.
    is(&world.base.write("ws-evil/x", "x"), Refusal::OutsideWorkspace);
}

#[test]
fn refuses_directories_the_workspace_included() {
    let world = World::new();
    // A verified root does not verify what a recursive search reaches.
    refuses(world.check("read", &["src"]), Refusal::NotAFile);
    for location in ["src", ".", &world.at("ws")] {
        refuses(world.check("search", &[location]), Refusal::NotAFile);
    }
    // A directory that holds a protected path, or a link out, is refused before anyone would have to walk it.
    world.link_directory("outside", "ws/src/out");
    refuses(world.check("search", &["src"]), Refusal::NotAFile);
    refuses(world.check("search", &["src/a.ts", "src"]), Refusal::NotAFile);
}

#[test]
fn refuses_a_file_with_another_hard_link_whose_other_name_no_path_check_can_see() {
    let world = World::new();
    world.hard_link("outside/passwd", "ws/src/hard.ts");
    refuses(world.check("read", &["src/hard.ts"]), Refusal::LinkedFile);
    world.hard_link("ws/secrets/key.pem", "ws/src/key.ts");
    refuses(world.check("read", &["src/key.ts"]), Refusal::LinkedFile);
    world.hard_link("ws/README.md", "ws/src/readme-copy.md");
    refuses(world.check("read", &["README.md"]), Refusal::LinkedFile);
}

#[test]
fn refuses_protected_paths_directly_or_through_a_link_and_one_bad_location_refuses_the_call() {
    let world = World::new();
    refuses(world.check("read", &["secrets/key.pem"]), Refusal::Protected);
    world.link_directory("ws/secrets", "ws/src/s");
    refuses(world.check("read", &["src/s/key.pem"]), Refusal::Protected);
    refuses(world.check("search", &["src/a.ts", "secrets"]), Refusal::Protected);
    refuses(
        world.check("search", &["src/a.ts", "secrets/key.pem"]),
        Refusal::Protected,
    );
    let relative = ProtectedPaths {
        read_only: vec![],
        no_access: vec!["secrets".to_owned()],
        agent_areas: None,
    };
    let found = world.check_in("read", &["src/a.ts"], Some(&world.at("ws")), Some(&relative));
    refuses(found, Refusal::NoProtectedPaths);
    // Read-only Orrery files may be read, so they are not refused here; the rest of the policy still decides.
    let sidecar = ".orrery/orrery.permissions.json";
    verifies(world.check("read", &[sidecar]), &[sidecar]);
}

/// File systems the host may lack. They have POSIX paths.
#[cfg(unix)]
mod other_file_systems {
    use orrery_base::{NodeError, Result};
    use orrery_sys::fs::Stat;

    use super::*;

    /// A file system that ignores case: paths resolve and identify case-insensitively, and the real path
    /// is spelled as it was asked for.
    struct CaseInsensitive(HashMap<String, Stat>);

    impl CaseInsensitive {
        fn new() -> Self {
            let directories = [
                "/",
                "/case",
                "/case/ws",
                "/case/ws/src",
                "/case/ws/secrets",
                "/case/out",
            ];
            let files = ["/case/ws/src/a.ts", "/case/ws/secrets/key.pem", "/case/out/x"];
            let directories = directories.map(|path| (path, 0o040_755));
            let files = files.map(|path| (path, 0o100_644));
            let all = directories.into_iter().chain(files).zip(1..);
            CaseInsensitive(
                all.map(|((path, mode), ino)| (path.to_owned(), stat_of(mode, ino)))
                    .collect(),
            )
        }

        fn find(&self, path: &str) -> Result<Stat> {
            let name = path.trim_end_matches('/').to_lowercase();
            let name = if name.is_empty() { "/" } else { &name };
            let found = self.0.get(name).copied();
            Ok(found.ok_or_else(|| NodeError::of("ENOENT", "stat"))?)
        }
    }

    fn stat_of(mode: u32, ino: u64) -> Stat {
        Stat {
            dev: 1,
            ino,
            mode,
            nlink: 1,
            uid: 0,
            gid: 0,
            rdev: 0,
            size: 0,
            blksize: 0,
            blocks: 0,
            atime_ns: 0,
            mtime_ns: 0,
            ctime_ns: 0,
            birthtime_ns: 0,
        }
    }

    impl PlainRuleTargetIo for CaseInsensitive {
        fn realpath(&self, path: &str) -> Result<String> {
            self.find(path).map(|_| path.to_owned())
        }

        fn stat(&self, path: &str) -> Result<Stat> {
            self.find(path)
        }
    }

    fn check(io: &dyn PlainRuleTargetIo, location: &str, no_access: &[&str]) -> Verified {
        let protected = ProtectedPaths {
            read_only: vec![],
            no_access: no_access.iter().map(|path| (*path).to_owned()).collect(),
            agent_areas: None,
        };
        let locations = [location.to_owned()];
        verify_plain_rule_targets("read", &locations, Some("/case/ws"), Some(&protected), io)
    }

    /// The workspace directory is swapped while the target is resolved.
    struct Swapping {
        real: CaseInsensitive,
        swapped: Cell<bool>,
    }

    impl PlainRuleTargetIo for Swapping {
        fn realpath(&self, path: &str) -> Result<String> {
            if path.ends_with("a.ts") {
                self.swapped.set(true);
            }
            self.real.realpath(path)
        }

        fn stat(&self, path: &str) -> Result<Stat> {
            let stat = self.real.stat(path)?;
            let swapped = self.swapped.get() && path == "/case/ws";
            Ok(if swapped { Stat { ino: 999, ..stat } } else { stat })
        }
    }

    #[test]
    fn does_not_fold_case_for_containment() {
        let io = CaseInsensitive::new();
        verifies(check(&io, "src/a.ts", &[]), &["src/a.ts"]);
        // Same file by identity, spelled differently: the text no longer proves containment, so it is refused.
        refuses(check(&io, "/CASE/WS/src/a.ts", &[]), Refusal::OutsideWorkspace);
        refuses(check(&io, "/case/out/x", &[]), Refusal::OutsideWorkspace);
        // Text that looks contained but whose ancestors are no longer the workspace by identity is refused too.
        let lying = Swapping {
            real: io,
            swapped: Cell::new(false),
        };
        refuses(check(&lying, "src/a.ts", &[]), Refusal::OutsideWorkspace);
    }

    #[test]
    fn over_matches_protection_a_no_access_path_matches_by_identity_and_ignoring_case() {
        let io = CaseInsensitive::new();
        // The guard is spelled in another case than the target; the shared protected-path check alone would miss
        // it here.
        for (location, guard) in [
            ("secrets/key.pem", "/case/ws/SECRETS"),
            ("SECRETS/key.pem", "/case/ws/secrets"),
            ("secrets/key.pem", "/case/ws/Secrets/KEY.pem"),
            // A guard that does not exist still over-matches by case-folded text.
            ("src/a.ts", "/CASE/WS/SRC"),
        ] {
            refuses(check(&io, location, &[guard]), Refusal::Protected);
        }
        verifies(check(&io, "src/a.ts", &["/case/ws/secrets"]), &["src/a.ts"]);
    }

    /// Fails with `code` where `when` says so, given the call and its path.
    struct Failing<F> {
        real: CaseInsensitive,
        code: &'static str,
        when: F,
    }

    impl<F: Fn(&str, &str) -> bool> Failing<F> {
        fn or<T>(&self, call: &str, path: &str, answer: Result<T>) -> Result<T> {
            if (self.when)(call, path) {
                return Err(NodeError::of(self.code, call).into());
            }
            answer
        }
    }

    impl<F: Fn(&str, &str) -> bool> PlainRuleTargetIo for Failing<F> {
        fn realpath(&self, path: &str) -> Result<String> {
            self.or("realpath", path, self.real.realpath(path))
        }

        fn stat(&self, path: &str) -> Result<Stat> {
            self.or("stat", path, self.real.stat(path))
        }
    }

    /// A file system that gives no real identity.
    struct Nameless(CaseInsensitive);

    impl PlainRuleTargetIo for Nameless {
        fn realpath(&self, path: &str) -> Result<String> {
            self.0.realpath(path)
        }

        fn stat(&self, path: &str) -> Result<Stat> {
            Ok(Stat {
                ino: 0,
                ..self.0.stat(path)?
            })
        }
    }

    fn failing(code: &'static str, when: impl Fn(&str, &str) -> bool) -> Verified {
        let real = CaseInsensitive::new();
        check(&Failing { real, code, when }, "src/a.ts", &["/case/ws/secrets"])
    }

    #[test]
    fn refuses_as_unverifiable_when_identity_evidence_cannot_be_established() {
        const SECRETS: &str = "/case/ws/secrets";
        let on = |call: &'static str, name: &'static str| move |c: &str, path: &str| c == call && path == name;
        let base = CaseInsensitive::new();
        verifies(check(&base, "src/a.ts", &[SECRETS]), &["src/a.ts"]);
        for (what, found) in [
            // A guard the file system will not answer for: permission, I/O.
            ("a guard, EACCES", failing("EACCES", |_, path| path == SECRETS)),
            ("a guard's real path, EIO", failing("EIO", on("realpath", SECRETS))),
            // A guard that resolved and then vanished or would not answer before its identity was read:
            // incomplete evidence.
            ("a guard that vanished", failing("ENOENT", on("stat", SECRETS))),
            ("a guard under a file", failing("ENOTDIR", on("stat", SECRETS))),
            // The same transition for the target and the workspace.
            (
                "a target that vanished",
                failing("ENOENT", on("stat", "/case/ws/src/a.ts")),
            ),
            ("a workspace that vanished", failing("ENOENT", on("stat", "/case/ws"))),
            // An ancestor, the target, or the workspace whose identity cannot be read.
            ("the parent", failing("EACCES", on("stat", "/case/ws/src"))),
            ("an ancestor", failing("EACCES", on("stat", "/case"))),
            (
                "the target",
                failing("EPERM", |call, path| call == "realpath" && path.ends_with("a.ts")),
            ),
            ("the workspace", failing("EACCES", on("stat", "/case/ws"))),
            // An ancestor that vanished mid-check is not absence to shrug off: its identity was needed.
            ("the root that vanished", failing("ENOENT", on("stat", "/"))),
        ] {
            assert_eq!(found, Err(Refusal::Unverifiable), "{what}");
        }
        // Only absence is absence: a guard that confirmably does not exist at resolution is fine, and still
        // guards by text.
        verifies(failing("ENOENT", on("realpath", SECRETS)), &["src/a.ts"]);
        verifies(check(&base, "src/a.ts", &["/case/ws/gone"]), &["src/a.ts"]);
        verifies(check(&base, "src/a.ts", &["/case/ws/src/a.ts/x"]), &["src/a.ts"]);
        refuses(check(&Nameless(base), "src/a.ts", &[SECRETS]), Refusal::Unverifiable);
    }
}
