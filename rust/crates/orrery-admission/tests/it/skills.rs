//! From the skill tests of packages/engine/test/capabilities.test.ts.
#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::path::Path;

use orrery_admission::capabilities::skills::{
    DeliveredSkill, ReadSkillOptions, SKILL_DELIVERY_MAX_BYTES, SKILL_DELIVERY_MAX_FILES, SkillDeliveryBudget,
    SkillFile, SkillRefusal, read_skill_files, read_skill_for_delivery, skill_digest, skill_files_digest,
    skill_resource_uri,
};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

/// Elsewhere the folder of a skill is refused whatever is in it.
const DELIVERS_FOLDERS: bool = cfg!(target_os = "linux");

fn temp() -> TempDir {
    tempfile::Builder::new()
        .prefix("orrery-capabilities-")
        .tempdir()
        .unwrap()
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn write(dir: &TempDir, name: &str, content: impl AsRef<[u8]>) {
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[cfg(target_os = "linux")]
fn chmod(dir: &TempDir, name: &str, mode: u32) {
    fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(mode)).unwrap();
}

fn deliver(dir: &TempDir, path: &str) -> Result<DeliveredSkill, SkillRefusal> {
    let mut budget = SkillDeliveryBudget::default();
    read_skill_for_delivery(path, path, Some(text(dir.path())), None, &mut budget)
}

fn read(dir: &TempDir, path: &str) -> Result<usize, SkillRefusal> {
    read_skill_files(path, Some(text(dir.path())), &ReadSkillOptions::default()).map(|read| read.entries)
}

#[test]
fn digests_and_names_files_as_typescript_does() {
    orrery_vectors::load("admission/skills.digest").check(|case| {
        let files: Vec<HashMap<String, String>> = case.input();
        let file = |file: &HashMap<String, String>| SkillFile {
            rel: file["rel"].clone(),
            bytes: file["text"].clone().into_bytes(),
        };
        Answer::json(&skill_files_digest(&files.iter().map(file).collect::<Vec<_>>()))
    });
    orrery_vectors::load("admission/skills.uri").check(|case| {
        let input: HashMap<String, String> = case.input();
        Answer::json(&skill_resource_uri(&input["id"], &input["rel"], &input["digest"]))
    });
}

#[test]
fn hashes_a_directory_by_relative_path_size_and_content() {
    let (a, b) = (temp(), temp());
    for root in [&a, &b] {
        write(root, "skill/SKILL.md", "# Review\n");
        write(root, "skill/refs/checklist.md", "- one\n");
    }
    let first = skill_digest("skill", Some(text(a.path()))).unwrap();
    assert_eq!(skill_digest(text(&b.path().join("skill")), None).unwrap(), first);
    write(&b, "skill/refs/checklist.md", "- two\n");
    assert_ne!(skill_digest("skill", Some(text(b.path()))).unwrap(), first);
}

#[test]
fn hashes_a_single_file_and_refuses_links_missing_and_unanchored_paths() {
    let dir = temp();
    write(&dir, "style.md", "be terse");
    let base = Some(text(dir.path()));
    skill_digest("style.md", base).unwrap();
    fs::create_dir(dir.path().join("linked")).unwrap();
    symlink(dir.path().join("style.md"), dir.path().join("linked/SKILL.md")).unwrap();
    let refused = [
        (
            skill_digest("linked", base),
            "skill 'SKILL.md' contains a symbolic link, which Orrery does not follow",
        ),
        (skill_digest("missing", base), "skill path 'missing' does not exist"),
        (
            skill_digest("style.md", None),
            "skill path 'style.md' is relative, and no config directory is known to resolve it against",
        ),
    ];
    for (answer, error) in refused {
        let expected = SkillRefusal {
            error: error.into(),
            too_large: false,
        };
        assert_eq!(answer, Err(expected));
    }
}

#[test]
fn reads_within_the_byte_budget_and_refuses_past_it() {
    let dir = temp();
    write(&dir, "s/a.md", "12345");
    write(&dir, "s/b.md", "67890");
    let bounded = |max_bytes| {
        let options = ReadSkillOptions {
            max_bytes,
            ..Default::default()
        };
        read_skill_files("s", Some(text(dir.path())), &options)
    };
    let read = bounded(10).unwrap();
    assert_eq!((read.bytes, read.entries), (10, 3));
    let contents: Vec<_> = read.files.iter().map(|file| file.bytes.as_slice()).collect();
    assert_eq!(contents, [b"12345", b"67890"]);
    let refusal = SkillRefusal {
        error: "skill 's' is larger than 9 bytes".into(),
        too_large: true,
    };
    assert_eq!(bounded(9), Err(refusal));
    if !DELIVERS_FOLDERS {
        return;
    }
    // Delivery charges each file the block that names it too, before reading it.
    let mut budget = SkillDeliveryBudget { bytes: 10, entries: 64 };
    let delivered = read_skill_for_delivery("s", "s", Some(text(dir.path())), None, &mut budget);
    assert!(delivered.unwrap_err().too_large);
}

#[test]
fn spends_one_budget_across_all_of_a_steps_skills() {
    if !DELIVERS_FOLDERS {
        return;
    }
    let dir = temp();
    for (name, files) in [("a", 20), ("b", 20), ("c", 30)] {
        for i in 0..files {
            write(&dir, &format!("{name}/f{i}.md"), "");
        }
    }
    let mut budget = SkillDeliveryBudget::default();
    let mut deliver =
        |name: &str| read_skill_for_delivery(name, name, Some(text(dir.path())), None, &mut budget).map(|_| budget);
    // 21 entries spent, and 20 empty files' blocks paid for in bytes.
    let after = deliver("a").unwrap();
    assert_eq!(after.entries, SKILL_DELIVERY_MAX_FILES - 21);
    assert!(after.bytes < SKILL_DELIVERY_MAX_BYTES - 20 * 100);
    assert_eq!(deliver("b").unwrap().entries, SKILL_DELIVERY_MAX_FILES - 42);
    // A third of about the same size no longer fits: refused, and nothing more is spent.
    assert!(deliver("c").unwrap_err().too_large);
    assert_eq!(budget.entries, SKILL_DELIVERY_MAX_FILES - 42);
}

#[test]
fn stops_listing_a_directory_past_the_entry_budget() {
    let dir = temp();
    for i in 0..1100 {
        write(&dir, &format!("huge/f{i}"), "");
    }
    let refusal = SkillRefusal {
        error: "skill 'huge' has more than 1024 files and directories".into(),
        too_large: true,
    };
    assert_eq!(read(&dir, "huge"), Err(refusal));
}

#[test]
fn refuses_links_and_anything_that_is_not_a_regular_file() {
    let dir = temp();
    write(&dir, "real.md", "x");
    symlink(dir.path().join("real.md"), dir.path().join("top.md")).unwrap();
    fs::create_dir(dir.path().join("outer")).unwrap();
    symlink(dir.path(), dir.path().join("outer/inner")).unwrap();
    for name in ["top.md", "outer"] {
        assert!(read(&dir, name).unwrap_err().error.contains("symbolic link"));
    }
    fs::create_dir(dir.path().join("piped")).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(dir.path().join("piped/fifo"))
        .status();
    if made.is_ok_and(|status| status.success()) {
        assert!(read(&dir, "piped").unwrap_err().error.contains("neither a file"));
    }
}

#[test]
fn bounds_how_many_files_a_skill_may_bring() {
    let dir = temp();
    for i in 0..64 {
        write(&dir, &format!("many/f{i}.md"), "");
    }
    // 64 empty files and the directory itself: one entry too many for delivery.
    let refusal = SkillRefusal {
        error: "skill 'many' has more than 64 files and directories".into(),
        too_large: true,
    };
    if DELIVERS_FOLDERS {
        assert_eq!(deliver(&dir, "many"), Err(refusal));
    }
    assert_eq!(read(&dir, "many"), Ok(65));
}

#[test]
#[cfg(target_os = "linux")]
fn delivers_only_from_under_directories_no_one_else_can_change() {
    let dir = temp();
    write(&dir, "shared/review/SKILL.md", "x");
    chmod(&dir, "shared", 0o755);
    deliver(&dir, "shared/review").unwrap();
    // Group-writable and not sticky: someone else could swap what is below it.
    chmod(&dir, "shared", 0o775);
    let refusal = deliver(&dir, "shared/review").unwrap_err();
    let expected = "is under a directory that someone other than root or the daemon's account can change";
    assert!(refusal.error.contains(expected), "{refusal:?}");
    // A sticky one is fine: others cannot rename or remove what they do not own.
    chmod(&dir, "shared", 0o1777);
    deliver(&dir, "shared/review").unwrap();
    // Reached through a link above it, it is read at its real place.
    symlink(dir.path().join("shared"), dir.path().join("alias")).unwrap();
    deliver(&dir, "alias/review").unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn keeps_a_leading_byte_order_mark_and_refuses_what_is_not_text_or_changed() {
    let dir = temp();
    write(&dir, "bom.md", "\u{feff}# Review\n");
    let read = deliver(&dir, "bom.md").unwrap();
    assert_eq!(read.files[0].rel, "bom.md");
    assert_eq!(read.files[0].text, "\u{feff}# Review\n");
    assert_eq!(skill_digest("bom.md", Some(text(dir.path()))), Ok(read.digest.clone()));

    write(&dir, "binary.md", [0xff, 0xfe]);
    let error = "skill 'binary.md' file 'binary.md' is not UTF-8 text, and skills are delivered as text";
    assert_eq!(deliver(&dir, "binary.md").unwrap_err().error, error);
    let mut budget = SkillDeliveryBudget::default();
    let changed = read_skill_for_delivery("b", "bom.md", Some(text(dir.path())), Some("sha256:0"), &mut budget);
    let error = format!(
        "skill 'b' changed since the run was launched (now {}); start a new run to use it",
        read.digest
    );
    assert_eq!(changed.unwrap_err().error, error);
    assert_eq!(budget, SkillDeliveryBudget::default());
}
