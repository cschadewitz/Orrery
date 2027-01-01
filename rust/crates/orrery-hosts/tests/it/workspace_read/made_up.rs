//! Made-up folders, links and refused locations, asked of the TypeScript daemon's own host, of this
//! one and of an SSH host's helper: the three give one answer.

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use orrery_base::json;
use orrery_contracts::agents::{
    WorkspaceCopy, WorkspaceCopyRequest, WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest, WorkspaceReads,
};
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::{Answer, Oracle};
use serde_json::Value;

use super::on_linux::this_machine;
use super::{helper, reads};
use crate::workspace_contained::copied;

/// Xorshift: the same folders at every run.
struct Random(u32);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % n
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len())]
    }
}

/// A workspace `ws` with folders, files and links in it and around it, and the names that were made.
struct Folders {
    dir: TempWorkspace,
    names: Vec<String>,
}

impl Folders {
    fn made_up(random: &mut Random) -> Self {
        let dir = TempWorkspace::new();
        let mut made = Folders {
            dir,
            names: vec!["ws".to_owned(), "out".to_owned()],
        };
        for name in ["ws", "out"] {
            fs::create_dir(made.at(name)).unwrap();
        }
        for _ in 0..4 + random.below(20) {
            made.add(random);
        }
        made
    }

    fn at(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    fn some<'a>(&'a self, random: &mut Random) -> &'a str {
        &self.names[random.below(self.names.len())]
    }

    /// One more entry. What cannot be made, such as one below a file, is left out.
    fn add(&mut self, random: &mut Random) {
        let parent = self.some(random).to_owned();
        let name = random.pick(&["a", "b", "c", "a.1.tmp", "a.tmp", "ws", "é", "..c", " "]);
        let path = format!("{parent}/{name}");
        let at = self.at(&path);
        let made = match random.below(8) {
            0..2 => fs::create_dir(&at),
            2..5 if !fs::exists(&at).unwrap_or(true) => fs::write(&at, &path),
            5 => fs::hard_link(self.at(self.some(random)), &at),
            6 => symlink(self.at(self.some(random)), &at),
            _ => {
                let up = "../".repeat(random.below(4));
                symlink(format!("{up}{}", random.pick(&["a", "b", "out", "ws/a", "."])), &at)
            }
        };
        if made.is_ok() {
            self.names.push(path);
        }
    }

    /// A path as a caller might write it: to something that was made, or nearly.
    fn asked(&self, random: &mut Random) -> String {
        let mut name = self.some(random);
        for _ in 0..4 {
            if !name.starts_with("ws/") {
                name = self.some(random);
            }
        }
        let mut path = match name.strip_prefix("ws/") {
            Some(name) if !random.one_in(4) => name.to_owned(),
            _ if random.one_in(3) => format!("../{name}"),
            _ => self.at(name),
        };
        for _ in 0..random.below(5).saturating_sub(2) {
            match random.below(7) {
                0 => path.push('/'),
                1 => path.push_str("/.."),
                2 => path.insert_str(0, "./"),
                3 => path = path.replacen('/', "//", 1),
                4 => write!(path, "/{}", random.pick(&["a", "b", "c", "..c"])).unwrap(),
                5 => path = path.replacen('/', "/x/../", 1),
                _ => path = path.replacen('/', "/./", 1),
            }
        }
        path
    }

    fn request(&self, random: &mut Random) -> WorkspaceCopyRequest {
        let root = if random.one_in(6) { self.some(random) } else { "ws" };
        let mut refuse = Vec::new();
        for _ in 0..random.below(4) {
            let mut at = self.at(self.some(random));
            if random.one_in(4) {
                at.push_str(random.pick(&["/a", "/none", "/.."]));
            }
            refuse.push(at);
        }
        WorkspaceCopyRequest {
            root: self.at(root),
            root_may_be_link: random.one_in(2),
            path: self.asked(random),
            refuse,
            max_bytes: if random.one_in(5) { 5 } else { 1000 },
            known: None,
        }
    }
}

fn as_json(request: &WorkspaceCopyRequest) -> Value {
    let mut json = json!({
        "root": request.root,
        "rootMayBeLink": request.root_may_be_link,
        "path": request.path,
        "refuse": request.refuse,
        "maxBytes": request.max_bytes,
    });
    if let Some(known) = &request.known {
        json["known"] = known.as_str().into();
    }
    json
}

async fn looked(reads: &dyn WorkspaceReads, request: &WorkspaceLookRequest) -> Value {
    match reads.look(request).await.unwrap() {
        WorkspaceLook::Looked { files } => {
            let of =
                |file: &WorkspaceEntry| json!({ "path": file.path, "size": file.size, "changedAt": file.changed_at });
            json!({ "files": files.iter().map(|file| file.as_ref().map(of)).collect::<Vec<_>>() })
        }
        WorkspaceLook::Gone => json!({ "outcome": "gone" }),
        WorkspaceLook::Unsupported { detail } => json!({ "outcome": "unsupported", "detail": detail }),
    }
}

async fn answered(reads: &dyn WorkspaceReads, request: &WorkspaceCopyRequest) -> (WorkspaceCopy, Value) {
    let (answer, text) = copied(reads, request).await;
    let json = match &answer {
        WorkspaceCopy::Copied {
            size,
            version,
            path,
            redacted: false,
        } => {
            json!({ "outcome": "copied", "size": size, "version": version, "path": path })
        }
        WorkspaceCopy::Unchanged { path } => json!({ "outcome": "unchanged", "path": path }),
        WorkspaceCopy::Refused { reason } => json!({ "outcome": "refused", "reason": reason.as_str() }),
        WorkspaceCopy::TooLarge { size } => json!({ "outcome": "tooLarge", "size": size }),
        WorkspaceCopy::Changed => json!({ "outcome": "changed" }),
        WorkspaceCopy::Gone => json!({ "outcome": "gone" }),
        WorkspaceCopy::Unsupported { detail } => json!({ "outcome": "unsupported", "detail": detail }),
        // Of another daemon's files alone (#2543).
        WorkspaceCopy::Copied { .. } | WorkspaceCopy::Withheld { .. } => panic!("{answer:?}"),
    };
    // The recorder hands bytes on as Latin-1.
    let text: String = text.bytes().map(char::from).collect();
    (answer, json!({ "answer": json, "text": text }))
}

#[test]
fn answers_as_the_typescript_daemon_on_made_up_folders() {
    let Some(mut oracle) = Oracle::start("hosts/workspace-read") else {
        return;
    };
    let mut random = Random(2539);
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    local(async {
        let (here, there) = (this_machine(), helper(""));
        for _ in 0..80 {
            let folders = Folders::made_up(&mut random);
            // Older than a change has to be for the next one to show.
            tokio::time::sleep(Duration::from_millis(60)).await;
            for _ in 0..40 {
                let mut request = folders.request(&mut random);
                for _ in 0..2 {
                    let input = as_json(&request);
                    let (answer, actual) = answered(reads(&here), &request).await;
                    oracle.check("copy", &input.to_string(), &Answer::json(&actual));
                    // Python's `normpath` drops a slash at the end, after which Node finds no file.
                    if !request.path.ends_with('/') {
                        let there = answered(reads(&there), &request).await.1;
                        assert_eq!(there, actual, "over the helper: {input}");
                    }
                    let kind = actual["answer"]["reason"]
                        .as_str()
                        .or(actual["answer"]["outcome"].as_str());
                    *seen.entry(kind.unwrap().to_owned()).or_default() += 1;
                    let WorkspaceCopy::Copied { version, .. } = answer else {
                        break;
                    };
                    request.known = Some(version);
                }
            }
        }
    });
    println!("{seen:?}");
    for kind in [
        "copied",
        "unchanged",
        "gone",
        "tooLarge",
        "outside",
        "protected",
        "missing",
        "not-a-file",
    ] {
        assert!(seen.get(kind).is_some_and(|times| *times > 20), "{kind}: {seen:?}");
    }
}

#[test]
fn lists_what_the_typescript_daemon_lists_of_made_up_folders() {
    let Some(mut oracle) = Oracle::start("hosts/workspace-list") else {
        return;
    };
    let mut random = Random(2544);
    let mut listed = 0;
    local(async {
        let (here, there) = (this_machine(), helper(""));
        for _ in 0..150 {
            let folders = Folders::made_up(&mut random);
            for _ in 0..6 {
                let one = folders.request(&mut random);
                let paths = (0..random.below(40)).map(|_| folders.asked(&mut random));
                let request = WorkspaceLookRequest {
                    root: one.root,
                    root_may_be_link: one.root_may_be_link,
                    // Python's `normpath` drops a slash at the end, after which Node finds no file.
                    paths: paths.filter(|path| !path.ends_with('/')).collect(),
                    refuse: one.refuse,
                };
                let input = json!({
                    "root": request.root,
                    "rootMayBeLink": request.root_may_be_link,
                    "paths": request.paths,
                    "refuse": request.refuse,
                });
                let actual = looked(reads(&here), &request).await;
                oracle.check("look", &input.to_string(), &Answer::json(&actual));
                assert_eq!(
                    looked(reads(&there), &request).await,
                    actual,
                    "over the helper: {input}"
                );
                let files = actual["files"].as_array().map_or(&[][..], Vec::as_slice);
                listed += files.iter().filter(|file| !file.is_null()).count();
            }
        }
    });
    assert!(listed > 1000, "only {listed} files were listed");
}
