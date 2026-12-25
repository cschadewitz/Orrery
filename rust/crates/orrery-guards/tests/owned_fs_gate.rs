//! From `owned-fs-703.test.ts`: the parts that need no agent. The rest of it is the ACP session's.

mod common;

use common::{Dir, json, policy, within};
use orrery_base::node_path::join;
use orrery_contracts::agents::{FsAccess, OwnedFsTarget};
use orrery_guards::owned_fs_gate::{explain_fs_call, fs_tool_call, resolve_owned_fs_target, stricter_explanation};
use orrery_js::json::to_value;
use orrery_model::PermissionDecision::{Allow, Ask, Deny};
use orrery_model::permission::{PermissionBasis, PermissionExplanation};
use orrery_sys::fs::{LinkKind, sync};

#[test]
fn is_decided_as_the_kind_an_ask_for_it_would_carry() {
    assert_eq!(
        to_value(&fs_tool_call("/w/a.ts", FsAccess::Read, None)),
        json!({
            "toolCallId": "orrery-fs-read",
            "title": "Read /w/a.ts",
            "kind": "read",
            "locations": [{ "path": "/w/a.ts" }],
        })
    );
    let write = to_value(&fs_tool_call("/w/a.ts", FsAccess::Write, Some("op-1")));
    assert_eq!(write["toolCallId"], "op-1");
    assert_eq!(write["kind"], "edit");
    assert_eq!(write["title"], "Write /w/a.ts");
    let policy = policy(
        Ask,
        json!([{ "match": { "kind": "edit", "path": "a.ts" }, "decision": "deny" }]),
    );
    let decide = |access| explain_fs_call(&policy, "/w/a.ts", access, &within("/w")).decision;
    assert_eq!(decide(FsAccess::Write), Deny);
    assert_eq!(decide(FsAccess::Read), Ask);
}

#[test]
fn resolves_a_target_under_the_root_it_is_in_as_that_root_is_written() {
    let d = Dir::new();
    let real = d.at("real");
    std::fs::create_dir_all(format!("{real}/src")).unwrap();
    let via = d.at("via");
    sync::symlink(&real, &via, LinkKind::Dir).unwrap();
    let physical = sync::realpath_native(&real).unwrap();
    let roots = [via.clone()];
    assert_eq!(
        resolve_owned_fs_target(&d.at("via/src/new.ts"), &roots),
        OwnedFsTarget::Inside {
            io: join(&[&physical, "src", "new.ts"]),
            as_written: d.at("via/src/new.ts"),
        }
    );
    // The root itself is inside.
    assert_eq!(
        resolve_owned_fs_target(&via, &roots),
        OwnedFsTarget::Inside {
            io: physical,
            as_written: via.clone(),
        }
    );
    assert_eq!(
        resolve_owned_fs_target(&d.at("elsewhere"), &roots),
        OwnedFsTarget::Outside
    );
    // `..` from where the link leads, not from where it was written.
    assert_eq!(
        resolve_owned_fs_target(&format!("{via}/../elsewhere"), &roots),
        OwnedFsTarget::Outside
    );
}

#[test]
fn refuses_a_link_that_leads_outside_the_roots_existing_target_or_not() {
    let (d, outside) = (Dir::new(), Dir::new());
    std::fs::write(outside.at("victim.txt"), "safe").unwrap();
    for (target, name) in [
        ("victim.txt", "link.txt"),
        ("created.txt", "dangling.txt"),
        (".", "out"),
    ] {
        sync::symlink(outside.at(target), d.at(name), LinkKind::Auto).unwrap();
    }
    let roots = [d.path().to_owned()];
    for path in ["link.txt", "dangling.txt", "out/new.txt"] {
        assert_eq!(
            resolve_owned_fs_target(&d.at(path), &roots),
            OwnedFsTarget::Outside,
            "{path}"
        );
    }
}

#[test]
fn a_target_or_a_root_that_cannot_be_resolved_is_unresolvable() {
    let d = Dir::new();
    sync::symlink(d.at("loop"), d.at("loop"), LinkKind::Auto).unwrap();
    let inside = d.at("a.ts");
    let root = d.path().to_owned();
    assert_eq!(
        resolve_owned_fs_target(&d.at("loop"), std::slice::from_ref(&root)),
        OwnedFsTarget::Unresolvable
    );
    // The first root that cannot be resolved ends it, even with one after it that holds the path.
    assert_eq!(
        resolve_owned_fs_target(&inside, &[d.at("loop"), root]),
        OwnedFsTarget::Unresolvable
    );
    assert_eq!(resolve_owned_fs_target(&inside, &[]), OwnedFsTarget::Outside);
}

#[test]
fn the_stricter_answer_stands_and_the_first_on_a_tie() {
    let of = PermissionExplanation::new;
    let stricter = |a, b| stricter_explanation(of(a, PermissionBasis::Rule), of(b, PermissionBasis::Default));
    for (a, b, decision, basis) in [
        (Allow, Deny, Deny, PermissionBasis::Default),
        (Deny, Ask, Deny, PermissionBasis::Rule),
        (Ask, Allow, Ask, PermissionBasis::Rule),
        (Ask, Ask, Ask, PermissionBasis::Rule),
    ] {
        let answer = stricter(a, b);
        assert_eq!((answer.decision, answer.basis), (decision, basis));
    }
}
