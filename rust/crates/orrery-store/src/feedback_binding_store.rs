//! Feedback trigger bindings (#449; experimental flag `feedback-triggers`, #1852): the repositories
//! enrolled in this workspace, one binding per repository. Design: docs/feedback-triggers.md.
//!
//! One file holds every binding: `auth/feedback-bindings.json` beside the workspace config, in
//! the owner-only directory that holds the daemon's credentials and remote enrollments, so it is
//! outside every path an agent's run may write. The CLI writes it (`orrery triggers ...`) and the
//! daemon re-reads it, as the credentials file is shared.
//!
//! - **Unique.** At most one binding per `(workspaceId, repositoryId)` and per `bindingId`.
//! - **Revisioned.** A change names the revision it read and the store writes `revision + 1`, or
//!   refuses with `REVISION_STALE`; the check and the write are under the file's lock, so two
//!   writers cannot both apply a change to the same revision.
//! - **Durable.** A write goes to a temporary file that is synced, renamed over the file, and the
//!   directory synced, before the change is acknowledged.
//! - **Fail closed.** A file that does not parse, or holds a binding that does not, refuses every
//!   read and write (`CONFIG_INVALID`) until it is fixed. Nothing is skipped.
//! - **Readers never write.** `list` and `get` read the file as it stands; they create nothing.

use orrery_base::{ErrorCode, Json, OrreryError, Result, finish, json};
use orrery_js::json as js;
use orrery_model::FeedbackBinding;
use orrery_model::feedback_triggers::{
    refine_feedback_argument, refine_feedback_argv, refine_feedback_binding as refine_binding,
};
use orrery_schema::{RefineCtx, path as at};
use orrery_sys::durable_file::{create_durable, replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::{SysResultExt as _, crypto, path, process};

use crate::generated::feedback_binding_store::File;
use crate::refined::{issues, refined};

/// The bindings file's name inside the workspace's `auth/` directory.
pub const FEEDBACK_BINDINGS_FILE: &str = "feedback-bindings.json";

fn invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

/// `FeedbackBindingSchema`: the binding's own rules, and those of its commands.
fn refine_feedback_binding(binding: &Json, ctx: &mut RefineCtx) {
    let prepare = binding.get("prepare").map(|argv| (at!["prepare"].to_vec(), argv));
    let verify = binding.get("verify").and_then(Json::as_array).into_iter().flatten();
    let verify = verify.enumerate().map(|(i, argv)| (at!["verify", i].to_vec(), argv));
    for (path, argv) in prepare.into_iter().chain(verify) {
        let args = argv.as_array().map_or(&[][..], Vec::as_slice);
        if !args.iter().all(refine_feedback_argument) {
            ctx.add_issue(path.clone(), "an argument holds no NUL");
        }
        if args.is_empty() || !refine_feedback_argv(argv) {
            ctx.add_issue(path, "the command is named");
        }
    }
    refine_binding(binding, ctx);
}

enum Op {
    Create(Box<FeedbackBinding>),
    Update {
        binding_id: String,
        expected_revision: i64,
        change: Box<dyn FnOnce(FeedbackBinding) -> FeedbackBinding>,
    },
    Remove {
        binding_id: String,
        expected_revision: i64,
    },
}

/// Where the binding `binding_id` is, at exactly `expected_revision`.
fn position(bindings: &[FeedbackBinding], binding_id: &str, expected_revision: i64) -> Result<usize> {
    let index = bindings.iter().position(|b| b.binding_id == binding_id);
    let index = index.ok_or_else(|| invalid(format!("no feedback binding {binding_id}")))?;
    let revision = bindings[index].revision;
    if revision != expected_revision {
        return Err(OrreryError::new(
            ErrorCode::RevisionStale,
            format!("feedback binding {binding_id} is at revision {revision}, not {expected_revision}"),
        )
        .with_details(json!({ "bindingId": binding_id, "revision": revision })));
    }
    Ok(index)
}

/// The rules every write is decided by, on the bindings as they stand under the lock. Gives back the
/// binding that was written, if one was.
fn decide(bindings: &mut Vec<FeedbackBinding>, op: Op) -> Result<Option<FeedbackBinding>> {
    match op {
        Op::Create(binding) => {
            let binding = refined(*binding, refine_feedback_binding)?;
            if binding.revision != 1 {
                return Err(invalid("a new binding starts at revision 1"));
            }
            let id = &binding.binding_id;
            if bindings.iter().any(|b| b.binding_id == *id) {
                return Err(invalid(format!("feedback binding {id} already exists")));
            }
            let mut bound = bindings.iter();
            if let Some(same) =
                bound.find(|b| b.workspace_id == binding.workspace_id && b.repository_id == binding.repository_id)
            {
                return Err(invalid(format!(
                    "repository {} is already enrolled in this workspace as {}; one binding per repository",
                    binding.repository_id, same.binding_id
                )));
            }
            bindings.push(binding.clone());
            Ok(Some(binding))
        }
        Op::Remove {
            binding_id,
            expected_revision,
        } => {
            bindings.remove(position(bindings, &binding_id, expected_revision)?);
            Ok(None)
        }
        Op::Update {
            binding_id,
            expected_revision,
            change,
        } => {
            let index = position(bindings, &binding_id, expected_revision)?;
            let current = &bindings[index];
            let changed = FeedbackBinding {
                revision: current.revision + 1,
                ..change(current.clone())
            };
            let next = refined(changed, refine_feedback_binding)?;
            for (key, same) in [
                ("bindingId", next.binding_id == current.binding_id),
                ("provider", next.provider == current.provider),
                ("repositoryId", next.repository_id == current.repository_id),
                ("workspaceId", next.workspace_id == current.workspace_id),
            ] {
                if !same {
                    return Err(invalid(format!(
                        "a binding's {key} cannot change; unenroll and enroll again"
                    )));
                }
            }
            bindings[index] = next.clone();
            Ok(Some(next))
        }
    }
}

/// The file-backed store: see the module comment. Clones are of the same file.
#[derive(Clone, Debug)]
pub struct FileFeedbackBindingStore {
    file: String,
}

impl FileFeedbackBindingStore {
    pub fn new(file: impl Into<String>) -> Self {
        FileFeedbackBindingStore { file: file.into() }
    }

    /// The store for the workspace whose config is in `config_dir`.
    pub fn for_config_dir(config_dir: &str) -> Self {
        Self::new(path::join(&[config_dir, "auth", FEEDBACK_BINDINGS_FILE]))
    }

    pub fn file(&self) -> &str {
        &self.file
    }

    /// Every binding, in enrollment order.
    pub async fn list(&self) -> Result<Vec<FeedbackBinding>> {
        let unreadable = |error| invalid("the feedback bindings file cannot be read").with_cause(error);
        let Some(text) = fs::read_text(&self.file).await.unless("ENOENT").map_err(unreadable)? else {
            return Ok(vec![]);
        };
        let parsed = js::parse(&text).map_err(|error| {
            invalid("the feedback bindings file is not valid JSON; every binding is refused until it is fixed")
                .with_cause(error)
        })?;
        let current = parsed.get("version").is_some_and(|version| version == File::VERSION);
        let file = js::from_value::<File>(parsed).ok().filter(|_| current);
        let valid = |b: &FeedbackBinding| issues(b, refine_feedback_binding).is_empty();
        let bindings = file.map(|file| file.bindings).filter(|all| all.iter().all(valid));
        bindings.ok_or_else(|| {
            invalid("the feedback bindings file holds an invalid binding; every binding is refused until it is fixed")
        })
    }

    pub async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let bindings = self.list().await?;
        Ok(bindings.into_iter().find(|b| b.binding_id == binding_id))
    }

    /// The binding of `repository_id` in `workspace_id`, if there is one.
    pub async fn for_repository(&self, workspace_id: &str, repository_id: i64) -> Result<Option<FeedbackBinding>> {
        let mut bindings = self.list().await?.into_iter();
        Ok(bindings.find(|b| b.workspace_id == workspace_id && b.repository_id == repository_id))
    }

    /// Add a new binding at revision 1. Refused when its id or its repository is already bound.
    pub async fn create(&self, binding: FeedbackBinding) -> Result<FeedbackBinding> {
        self.written(Op::Create(Box::new(binding))).await
    }

    /// Replace the binding at `expected_revision` with `change(current)`, stored at the next
    /// revision. `change` may not alter the binding's identity (id, provider, repository, workspace).
    pub async fn update(
        &self,
        binding_id: &str,
        expected_revision: i64,
        change: impl FnOnce(FeedbackBinding) -> FeedbackBinding + 'static,
    ) -> Result<FeedbackBinding> {
        self.written(Op::Update {
            binding_id: binding_id.to_owned(),
            expected_revision,
            change: Box::new(change),
        })
        .await
    }

    /// Remove the binding at `expected_revision`.
    pub async fn remove(&self, binding_id: &str, expected_revision: i64) -> Result<()> {
        let binding_id = binding_id.to_owned();
        self.mutate(Op::Remove {
            binding_id,
            expected_revision,
        })
        .await?;
        Ok(())
    }

    async fn written(&self, op: Op) -> Result<FeedbackBinding> {
        let written = self.mutate(op).await?;
        written.ok_or_else(|| OrreryError::plain("a binding is written or refused"))
    }

    async fn mutate(&self, op: Op) -> Result<Option<FeedbackBinding>> {
        let store = self.clone();
        finish(async move {
            fs::mkdir_all_mode(path::dirname(&store.file), 0o700).await?;
            let lock = format!("{}.lock", store.file);
            with_file_lock(&lock, &FileLockOptions::default(), async |_| {
                let mut bindings = store.list().await?;
                let result = decide(&mut bindings, op)?;
                store.write(bindings).await?;
                Ok(result)
            })
            .await
        })
        .await
    }

    async fn write(&self, bindings: Vec<FeedbackBinding>) -> Result<()> {
        let dir = path::dirname(&self.file);
        fs::mkdir_all_mode(&dir, 0o700).await?;
        let tmp = format!("{}.{}.{}.tmp", self.file, process::pid(), crypto::random_uuid());
        let text = js::stringify_indent(&File { bindings }, 2) + "\n";
        let replaced = async {
            create_durable(&tmp, text).await?;
            replace_file(&tmp, &self.file).await
        };
        if let Err(error) = replaced.await {
            let force = RmOptions {
                force: true,
                ..Default::default()
            };
            fs::rm(&tmp, force).await?;
            let message = "the feedback bindings file could not be written";
            return Err(OrreryError::new(ErrorCode::StoreWrite, message).with_cause(error));
        }
        Ok(sync_directory(&dir).await?)
    }
}
