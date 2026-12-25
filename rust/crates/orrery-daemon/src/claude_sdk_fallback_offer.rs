//! The per-agent setting for Claude Code's offers to retry a flagged turn on another model, on the
//! Claude Agent SDK route (#1135; `orrery_claude::refusal_fallback`). From
//! packages/cli/src/claude-sdk-fallback-offer.ts.
//!
//! The agent's `claudeCode.modelFallbackOffer` decides when it is set: `on` or `off`. Left out, the
//! setting is off, and the first eligible offer asks a person once whether to turn retry offers on.
//! Orrery remembers that answer here, in a small file in the store, where an agent cannot write: the
//! occurrence flag (`asked`) and what the person picked (`enabled`). A config value always wins over the
//! remembered answer, and deleting an agent's entry asks again.
//!
//! The file is read on every use, so a session started later, or another daemon over the same store,
//! sees an answer as soon as it is written. Writes take the file's lock and replace the file whole.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Json, JsonObject, OrreryError, Result, finish, json, node_path as path};
use orrery_claude::refusal_fallback::{ClaudeSdkFallbackOfferSetting, ClaudeSdkFallbackOfferState};
use orrery_js::json::{parse, stringify_indent};
use orrery_model::AgentSpecClaudeCodeModelFallbackOffer as Configured;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, WriteOptions};

/// The store file that remembers each agent's answer, under the store directory.
pub const FALLBACK_OFFER_FILE: &str = "claude-sdk-model-fallback-offer.json";

/// The answers `file` remembers, by agent.
async fn remembered(file: &str) -> Result<JsonObject> {
    let text = match fs::read_text(file).await {
        Ok(text) => text,
        Err(error) if error.code == "ENOENT" => return Ok(JsonObject::new()),
        Err(error) => return Err(error.into()),
    };
    let parsed = parse(&text).map_err(OrreryError::foreign)?;
    let agents = parsed.get("agents").and_then(Json::as_object);
    let Some(agents) = agents.filter(|_| parsed["version"] == 1) else {
        return Err(OrreryError::plain(format!(
            "{file} is not a retry-offer settings file Orrery wrote"
        )));
    };
    let answered = |entry: &Json| {
        let enabled = entry["enabled"].as_bool().filter(|_| entry["asked"] == true)?;
        let at = entry["at"].as_str().unwrap_or_default();
        Some(json!({ "asked": true, "enabled": enabled, "at": at }))
    };
    let kept = agents
        .iter()
        .filter_map(|(id, entry)| Some((id.clone(), answered(entry)?)));
    Ok(kept.collect())
}

#[derive(Clone)]
struct Setting {
    agent_id: String,
    configured: Option<Configured>,
    file: String,
    clock: Rc<dyn Clock>,
}

/// The setting for one agent. `configured` is the agent's `claudeCode.modelFallbackOffer`; `store_dir`
/// the resolved store directory.
pub fn claude_sdk_fallback_offer_setting(
    agent_id: &str,
    configured: Option<Configured>,
    store_dir: &str,
    clock: Rc<dyn Clock>,
) -> Rc<dyn ClaudeSdkFallbackOfferSetting> {
    Rc::new(Setting {
        agent_id: agent_id.to_owned(),
        configured,
        file: path::join(&[store_dir, FALLBACK_OFFER_FILE]),
        clock,
    })
}

#[async_trait(?Send)]
impl ClaudeSdkFallbackOfferSetting for Setting {
    async fn state(&self) -> Result<ClaudeSdkFallbackOfferState> {
        use ClaudeSdkFallbackOfferState::{AskFirst, Off, On};
        match self.configured {
            Some(Configured::On) => return Ok(On),
            Some(Configured::Off) => return Ok(Off),
            None => {}
        }
        Ok(match remembered(&self.file).await?.get(&self.agent_id) {
            None => AskFirst,
            Some(entry) if entry["enabled"] == true => On,
            Some(_) => Off,
        })
    }

    async fn answered(&self, enabled: bool) -> Result<()> {
        finish(remember(self.clone(), enabled)).await
    }
}

async fn remember(setting: Setting, enabled: bool) -> Result<()> {
    let Setting {
        agent_id, file, clock, ..
    } = setting;
    fs::mkdir_all(path::dirname(&file)).await?;
    with_file_lock(format!("{file}.lock"), &FileLockOptions::default(), async |held| {
        let mut agents = remembered(&file).await?;
        agents.insert(
            agent_id,
            json!({ "asked": true, "enabled": enabled, "at": clock.iso_now() }),
        );
        // Staged in a file this writer creates itself (`wx`), so its mode is the one given here, then
        // renamed over the old file; on failure only that staging file is removed.
        let staged = format!("{file}.{}.tmp", orrery_sys::crypto::random_uuid());
        let text = stringify_indent(&json!({ "version": 1, "agents": agents }), 2) + "\n";
        fs::write_file_with(&staged, text, WriteOptions::new_file(0o600)).await?;
        let placed = async {
            held.still_held().await?;
            fs::rename(&staged, &file).await?;
            Ok(())
        };
        let placed: Result<()> = placed.await;
        if placed.is_err() {
            let _ = fs::unlink(&staged).await;
        }
        placed
    })
    .await
}
