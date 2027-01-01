//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the trust store. No hook runs until the
//! owner has trusted its exact definition and program; an edit by anyone else ends trust.
//!
//! **Trusting is an explicit, reviewed act.** `inspect` shows what trusting a hook would record
//! (its definition digest, its program's real path and digest, its interpreter's path) and writes
//! nothing. `trust` takes those values back as `reviewed` and refuses (`REVISION_STALE`) unless
//! the definition, the program bytes it reads and pins, and the interpreter are exactly the ones
//! named: what was reviewed is what is trusted, or nothing is. Nothing else trusts a hook; saving
//! or applying a configuration never does.
//!
//! **Layout**, under `<store>/hooks` (a directory only this user can open):
//!
//! - `trust.json`: the checkpoint, `{ version: 1, seq, records }`, one record per trusted hook
//!   reference: its trust hash (`hook_trust_hash`), its program's digest and real path, the
//!   interpreter's absolute path, when and by whom.
//! - `trust.journal`: the write-ahead record, one JSON line per change (`trust` or `revoke`) with
//!   the next sequence number. Appending and flushing that line is the commit point.
//! - `pinned/<sha256 hex>`: the program copies that run (`hook_pinned_program`).
//!
//! **Writers** take `<store>/hooks/.trust.lock`, read the state, pin the program (the copy is
//! flushed before the record that names it), append the change to the journal and flush it (and
//! the directory when the journal is new), then write the next checkpoint to a new file, flush,
//! rename it over `trust.json` and flush the directory, and only then empty the journal the same
//! way. A crash at any point leaves either the old state or the new one, never part of a change.
//! A journal whose last line was torn by a crash is folded into a checkpoint before anything is
//! appended after it.
//!
//! **Readers** never write and never take the lock: they read the journal first and then the
//! checkpoint, and apply the journal's complete lines with a later sequence number. A writer
//! empties the journal only after the checkpoint holding its changes is durable, so this order
//! sees every committed change. A gap in the sequence or a malformed complete line is a damaged
//! store (`STORE_FORMAT`): nothing in it is trusted.
//!
//! **Checking** (`check`) is the gate every execution passes: it reads the store afresh each time,
//! so a revocation reaches every run at its next hook call, recomputes the trust hash from the
//! definition the run holds, re-reads and digests the original program where the definition
//! points now, and checks the pinned copy. Only then does it hand out the pinned copy's path,
//! which is the only file that runs: changing the original after the check changes nothing.
//!
//! **An `mcp` hook's server** (#1943) is what runs for it, so its definition in the catalog is part of
//! both digests: a hook whose server is changed is `definition-changed` until it is trusted again.
//!
//! **The outbound boundary** (`current_sync`, #1942): a synchronous read of one reference's record,
//! by the same reader rule, that an `http` send compares with the record its `check` saw as the
//! last thing before the request is made, with no await in between. A revocation, or a re-trust
//! to anything, between the check and the send ends that send.
//!
//! Windows needs the privacy backend (the packaged first-run boundary) for the directories and
//! the pinned copies; without it the store is refused, never used unverified.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::hooks::{
    DeclaredHook, HookPathError, HookPathRules, HookRefusedRoot, HookTrustSubject, NODE_PLATFORM, NativeRealPath,
    RealPathOf, hook_digest, hook_path_contains, hook_path_rules, hook_real_path, hook_trust_hash,
};
use orrery_js::{json as js, string};
use orrery_model::HookShell;
use orrery_model::hooks::{HookCommandVariables, canonical_hook_json, expand_hook_word, hook_source_id};
use orrery_schema::Parse as _;
use orrery_sys::durable_file::{replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs::{self, OpenFlags};
use orrery_sys::{SysResultExt as _, crypto};

pub use crate::generated::hook_trust_store::HookTrustRecord;
use crate::generated::hook_trust_store::{Checkpoint, JournalEntry, JournalEntryRevoke, JournalEntryTrust};
use crate::hook_interpreter::{HookInterpreterOptions, resolve_hook_interpreter};
use crate::hook_pinned_program::{
    HookPrivacy, HookProgramBytes, pin_hook_program, pinned_program_extension, pinned_program_intact,
    pinned_program_path, private_hook_directory, read_hook_program,
};
use crate::jsonl_log::line_of;
use crate::private_copy::PrivateCopyBackend;

/// The trust store's directory under the store.
pub const HOOK_TRUST_DIR: &str = "hooks";
pub const HOOK_TRUST_FILE: &str = "trust.json";
pub const HOOK_TRUST_JOURNAL: &str = "trust.journal";
const LOCK: &str = ".trust.lock";

#[derive(Clone, Default)]
struct TrustState {
    seq: i64,
    records: IndexMap<String, HookTrustRecord>,
    /// Whether the journal holds anything, a torn line included.
    journal_used: bool,
}

orrery_schema::string_enum! {
    /// Why a hook may not run.
    pub enum HookUntrustedReason {
        /// No trust record: never trusted, or revoked.
        Untrusted = "untrusted",
        /// The definition, its scope or source, or its program's digest differs from what was trusted.
        DefinitionChanged = "definition-changed",
        /// The definition's program now resolves to a different file than the one trusted.
        ProgramMoved = "program-moved",
        /// The original program's bytes differ from the trusted ones.
        ProgramChanged = "program-changed",
        /// The original program cannot be read (missing, not a file, changing while read).
        ProgramUnreadable = "program-unreadable",
        /// The pinned copy is missing, altered or no longer private.
        PinnedCopyDamaged = "pinned-copy-damaged",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookTrustCheck {
    Trusted(TrustedHook),
    Untrusted { r#ref: String, reason: HookUntrustedReason },
}

/// A hook that may run now, and what to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedHook {
    pub r#ref: String,
    pub trust_hash: String,
    /// The pinned copy to execute; absent for a hook with no program.
    pub program: Option<String>,
    /// The digest the pinned copy was trusted with, which the runner checks again; with `program`.
    pub program_digest: Option<String>,
    /// The interpreter or shell to run it with, by absolute path; absent when it runs directly.
    pub interpreter: Option<String>,
    /// The digest of the `mcp` hook's server that the trust covers: the only one it may start.
    pub server_definition: Option<String>,
}

impl HookTrustCheck {
    pub fn trusted(&self) -> Option<&TrustedHook> {
        match self {
            HookTrustCheck::Trusted(hook) => Some(hook),
            HookTrustCheck::Untrusted { .. } => None,
        }
    }

    pub fn r#ref(&self) -> &str {
        match self {
            HookTrustCheck::Trusted(hook) => &hook.r#ref,
            HookTrustCheck::Untrusted { r#ref, .. } => r#ref,
        }
    }
}

/// A hook as the caller holds it, with what its configuration says about where it may live.
#[derive(Clone, Copy, Debug)]
pub struct HookTrustSubjectInput<'a> {
    pub hook: &'a DeclaredHook,
    /// `hook_command_variables` for the configuration the hook was loaded from.
    pub variables: &'a HookCommandVariables,
    /// `hook_refused_roots` of that configuration: neither program nor interpreter may lie inside one.
    pub roots: &'a [HookRefusedRoot],
}

/// What trusting a hook would record (`inspect`), and what a trust request names as reviewed
/// ([`HookTrustInput::reviewed`]). Absent fields are absent on both sides: an `http` hook has no
/// program, and a hook that runs its program directly has no interpreter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookTrustReview {
    pub r#ref: String,
    /// [`hook_definition_digest`]: the hook's scope, source and whole definition as written, and its
    /// `mcp` server's.
    pub definition_digest: String,
    /// The program's real path.
    pub program_path: Option<String>,
    /// The SHA-256 of the program's bytes.
    pub program_digest: Option<String>,
    /// The interpreter's or shell's absolute path.
    pub interpreter_path: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct HookTrustInput<'a> {
    pub subject: HookTrustSubjectInput<'a>,
    /// Exactly what the owner reviewed (`inspect`): the hook's reference, definition digest,
    /// program digest and interpreter path. Trust is refused unless each still matches; the
    /// program's path is not compared, since the bytes pinned are what run.
    pub reviewed: &'a HookTrustReview,
    /// The principal granting trust, recorded with it.
    pub by: &'a str,
}

/// The SHA-256 of the canonical JSON of a hook's scope, source and whole definition as written:
/// what a reviewer names to say which definition they looked at. For an `mcp` hook it covers the
/// digest of its server's definition too.
pub fn hook_definition_digest(hook: &DeclaredHook, server_definition: Option<&str>) -> String {
    let mut document = json!({
        "version": 1,
        "scope": hook.origin.scope(),
        "sourceId": hook_source_id(&hook.origin),
        "definition": js::to_value(&hook.definition),
    });
    if let Some(definition) = server_definition {
        document["serverDefinition"] = definition.into();
    }
    hook_digest(canonical_hook_json(&document))
}

/// The digest of a catalog server's definition as it is now (`mcp_server_definition_digest`), `None`
/// when there is no such server.
pub type ServerDefinitionNow = Rc<dyn Fn(&str) -> Option<String>>;

#[derive(Clone, Default)]
pub struct HookTrustStoreOptions {
    /// Required on Windows: the packaged first-run boundary (`windows_private_copy` in the daemon).
    pub privacy: Option<Rc<dyn PrivateCopyBackend>>,
    /// Without it no `mcp` hook is trusted.
    pub server_definition: Option<ServerDefinitionNow>,
    /// The platform whose rules apply; tests only.
    pub platform: Option<&'static str>,
    pub clock: Option<Rc<dyn Clock>>,
    /// For interpreter lookup on `PATH`; default this process's environment.
    pub env: Option<Vec<(String, String)>>,
    /// Tests only.
    pub real_path_of: Option<Rc<dyn RealPathOf>>,
}

fn damaged(message: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::StoreFormat,
        format!("the hook trust store is damaged: {message}; no hook in it is trusted"),
    )
}

fn refused(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

fn parse_json(text: &str, what: &str) -> Result<Json> {
    js::parse(text).map_err(|_| damaged(&format!("{what} is not JSON")))
}

fn apply(records: &mut IndexMap<String, HookTrustRecord>, entry: JournalEntry) {
    match entry {
        JournalEntry::Trust(trust) => {
            records.insert(trust.record.r#ref.clone(), trust.record);
        }
        JournalEntry::Revoke(revoke) => {
            records.shift_remove(&revoke.r#ref);
        }
    }
}

/// The state the journal's and checkpoint's text, read in that order, commit to.
fn parse_state(journal: Option<&str>, checkpoint: Option<&str>) -> Result<TrustState> {
    let journal = journal.unwrap_or_default();
    let mut state = TrustState {
        journal_used: !journal.is_empty(),
        ..TrustState::default()
    };
    if let Some(checkpoint) = checkpoint {
        let parsed = Checkpoint::parse(&parse_json(checkpoint, HOOK_TRUST_FILE)?)
            .map_err(|_| damaged(&format!("{HOOK_TRUST_FILE} does not match its schema")))?;
        state.seq = parsed.seq;
        for record in parsed.records {
            if state.records.contains_key(&record.r#ref) {
                return Err(damaged(&format!("{HOOK_TRUST_FILE} names {} twice", record.r#ref)));
            }
            state.records.insert(record.r#ref.clone(), record);
        }
    }
    // Only complete lines: a crash may have torn the last one, which was never committed.
    let mut lines: Vec<&str> = journal.split('\n').collect();
    lines.pop();
    for line in lines {
        let entry = JournalEntry::parse(&parse_json(line, HOOK_TRUST_JOURNAL)?)
            .map_err(|_| damaged(&format!("a line of {HOOK_TRUST_JOURNAL} does not match its schema")))?;
        let (seq, next) = (state.seq, entry.seq());
        if next <= seq {
            continue;
        }
        if next != seq + 1 {
            return Err(damaged(&format!("{HOOK_TRUST_JOURNAL} skips from {seq} to {next}")));
        }
        apply(&mut state.records, entry);
        state.seq = next;
    }
    Ok(state)
}

/// The records in the order of their references, as JavaScript compares them.
fn sorted(records: &IndexMap<String, HookTrustRecord>) -> Vec<HookTrustRecord> {
    let mut sorted: Vec<_> = records.values().cloned().collect();
    sorted.sort_by(|a, b| string::compare(&a.r#ref, &b.r#ref));
    sorted
}

/// Which of a hook's two files a path is.
#[derive(Clone, Copy)]
enum Part {
    Program,
    Interpreter,
}

impl Part {
    fn as_str(self) -> &'static str {
        match self {
            Part::Program => "program",
            Part::Interpreter => "interpreter",
        }
    }

    fn missing(self, error: &HookPathError) -> OrreryError {
        refused(format!(
            "the hook's {} cannot be found: {}",
            self.as_str(),
            error.message
        ))
    }
}

/// Where a hook's program and interpreter really are, the program's bytes, and its server's digest.
struct Located {
    review: HookTrustReview,
    program: Option<HookProgramBytes>,
    server_definition: Option<String>,
}

#[derive(Clone)]
pub struct HookTrustStore {
    /// `<store>/hooks`.
    dir: String,
    privacy: HookPrivacy,
    rules: HookPathRules,
    clock: Rc<dyn Clock>,
    env: Option<Vec<(String, String)>>,
    real_path_of: Rc<dyn RealPathOf>,
    server_definition: Option<ServerDefinitionNow>,
}

impl HookTrustStore {
    pub fn new(store_dir: &str, options: HookTrustStoreOptions) -> Result<Self> {
        let platform = options.platform.unwrap_or(NODE_PLATFORM);
        if platform == "win32" && options.privacy.is_none() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "hook trust needs the native boundary that keeps its files private on Windows; without it no hook is trusted",
            ));
        }
        Ok(HookTrustStore {
            dir: node_path::join(&[store_dir, HOOK_TRUST_DIR]),
            privacy: HookPrivacy {
                platform,
                backend: options.privacy,
            },
            rules: hook_path_rules(platform),
            clock: options.clock.unwrap_or_else(system_clock),
            env: options.env,
            real_path_of: options.real_path_of.unwrap_or_else(|| Rc::new(NativeRealPath)),
            server_definition: options.server_definition,
        })
    }

    /// The digest of the server `hook` calls as defined now: `None` for a hook that is no `mcp` one, and
    /// for a server that is not in the catalog.
    fn server_definition(&self, hook: &DeclaredHook) -> Option<String> {
        let server = &hook.definition.mcp.as_ref()?.server;
        self.server_definition.as_ref()?(server)
    }

    /// `<store>/hooks`.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// Every trust record, read afresh. Never writes.
    pub async fn records(&self) -> Result<Vec<HookTrustRecord>> {
        Ok(sorted(&self.read_state().await?.records))
    }

    /// Whether `hook`, as the caller holds it, may run now, and what to run: the gate every
    /// execution passes. Reads the store afresh; never writes.
    pub async fn check(&self, hook: &DeclaredHook, variables: &HookCommandVariables) -> Result<HookTrustCheck> {
        let untrusted = |reason| {
            Ok(HookTrustCheck::Untrusted {
                r#ref: hook.r#ref.clone(),
                reason,
            })
        };
        let mut state = self.read_state().await?;
        let Some(record) = state.records.swap_remove(&hook.r#ref) else {
            return untrusted(HookUntrustedReason::Untrusted);
        };
        let server_definition = self.server_definition(hook);
        let subject = HookTrustSubject {
            origin: &hook.origin,
            definition: &hook.definition,
            program_digest: record.program_digest.as_deref(),
            interpreter_path: record.interpreter_path.as_deref(),
            server_definition: server_definition.as_deref(),
        };
        // An error: a command hook trusted as an `http` one, or the reverse; or an `mcp` hook without its server.
        let hash = match hook_trust_hash(subject) {
            Ok(hash) if hash == record.trust_hash => hash,
            _ => return untrusted(HookUntrustedReason::DefinitionChanged),
        };
        let mut trusted = TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: hash,
            program: None,
            program_digest: None,
            interpreter: None,
            server_definition,
        };
        let Some(command) = &hook.definition.command else {
            return Ok(HookTrustCheck::Trusted(trusted));
        };
        let (Some(program_digest), Some(program_path)) = (record.program_digest, record.program_path) else {
            return untrusted(HookUntrustedReason::DefinitionChanged);
        };
        let Ok(program) = expand_hook_word(&command.program, variables) else {
            return untrusted(HookUntrustedReason::ProgramUnreadable);
        };
        let Ok(real) = hook_real_path(&program, self.rules, &*self.real_path_of).await else {
            return untrusted(HookUntrustedReason::ProgramUnreadable);
        };
        if real != program_path {
            return untrusted(HookUntrustedReason::ProgramMoved);
        }
        let Ok(read) = read_hook_program(&real, self.privacy.platform).await else {
            return untrusted(HookUntrustedReason::ProgramUnreadable);
        };
        if read.digest != program_digest {
            return untrusted(HookUntrustedReason::ProgramChanged);
        }
        let extension = pinned_program_extension(&program_path, self.privacy.platform);
        let pinned = pinned_program_path(&self.dir, &program_digest, &extension)?;
        if !pinned_program_intact(&pinned, &program_digest, &self.privacy).await? {
            return untrusted(HookUntrustedReason::PinnedCopyDamaged);
        }
        trusted.program = Some(pinned);
        trusted.program_digest = Some(program_digest);
        trusted.interpreter = record.interpreter_path;
        Ok(HookTrustCheck::Trusted(trusted))
    }

    /// The trust record of `reference` as committed now, read synchronously; `None` when it has none
    /// (never trusted, or revoked). Never writes. A damaged store is an error, as `check` is. The seam
    /// an `http` send binds to at its outbound boundary (#1942): compared with the record its `check`
    /// saw, with no await between this read and the request.
    pub fn current_sync(&self, reference: &str) -> Result<Option<HookTrustRecord>> {
        let journal = fs::sync::read_text(self.path(HOOK_TRUST_JOURNAL)).unless("ENOENT")?;
        let checkpoint = fs::sync::read_text(self.path(HOOK_TRUST_FILE)).unless("ENOENT")?;
        let mut state = parse_state(journal.as_deref(), checkpoint.as_deref())?;
        Ok(state.records.swap_remove(reference))
    }

    /// `check` for each of `hooks`, in order.
    pub async fn review(
        &self,
        hooks: &[DeclaredHook],
        variables: &HookCommandVariables,
    ) -> Result<Vec<HookTrustCheck>> {
        let mut checks = Vec::with_capacity(hooks.len());
        for hook in hooks {
            checks.push(self.check(hook, variables).await?);
        }
        Ok(checks)
    }

    /// What trusting `input.hook` would record, for the owner to review: its definition digest,
    /// and its program's real path and digest and its interpreter's path. Refused as `trust`
    /// refuses. Never writes.
    pub async fn inspect(&self, input: HookTrustSubjectInput<'_>) -> Result<HookTrustReview> {
        Ok(self.locate(input).await?.review)
    }

    /// Trust `input.subject.hook` exactly as `input.reviewed` names it: check where its program and
    /// interpreter really are, read the program's bytes, and refuse (`REVISION_STALE`) unless the
    /// reference, definition digest, the digest of the bytes read, and the interpreter path are the
    /// reviewed ones; then pin those same bytes and record the trust hash. Refuses (`CONFIG_INVALID`) a
    /// program or interpreter that cannot be found or lies inside one of the subject's roots.
    pub async fn trust(&self, input: HookTrustInput<'_>) -> Result<HookTrustRecord> {
        let hook = input.subject.hook;
        let Located {
            review,
            program,
            server_definition,
        } = self.locate(input.subject).await?;
        let reviewed = input.reviewed;
        // The program's path is shown, not compared: its bytes (pinned below) are what run.
        let compared = [
            ("ref", review.r#ref == reviewed.r#ref),
            (
                "definitionDigest",
                review.definition_digest == reviewed.definition_digest,
            ),
            ("programDigest", review.program_digest == reviewed.program_digest),
            ("interpreterPath", review.interpreter_path == reviewed.interpreter_path),
        ];
        let stale: Vec<&str> = compared.iter().filter(|(_, same)| !same).map(|(key, _)| *key).collect();
        if !stale.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::RevisionStale,
                format!(
                    "{} is not what was reviewed ({} differ); review it again before trusting it",
                    hook.r#ref,
                    stale.join(", ")
                ),
            )
            .with_details(json!({ "ref": hook.r#ref, "stale": stale })));
        }
        let trust_hash = hook_trust_hash(HookTrustSubject {
            origin: &hook.origin,
            definition: &hook.definition,
            program_digest: program.as_ref().map(|program| program.digest.as_str()),
            interpreter_path: review.interpreter_path.as_deref(),
            server_definition: server_definition.as_deref(),
        })?;
        let record = HookTrustRecord {
            program_digest: review.program_digest,
            program_path: review.program_path,
            interpreter_path: review.interpreter_path,
            ..HookTrustRecord::new(
                hook.r#ref.clone(),
                trust_hash,
                self.clock.iso_now(),
                input.by.to_owned(),
            )
        };
        HookTrustRecord::parse(&js::to_value(&record))?;
        let change = Change::Trust {
            record: record.clone(),
            program,
        };
        self.mutate(change).await?;
        Ok(record)
    }

    /// Where `input.hook`'s program and interpreter really are, the program's bytes, and its server's digest.
    async fn locate(&self, input: HookTrustSubjectInput<'_>) -> Result<Located> {
        let server_definition = self.server_definition(input.hook);
        if let (Some(mcp), None) = (&input.hook.definition.mcp, &server_definition) {
            return Err(refused(format!(
                "the hook's MCP server '{}' is not in the capability catalog",
                mcp.server
            )));
        }
        let mut review = HookTrustReview {
            r#ref: input.hook.r#ref.clone(),
            definition_digest: hook_definition_digest(input.hook, server_definition.as_deref()),
            program_path: None,
            program_digest: None,
            interpreter_path: None,
        };
        let Some(command) = &input.hook.definition.command else {
            return Ok(Located {
                review,
                program: None,
                server_definition,
            });
        };
        let real_path_of = &*self.real_path_of;
        let program = expand_hook_word(&command.program, input.variables)?;
        let program_path = hook_real_path(&program, self.rules, real_path_of)
            .await
            .map_err(|error| Part::Program.missing(&error))?;
        let mut paths = vec![(Part::Program, program_path.clone())];
        let shell = command.shell.map(HookShell::as_str);
        if let Some(interpreter) = command.interpreter.as_deref().or(shell) {
            let options = HookInterpreterOptions {
                env: self.env.as_deref(),
                rules: self.rules,
                real_path_of,
                executable: None,
            };
            let word = expand_hook_word(interpreter, input.variables)?;
            let path = resolve_hook_interpreter(&word, options)
                .await
                .map_err(|error| Part::Interpreter.missing(&error))?;
            paths.push((Part::Interpreter, path.clone()));
            review.interpreter_path = Some(path);
        }
        self.outside_roots(input.roots, &paths).await?;
        let program = read_hook_program(&program_path, self.privacy.platform).await?;
        review.program_path = Some(program_path);
        review.program_digest = Some(program.digest.clone());
        Ok(Located {
            review,
            program: Some(program),
            server_definition,
        })
    }

    /// End trust in `reference`. False when it was not trusted. The pinned copy is kept.
    pub async fn revoke(&self, reference: &str, by: &str) -> Result<bool> {
        let change = Change::Revoke {
            r#ref: reference.to_owned(),
            by: by.to_owned(),
        };
        self.mutate(change).await
    }

    async fn outside_roots(&self, roots: &[HookRefusedRoot], paths: &[(Part, String)]) -> Result<()> {
        for root in roots {
            let source = &root.source;
            let real = hook_real_path(&root.path, self.rules, &*self.real_path_of)
                .await
                .map_err(|_| {
                    refused(format!(
                        "the real path of {source} cannot be found, so the hook cannot be shown to lie outside it"
                    ))
                })?;
            if let Some((part, _)) = paths
                .iter()
                .find(|(_, path)| hook_path_contains(&real, path, self.rules))
            {
                return Err(refused(format!(
                    "the hook's {} is inside {source}, which agents can write; keep hook programs where no agent can write",
                    part.as_str()
                )));
            }
        }
        Ok(())
    }

    fn path(&self, name: &str) -> String {
        node_path::join(&[&self.dir, name])
    }

    async fn read_if_present(&self, name: &str) -> Result<Option<String>> {
        Ok(fs::read_text(self.path(name)).await.unless("ENOENT")?)
    }

    /// The state as committed: the journal first, then the checkpoint.
    async fn read_state(&self) -> Result<TrustState> {
        let journal = self.read_if_present(HOOK_TRUST_JOURNAL).await?;
        let checkpoint = self.read_if_present(HOOK_TRUST_FILE).await?;
        parse_state(journal.as_deref(), checkpoint.as_deref())
    }

    /// One change under the lock, committed by its journal line and then checkpointed. False when
    /// there was nothing to change.
    async fn mutate(&self, change: Change) -> Result<bool> {
        let store = self.clone();
        finish(async move {
            // The store's directory may not exist yet on a first trust; `hooks` under it is made private.
            fs::mkdir_all(node_path::dirname(&store.dir)).await?;
            private_hook_directory(&store.dir, &store.privacy).await?;
            let work = async |lock: &HeldLock| store.mutate_locked(change, lock).await;
            with_file_lock(store.path(LOCK), &FileLockOptions::default(), work).await
        })
        .await
    }

    async fn mutate_locked(&self, change: Change, lock: &HeldLock) -> Result<bool> {
        let mut state = self.read_state().await?;
        if state.journal_used {
            // Fold what is committed (and drop a torn tail) before appending anything after it.
            self.checkpoint(state.seq, &state.records).await?;
        }
        let seq = state.seq + 1;
        let entry: JournalEntry = match change {
            Change::Trust { record, program } => {
                // The copy is durable before the record that names it; it is the bytes compared before.
                if let (Some(program), Some(path)) = (&program, &record.program_path) {
                    pin_hook_program(&self.dir, program, path, &self.privacy).await?;
                }
                JournalEntryTrust { seq, record }.into()
            }
            Change::Revoke { r#ref, by } => {
                if !state.records.contains_key(&r#ref) {
                    return Ok(false);
                }
                let at = self.clock.iso_now();
                JournalEntryRevoke { seq, r#ref, at, by }.into()
            }
        };
        lock.still_held().await?;
        self.append(&entry).await?;
        apply(&mut state.records, entry);
        self.checkpoint(seq, &state.records).await?;
        Ok(true)
    }

    /// Append and flush one journal line: the commit point.
    async fn append(&self, entry: &JournalEntry) -> Result<()> {
        let existed = self.read_if_present(HOOK_TRUST_JOURNAL).await?.is_some();
        self.write_flushed(&self.path(HOOK_TRUST_JOURNAL), OpenFlags::A, line_of(entry))
            .await?;
        if !existed {
            sync_directory(&self.dir).await?;
        }
        Ok(())
    }

    /// Publish `records` at `seq` as the checkpoint, durably, then empty the journal.
    async fn checkpoint(&self, seq: i64, records: &IndexMap<String, HookTrustRecord>) -> Result<()> {
        let checkpoint = Checkpoint {
            seq,
            records: sorted(records),
        };
        let mut text = js::stringify_indent(&checkpoint, 2);
        text.push('\n');
        self.publish(HOOK_TRUST_FILE, text).await?;
        self.publish(HOOK_TRUST_JOURNAL, String::new()).await
    }

    /// Replace `name` in the store's directory with `text`: new file, flushed, renamed, directory flushed.
    async fn publish(&self, name: &str, text: String) -> Result<()> {
        let tmp = self.path(&format!(".{name}.{}.tmp", crypto::random_uuid()));
        self.write_flushed(&tmp, OpenFlags::WX, text).await?;
        replace_file(&tmp, self.path(name)).await?;
        Ok(sync_directory(&self.dir).await?)
    }

    async fn write_flushed(&self, path: &str, flags: OpenFlags, text: String) -> Result<()> {
        let handle = fs::open_mode(path, flags, 0o600).await?;
        let written = async {
            handle.write_file(text).await?;
            handle.sync().await
        }
        .await;
        handle.close().await?;
        Ok(written?)
    }
}

/// What one writer changes.
enum Change {
    Trust {
        record: HookTrustRecord,
        program: Option<HookProgramBytes>,
    },
    Revoke {
        r#ref: String,
        by: String,
    },
}

/// The trust store of the store at `store_dir`. Refused on Windows without `options.privacy`.
pub fn open_hook_trust_store(store_dir: &str, options: HookTrustStoreOptions) -> Result<HookTrustStore> {
    HookTrustStore::new(store_dir, options)
}
