//! Shipped asset paths (`${ORRERY_RELEASE}` in a config's `templates:` and `workflows:`), resolved
//! against the concrete managed release the process runs from. One implementation for every reader:
//! the bootstrap loads with it, and the daemon's template catalog reads with it (#1235).

use orrery_base::{ErrorCode, OrreryError};

use crate::util::fs::real_path;

/// The placeholder a config writes for the managed release's directory.
pub const RELEASE_PLACEHOLDER: &str = "${ORRERY_RELEASE}";
/// The placeholder before the rename, which servers set up on 0.8 have in their configs. Refused since
/// 0.10: left as it is, it matches no file, and the server would run without the shipped workflows it
/// names (#1824). A managed update validates the config first, so the server stays on the release it
/// runs until the config is changed.
const LEGACY_RELEASE_PLACEHOLDER: &str = "${ORCA_RELEASE}"; // rename-keep: the 0.8 config placeholder, refused by name

/// Whether `path` names the managed release.
pub fn has_release_placeholder(path: &str) -> bool {
    path.contains(RELEASE_PLACEHOLDER)
}

/// `path` with every release placeholder removed.
pub fn without_release_placeholders(path: &str) -> String {
    path.replace(RELEASE_PLACEHOLDER, "")
}

/// A configuration's file patterns with the shipped paths resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAssets {
    pub templates: Vec<String>,
    pub workflows: Vec<String>,
}

/// Resolve shipped paths once; a running process never follows the moving release pointer.
pub fn release_assets(templates: &[String], workflows: &[String]) -> Result<ReleaseAssets, OrreryError> {
    let release = std::env::var_os("ORRERY_RELEASE").map(|value| value.to_string_lossy().into_owned());
    release_assets_in(release.as_deref(), templates, workflows)
}

/// [`release_assets`] with `ORRERY_RELEASE` given.
pub fn release_assets_in(
    release: Option<&str>,
    templates: &[String],
    workflows: &[String],
) -> Result<ReleaseAssets, OrreryError> {
    let release = release.filter(|path| !path.is_empty()).map(real_path).transpose()?;
    let resolve = |path: &String| -> Result<String, OrreryError> {
        if path.contains(LEGACY_RELEASE_PLACEHOLDER) {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "{path}: write {RELEASE_PLACEHOLDER} instead of {LEGACY_RELEASE_PLACEHOLDER} in the config's workflows and templates (the old name is not read since 0.10)"
                ),
            ));
        }
        if !has_release_placeholder(path) {
            return Ok(path.clone());
        }
        match &release {
            Some(release) => Ok(path.replace(RELEASE_PLACEHOLDER, &release.to_string_lossy())),
            None => Err(OrreryError::plain(
                "ORRERY_RELEASE must name a concrete managed release",
            )),
        }
    };
    let all = |paths: &[String]| paths.iter().map(resolve).collect::<Result<Vec<_>, _>>();
    Ok(ReleaseAssets {
        templates: all(templates)?,
        workflows: all(workflows)?,
    })
}
