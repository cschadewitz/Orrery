//! `files.list` (#2544, incubating flag `remote-files`): which files a run or one of its steps has.
//! From packages/daemon/src/files/list/model.ts.
//!
//! First what the run's log recorded, newest first: what steps delivered, each in its latest version,
//! and what agents returned. Then the files in the folders the run worked in, by path (`folder.rs`),
//! for a caller who may read them. A file that a step delivered, also as an earlier version, is not
//! listed once more from its folder.
//!
//! **Which folder.** The run's own, and any that a step's agent had to itself. Only the run's own can
//! have a recorded commit to compare with. Asked about a step, the list has what that step delivered,
//! returned and wrote, and of what git calls changed in a folder it shared, all but the files another
//! step's tool wrote: such an entry has no `stepRunId`, because nothing says which step did it.
//!
//! **A step that another daemon ran** has what it delivered and returned here. The paths its tools named
//! are in that daemon's workspace, and may be the same as paths of this one, so they are left out. Who ran
//! a step is on record with the delegation. The log need not show it: such a step may have named no file.
//!
//! **Pages.** The order does not depend on when a page is asked for, and the cursor says after which
//! file to go on, so a file that does not change is on exactly one page. What the log recorded after
//! the first page is left for the next listing.
//!
//! The caller is the guard's (`orrery_auth::guard`), before any of this runs.

mod cursor;
mod folder;
mod gaps;
mod run_log;

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::errors::run_not_found;
use orrery_base::node_path::posix;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_hosts::workspace_read::posix_workspace_path;
use orrery_js::date::{MAX_TIME, to_iso_string};
use orrery_js::string::compare;
use orrery_model::media_types::binary_media_type_of_path;
use orrery_protocol::{
    FILES_LIST_DEFAULT_LIMIT, FileEntry, FileEntrySource, FileRef, FilesListParams, FilesListResult, OPAQUE_MEDIA_TYPE,
    WorkspaceFileRef,
};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::EventRange;
use tokio::sync::Semaphore;

use self::cursor::{After, Cursors, Place};
use self::folder::{Ask, FolderFiles, FolderPage, ListedFile, page_of_folder};
use self::gaps::{Gap, incomplete};
use self::run_log::{RunLog, RunLogs};
use super::name::{Named, media_type_of_name, plain, safe_file_name};
use super::run_files::FoundFile;
use super::workspace::{Folder, WorkspaceFileOptions, folder_of_run, folder_of_step, hosts_of, is_run_id, protection};

/// Listings that look at one host at once. Further ones wait.
const LOOKS_PER_HOST: usize = 2;

pub struct FileList {
    orc: Rc<dyn OrchestratorControl>,
    /// Absent: this daemon was not told what to refuse, and lists no workspace file.
    options: Option<Rc<WorkspaceFileOptions>>,
    cursors: Cursors,
    logs: RunLogs,
    lanes: RefCell<HashMap<String, Rc<Semaphore>>>,
}

/// A folder of a run, by the step it belongs to: "" for the run's own, which comes first.
struct Kept {
    key: String,
    files: FolderFiles,
    gaps: Vec<Gap>,
}

impl FileList {
    pub fn new(orc: Rc<dyn OrchestratorControl>, options: Option<Rc<WorkspaceFileOptions>>) -> Self {
        FileList {
            logs: RunLogs::new(orc.clone()),
            orc,
            options,
            cursors: Cursors::default(),
            lanes: RefCell::default(),
        }
    }

    /// `folders`: whether this caller may read files of the folders the run worked in.
    pub async fn list(&self, params: FilesListParams, folders: bool) -> Result<FilesListResult> {
        let FilesListParams {
            run_id,
            step_run_id,
            cursor,
            limit,
        } = params;
        let step_run_id = step_run_id.as_deref();
        let limit = limit.unwrap_or(FILES_LIST_DEFAULT_LIMIT) as usize;
        if !is_run_id(&run_id) {
            return Err(run_not_found(&run_id));
        }
        let state = self.orc.get_state(&run_id).await?;
        let stores = self.orc.stores();
        // The check before any read of what a run left: the state may be a kept one.
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        stores.events.read_range(&run_id, first).await?;
        let mut listed = FilesListResult {
            withheld: !folders,
            ..FilesListResult::new(Vec::new())
        };
        if step_run_id.is_some_and(|step| !state.steps.contains_key(step)) {
            return Ok(listed);
        }
        let log = self.logs.read(&run_id).await?;
        let mut place = match cursor.filter(|cursor| !cursor.is_empty()) {
            Some(cursor) => self.cursors.open(&run_id, step_run_id, &cursor)?,
            None => Place {
                up_to: log.through,
                after: After::Recorded { event: i64::MAX, n: 0 },
                gaps: BTreeSet::new(),
            },
        };
        let redactor = protection(stores, &run_id).await?.redactor();
        let redact = |text: &str| redactor.text(text);
        let is_protected = |name: &str| redact(name) != name;

        let own = folder_of_run(&state.run.workspace);
        let folder_of = |step: &str| match log.folders.get(step) {
            Some(opened) => folder_of_step(&own, &opened.host_id, &opened.cwd),
            None => own.clone(),
        };
        let known = log.recorded.iter().filter(|file| file.seq <= place.up_to);
        let (asked, others): (Vec<&FoundFile>, Vec<&FoundFile>) =
            known.partition(|file| step_run_id.is_none_or(|step| file.step_run_id == step));
        if log.full {
            place.gaps.insert(Gap::Many);
        }
        let answer = |mut listed: FilesListResult, place: Place, more: bool| {
            listed.incomplete = incomplete(&place.gaps);
            if more {
                listed.next_cursor = Some(self.cursors.seal(&run_id, step_run_id, &place)?);
            }
            Ok(listed)
        };

        if let After::Recorded { event, n } = place.after {
            let mut rest = latest(&asked);
            rest.retain(|(at, file)| file.seq < event || (file.seq == event && *at > n));
            for (at, file) in rest.iter().take(limit) {
                let by = &file.step_run_id;
                let in_folder = relative_to(&folder_of(by), file.path.as_deref());
                let in_folder = in_folder.map(|path| path.replacen(&attempt_folder(&run_id, by), "", 1));
                let dir = in_folder.filter(|path| !is_protected(path));
                let dir = dir.and_then(|path| folder_name(&path));
                listed.entries.push(recorded_entry(file, dir, redact));
                place.after = After::Recorded {
                    event: file.seq,
                    n: *at,
                };
            }
            if rest.len() > limit {
                return answer(listed, place, true);
            }
            if !folders {
                return answer(listed, place, false);
            }
            place.after = After::Named {
                folder: String::new(),
                path: String::new(),
            };
            if listed.entries.len() == limit {
                return answer(listed, place, true);
            }
        }
        if !folders {
            return answer(listed, place, false);
        }

        let delegated = self.options.as_ref().and_then(|options| options.delegated.as_ref());
        // A record that cannot be read is still one of a step that was handed over.
        let is_elsewhere = |step: &&str| delegated.is_some_and(|by| by.has(&state, step).unwrap_or(true));
        let elsewhere: HashSet<&str> = state.steps.keys().map(String::as_str).filter(is_elsewhere).collect();
        if step_run_id.map_or(!elsewhere.is_empty(), |step| elsewhere.contains(step)) {
            place.gaps.insert(Gap::Elsewhere);
        }
        if step_run_id.is_some_and(|step| elsewhere.contains(step)) {
            return answer(listed, place, false);
        }

        let After::Named {
            folder: from,
            path: last,
        } = place.after.clone()
        else {
            unreachable!("what the log recorded is listed above")
        };
        let provisioning = state.run.workspace.root_provisioning.as_ref();
        let base = provisioning.map(|provisioning| provisioning.base_commit.clone());
        let mut kept = Folders {
            log: &log,
            elsewhere: &elsewhere,
            own: &own,
            folder_of: &folder_of,
            recorded: &asked,
            others: &others,
            step_run_id,
            base,
        }
        .kept();
        kept.retain(|kept| compare(&kept.key, &from).is_ge());
        let mut kept = kept.into_iter().peekable();
        while let Some(Kept { key, files, gaps }) = kept.next() {
            place.gaps.extend(gaps);
            let ask = Ask {
                after: if key == from { &last } else { "" },
                count: limit - listed.entries.len(),
                refuse: Vec::new(),
                is_protected: &is_protected,
            };
            let page = self.page_of(&files, ask).await?;
            place.gaps.extend(page.gaps);
            for file in page.files {
                listed.entries.push(workspace_entry(&run_id, &key, file, redact));
            }
            if let Some(path) = page.next {
                place.after = After::Named { folder: key, path };
                return answer(listed, place, true);
            }
            // The next page starts with the next folder, if there is one.
            let Some(next) = kept.peek() else { break };
            place.after = After::Named {
                folder: next.key.clone(),
                path: String::new(),
            };
            if listed.entries.len() == limit {
                return answer(listed, place, true);
            }
        }
        answer(listed, place, false)
    }

    async fn page_of(&self, files: &FolderFiles, ask: Ask<'_>) -> Result<FolderPage> {
        let host_id = &files.folder.host_id;
        let hosts = hosts_of(&*self.orc);
        let host = match hosts.has_host(host_id) {
            true => Some(hosts.host(host_id)?.fs()),
            false => None,
        };
        let reads = host.as_ref().and_then(|host| host.workspace());
        let (Some(reads), Some(options)) = (reads, &self.options) else {
            return Ok(FolderPage::without(Gap::Unsupported));
        };
        let lane = {
            let mut lanes = self.lanes.borrow_mut();
            let lane = lanes.entry(host_id.clone());
            lane.or_insert_with(|| Rc::new(Semaphore::new(LOOKS_PER_HOST))).clone()
        };
        let _place = lane.acquire().await.map_err(OrreryError::foreign)?;
        let copies = options.copies.dir().to_owned();
        let ask = Ask {
            refuse: options.refuse.iter().cloned().chain([copies]).collect(),
            ..ask
        };
        match page_of_folder(reads, files, ask).await {
            // What the log recorded, and what the other folders hold, is listed all the same.
            Err(error) if !error.is_orrery() => Ok(FolderPage::without(Gap::Unreadable)),
            Err(error) if error.is(ErrorCode::AgentTransport) => Ok(FolderPage::without(Gap::Host)),
            page => page,
        }
    }
}

/// Newest first, each with its place within its event, and of an artifact with several versions the last.
fn latest<'a>(files: &[&'a FoundFile]) -> Vec<(usize, &'a FoundFile)> {
    let mut places = HashMap::new();
    let numbered = files.iter().map(|file| {
        let next = places.entry(file.seq).or_insert(0);
        *next += 1;
        (*next - 1, *file)
    });
    let mut numbered: Vec<(usize, &FoundFile)> = numbered.collect();
    numbered.sort_by_key(|(n, file)| (Reverse(file.seq), *n));
    let mut names = HashSet::new();
    numbered.retain(|(_, file)| !matches!(file.r#ref, FileRef::Artifact(_)) || names.insert(file.name.as_str()));
    numbered
}

fn recorded_entry(file: &FoundFile, dir: Option<String>, redact: impl Fn(&str) -> String) -> FileEntry {
    let named = Named {
        name: &file.name,
        path: file.path.as_deref(),
        media_type: &file.media_type,
    };
    let source = match file.r#ref {
        FileRef::Artifact(_) => FileEntrySource::Artifact,
        FileRef::Media(_) | FileRef::Workspace(_) => FileEntrySource::Media,
    };
    let name = safe_file_name(named, redact);
    FileEntry {
        dir,
        size: Some(file.size),
        step_run_id: Some(file.step_run_id.clone()),
        at: Some(file.at.clone()),
        ..FileEntry::new(file.r#ref.clone(), name, file.media_type.clone(), source)
    }
}

/// An entry for a file in the folder that is `key`'s.
fn workspace_entry(run_id: &str, key: &str, file: ListedFile, redact: impl Fn(&str) -> String) -> FileEntry {
    let ListedFile { entry, step_run_id } = file;
    let path = entry.path;
    let media_type = binary_media_type_of_path(&path)
        .or_else(|| media_type_of_name(&path))
        .unwrap_or(OPAQUE_MEDIA_TYPE);
    let named = Named {
        name: &path,
        path: None,
        media_type,
    };
    let source = match step_run_id {
        Some(_) => FileEntrySource::Written,
        None => FileEntrySource::Changed,
    };
    let (name, dir) = (safe_file_name(named, redact), folder_name(&path));
    let named = WorkspaceFileRef {
        run_id: run_id.to_owned(),
        step_run_id: (!key.is_empty()).then(|| key.to_owned()),
        path,
    };
    FileEntry {
        dir,
        size: Some(entry.size as i64),
        step_run_id,
        at: time_of(entry.changed_at),
        ..FileEntry::new(FileRef::Workspace(named), name, media_type.to_owned(), source)
    }
}

/// What the engine puts before the name of a file a step hands in (`plan_deliverables`), so that another
/// attempt's file is never taken for it. The workflow named the folder this is in.
fn attempt_folder(run_id: &str, step_run_id: &str) -> String {
    format!(".orrery-attempts/{run_id}/{step_run_id}/")
}

/// The folder a path is in, without what would change how it reads; nothing at the top.
fn folder_name(path: &str) -> Option<String> {
    let dir = plain(posix::dirname(path));
    (dir != "." && !dir.is_empty()).then_some(dir)
}

/// A file system or a host may give a time that no date has.
fn time_of(changed_at: i64) -> Option<String> {
    (changed_at.unsigned_abs() <= MAX_TIME.unsigned_abs()).then(|| to_iso_string(changed_at))
}

/// A path on the host relative to a folder, `/` between names; nothing when it is not said to be in it.
fn relative_to(folder: &Folder, path: Option<&str>) -> Option<String> {
    posix_workspace_path(&[&folder.cwd], path?).filter(|name| name != ".")
}

/// What the folders of a run are made from.
struct Folders<'a> {
    log: &'a RunLog,
    /// The steps that another daemon ran.
    elsewhere: &'a HashSet<&'a str>,
    own: &'a Folder,
    folder_of: &'a dyn Fn(&str) -> Folder,
    /// What the steps asked about recorded, and what the other ones did.
    recorded: &'a [&'a FoundFile],
    others: &'a [&'a FoundFile],
    step_run_id: Option<&'a str>,
    base: Option<String>,
}

type NamesOf = HashMap<String, HashSet<String>>;

impl Folders<'_> {
    fn is_own(&self, folder: &Folder) -> bool {
        folder.host_id == self.own.host_id && folder.cwd == self.own.cwd
    }

    /// The folders to list, the run's own first and then by step, with the names the log has for each.
    fn kept(self) -> Vec<Kept> {
        let place_of = |folder: Folder| (folder.host_id, folder.cwd);
        // The first step of each folder that is not the run's own.
        let mut owners = HashMap::new();
        let mut steps: Vec<&String> = self.log.folders.keys().collect();
        steps.sort_by(|a, b| compare(a, b));
        for step in steps {
            if self.elsewhere.contains(step.as_str()) {
                continue;
            }
            let folder = (self.folder_of)(step);
            if !self.is_own(&folder) {
                owners.entry(place_of(folder)).or_insert_with(|| step.clone());
            }
        }
        // The folder of the step's a path is in, or the run's, and its name there.
        let placed = |step: &str, path: &str| {
            let folder = (self.folder_of)(step);
            if let Some(name) = relative_to(&folder, Some(path)) {
                if self.is_own(&folder) {
                    return Some((String::new(), name));
                }
                // A folder that only a step of another daemon has is not listed, and its names are no
                // other folder's.
                return owners.get(&place_of(folder)).map(|owner| (owner.clone(), name));
            }
            // Named by a path through a link, or elsewhere: the host tells which.
            let name = relative_to(self.own, Some(path)).unwrap_or_else(|| path.to_owned());
            Some((String::new(), name))
        };
        let mut written: HashMap<String, IndexMap<String, String>> = HashMap::new();
        let mut by_others = NamesOf::new();
        let mut delivered = NamesOf::new();
        let mut told: Vec<_> = self.log.written.iter().collect();
        told.sort_by_key(|(_, seq)| **seq);
        for ((step, path), _) in told {
            if self.elsewhere.contains(step.as_str()) {
                continue;
            }
            let Some((key, name)) = placed(step, path) else {
                continue;
            };
            if self.step_run_id.is_none_or(|asked| step == asked) {
                written.entry(key).or_default().insert(name, step.clone());
            } else {
                by_others.entry(key).or_default().insert(name);
            }
        }
        let deliver = |files: &[&FoundFile], into: &mut NamesOf| {
            for file in files {
                let at = file.path.as_deref().and_then(|path| placed(&file.step_run_id, path));
                if let Some((key, name)) = at {
                    into.entry(key).or_default().insert(name);
                }
            }
        };
        deliver(self.recorded, &mut delivered);
        deliver(self.others, &mut by_others);

        let mut files = |key: String, folder: Folder, base: Option<String>, gaps: Vec<Gap>| {
            let mine = written.remove(&key).unwrap_or_default();
            let mut without = by_others.remove(&key).unwrap_or_default();
            without.retain(|name| !mine.contains_key(name));
            without.extend(delivered.remove(&key).unwrap_or_default());
            let files = FolderFiles {
                folder,
                written: mine,
                base,
                without,
            };
            Kept { key, files, gaps }
        };
        let own_gaps = match self.base {
            Some(_) => Vec::new(),
            None => vec![Gap::NoStart],
        };
        let run = String::new;
        let Some(step) = self.step_run_id else {
            let mut kept = vec![files(run(), self.own.clone(), self.base, own_gaps)];
            let mut steps: Vec<&String> = owners.values().collect();
            steps.sort_by(|a, b| compare(a, b));
            for step in steps {
                let folder = (self.folder_of)(step);
                kept.push(files(step.clone(), folder, None, vec![Gap::OwnFolder]));
            }
            return kept;
        };
        let folder = (self.folder_of)(step);
        if self.is_own(&folder) {
            return vec![files(run(), self.own.clone(), self.base, own_gaps)];
        }
        let owner = owners.get(&place_of(folder.clone()));
        let owner = owner.cloned().unwrap_or_default();
        // In the run's folder, only what this step's own tools wrote there.
        vec![
            files(run(), self.own.clone(), None, Vec::new()),
            files(owner, folder, None, vec![Gap::OwnFolder]),
        ]
    }
}
