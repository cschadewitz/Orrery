//! Expand config-style glob patterns into a sorted list of absolute file paths.

use std::path::Path;

use orrery_base::OrreryError;

/// Resolve `patterns` (relative ones against `base_dir`) to absolute paths, deduped and sorted.
pub fn expand_patterns(patterns: &[String], base_dir: &Path) -> Result<Vec<String>, OrreryError> {
    let _ = (patterns, base_dir);
    todo!("CORE: glob expansion")
}
