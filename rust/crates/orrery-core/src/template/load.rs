//! Load prompt templates from markdown files matched by config glob patterns.

use orrery_base::OrreryError;

use super::registry::{TemplateRegistry, parse_prompt_template};
use crate::util::fs::read_text;
use crate::util::glob::expand_patterns;

/// Load every template matched by `patterns` (relative ones resolved against `base_dir`) into a
/// registry.
pub fn load_templates(patterns: &[String], base_dir: &str) -> Result<TemplateRegistry, OrreryError> {
    let mut registry = TemplateRegistry::default();
    for file in expand_patterns(patterns, base_dir)? {
        registry.register(parse_prompt_template(&read_text(&file)?, Some(&file))?);
    }
    Ok(registry)
}
