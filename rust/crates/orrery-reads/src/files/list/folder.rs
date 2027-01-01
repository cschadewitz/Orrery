//! One page of the files in one folder of a run (#2544), in the order of their paths.
//! From packages/daemon/src/files/list/folder.ts.
//!
//! The names come from two places: the paths the run's own file tools wrote, and what git calls
//! changed since the commit the run began at. A page takes the next names of both together, and only
//! those are looked at on the host, in one batch or two. The host decides which of them are files that
//! may be served, by the rules of a `workspace` ref; the rest are left out without a word. It is asked
//! first, and also about no names: git is not run in a folder from which no file would be served.
//!
//! git is asked again for each page and gives every name, but no more than a page of them is kept, so
//! the number of changed files costs time on the host and no memory here.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_contracts::agents::{
    ChangesGap, WorkspaceChanges, WorkspaceChangesRequest, WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest,
    WorkspaceReads,
};
use orrery_js::string::{compare, is_well_formed, len};
use orrery_protocol::WORKSPACE_PATH_MAX;

use super::gaps::Gap;
use crate::files::workspace::Folder;

pub struct FolderFiles {
    pub folder: Folder,
    /// The paths the run's file tools wrote, relative to the folder where that is known, and by which step.
    pub written: IndexMap<String, String>,
    /// The commit git compares with; absent where none is recorded.
    pub base: Option<String>,
    /// Left out: what is on the list already, or is another step's.
    pub without: HashSet<String>,
}

pub struct ListedFile {
    pub entry: WorkspaceEntry,
    pub step_run_id: Option<String>,
}

#[derive(Default)]
pub struct FolderPage {
    pub files: Vec<ListedFile>,
    /// The last name looked at; absent when there are no more.
    pub next: Option<String>,
    pub gaps: BTreeSet<Gap>,
}

impl FolderPage {
    /// No files, for one reason.
    pub fn without(gap: Gap) -> Self {
        FolderPage {
            gaps: BTreeSet::from([gap]),
            ..FolderPage::default()
        }
    }
}

/// Which page, and what is not to be on it.
pub struct Ask<'a> {
    pub after: &'a str,
    pub count: usize,
    pub refuse: Vec<String>,
    pub is_protected: &'a dyn Fn(&str) -> bool,
}

pub async fn page_of_folder(reads: &dyn WorkspaceReads, files: &FolderFiles, ask: Ask<'_>) -> Result<FolderPage> {
    let FolderFiles {
        folder,
        written,
        base,
        without,
    } = files;
    let Ask {
        after,
        count,
        refuse,
        is_protected,
    } = ask;
    if !reads.has_look() {
        return Ok(FolderPage::without(Gap::Unsupported));
    }
    let gaps = RefCell::new(BTreeSet::new());
    // Whether a name may be on the list, as far as the name goes.
    let is_listed = |name: &str| {
        let listed = is_nameable(name) && !is_protected(name);
        if !listed {
            gaps.borrow_mut().insert(Gap::Names);
        }
        listed
    };
    let is_next = |name: &str| compare(name, after) == Ordering::Greater;
    let seen = async |paths: Vec<String>| -> Result<Result<HashMap<String, WorkspaceEntry>, Gap>> {
        let request = WorkspaceLookRequest {
            root: folder.cwd.clone(),
            root_may_be_link: folder.chosen,
            paths,
            refuse: refuse.clone(),
        };
        Ok(match reads.look(&request).await? {
            WorkspaceLook::Looked { files } => {
                let found = request.paths.into_iter().zip(files);
                Ok(found.filter_map(|(path, file)| Some((path, file?))).collect())
            }
            WorkspaceLook::Gone => Err(Gap::Gone),
            WorkspaceLook::Unsupported { .. } => Err(Gap::Unsupported),
        })
    };

    // One more than the page holds says whether there is another.
    let mut names = Smallest::new(count + 1);
    for name in written.keys() {
        if is_listed(name) && is_next(name) && !without.contains(name) {
            names.add(name);
        }
    }
    // Also when there are none: whether the host serves files of this folder at all.
    let by_tools = match seen(names.sorted()).await? {
        Ok(found) => found,
        Err(gap) => return Ok(FolderPage::without(gap)),
    };

    // Where a tool's path leads when it is not the file's own: that place may be on the list by itself.
    let elsewhere: HashSet<&str> = by_tools
        .iter()
        .filter(|(name, entry)| **name != entry.path)
        .map(|(_, entry)| entry.path.as_str())
        .collect();
    let listed_by_git = RefCell::new(HashSet::new());
    let names = RefCell::new(names);
    if let Some(base) = base {
        if !reads.has_changes() {
            return Ok(FolderPage::without(Gap::Unsupported));
        }
        let request = WorkspaceChangesRequest {
            root: folder.cwd.clone(),
            root_may_be_link: folder.chosen,
            base: base.clone(),
            ..WorkspaceChangesRequest::default()
        };
        let changed = |name: Option<&str>| {
            let Some(name) = name else {
                gaps.borrow_mut().insert(Gap::Names);
                return;
            };
            if !is_listed(name) || without.contains(name) {
                return;
            }
            if elsewhere.contains(name) {
                listed_by_git.borrow_mut().insert(name.to_owned());
            }
            if is_next(name) && !written.contains_key(name) {
                names.borrow_mut().add(name);
            }
        };
        match reads.changes(&request, &changed).await? {
            WorkspaceChanges::Gone => return Ok(FolderPage::without(Gap::Gone)),
            WorkspaceChanges::Listed { gaps: found } => gaps.borrow_mut().extend(found.into_iter().map(gap_of)),
            WorkspaceChanges::NoGit | WorkspaceChanges::Failed { .. } => {
                gaps.borrow_mut().insert(Gap::Changed);
            }
        }
    }

    let mut page = names.into_inner().sorted();
    let more = page.len() > count;
    page.truncate(count);
    let unwritten = page.iter().filter(|name| !written.contains_key(*name));
    let unwritten: Vec<String> = unwritten.cloned().collect();
    let by_git = if unwritten.is_empty() {
        HashMap::new()
    } else {
        match seen(unwritten).await? {
            Ok(found) => found,
            Err(gap) => return Ok(FolderPage::without(gap)),
        }
    };
    let listed_by_git = listed_by_git.into_inner();
    let mut given = HashSet::new();
    let mut files = Vec::new();
    for name in &page {
        let Some(entry) = by_tools.get(name).or_else(|| by_git.get(name)) else {
            continue;
        };
        let path = &entry.path;
        if given.contains(path) {
            continue;
        }
        if path != name {
            // A changed link is not a file of its own; a file reached through one is listed once, as itself.
            let itself = written.contains_key(path) || listed_by_git.contains(path) || without.contains(path);
            if !by_tools.contains_key(name) || itself || !is_listed(path) {
                continue;
            }
        }
        given.insert(path.clone());
        files.push(ListedFile {
            entry: entry.clone(),
            step_run_id: written.get(name).cloned(),
        });
    }
    Ok(FolderPage {
        files,
        next: page.pop().filter(|_| more),
        gaps: gaps.take(),
    })
}

fn gap_of(gap: ChangesGap) -> Gap {
    match gap {
        ChangesGap::Time | ChangesGap::Size => Gap::Limit,
        ChangesGap::Changed => Gap::Changed,
        ChangesGap::Untracked => Gap::Untracked,
        ChangesGap::Nested => Gap::Nested,
    }
}

/// Whether a `workspace` ref can carry the path.
fn is_nameable(path: &str) -> bool {
    len(path) <= WORKSPACE_PATH_MAX as usize && !path.contains(char::is_control) && is_well_formed(path)
}

/// Keeps the first few of any number of names, in their order, each once.
struct Smallest {
    names: Vec<String>,
    last: Option<String>,
    count: usize,
}

impl Smallest {
    fn new(count: usize) -> Self {
        Smallest {
            names: Vec::new(),
            last: None,
            count,
        }
    }

    fn add(&mut self, name: &str) {
        let is_past = |last: &String| compare(name, last) != Ordering::Less;
        if self.last.as_ref().is_some_and(is_past) {
            return;
        }
        self.names.push(name.to_owned());
        if self.names.len() >= 2 * self.count {
            self.settle();
        }
    }

    fn settle(&mut self) {
        self.names.sort_unstable_by(|a, b| compare(a, b));
        self.names.dedup();
        self.names.truncate(self.count);
        if self.names.len() == self.count {
            self.last = self.names.last().cloned();
        }
    }

    fn sorted(&mut self) -> Vec<String> {
        self.settle();
        self.names.clone()
    }
}
