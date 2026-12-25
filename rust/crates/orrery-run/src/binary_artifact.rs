//! An artifact whose body is not text (#2535): a picture, a PDF, a recording, an archive.
//!
//! Its bytes are stored as the agent wrote them and are never decoded. So nothing that works on
//! text works on one: it has no front matter and no structured data, a secret in it cannot be
//! taken out, and a prompt is told what it is and where instead of what it says. Whether a body
//! is text is its media type's answer (`is_text_media_type`), here as in the daemon.
//!
//! From packages/engine/src/binary-artifact.ts.

use orrery_base::{ErrorCode, Json, OrreryError};
use orrery_contracts::agents::HostFileTooLarge;
use orrery_model::media_types::{binary_media_type_of_path, is_binary_media_type};

use crate::model::{Artifact, ArtifactSpec};

const MIB: u64 = 1024 * 1024;

/// The largest binary deliverable a step may hand in.
pub const MAX_BINARY_DELIVERABLE_BYTES: u64 = 256 * MIB;

/// The media type of the deliverable at `path` when it is not text, else `None`: what the
/// workflow declared, or with nothing declared what the file's extension says it is.
pub fn binary_deliverable_type<'a>(spec: &'a ArtifactSpec, path: &str) -> Option<&'a str> {
    match spec.media_type.as_deref() {
        None | Some("") => binary_media_type_of_path(path),
        declared => declared.filter(|media_type| is_binary_media_type(media_type)),
    }
}

/// Why no file could pass this deliverable's rules, when they are about text and it is not.
/// Checked before the file is read: nothing in it would change the answer.
pub fn text_rules_on_binary(spec: &ArtifactSpec, media_type: &str) -> Option<String> {
    let rules = spec.validate.as_ref()?;
    let required = rules.required_fields.iter().flatten();
    let valued = rules.field_values.iter().flat_map(|values| values.keys());
    let mut fields: Vec<&str> = Vec::new();
    for field in required.chain(valued) {
        if !fields.contains(&field.as_str()) {
            fields.push(field);
        }
    }
    let mut asked = Vec::new();
    if !fields.is_empty() {
        asked.push(format!("front matter ({})", fields.join(", ")));
    }
    if let Some(least) = rules.min_body_length.filter(|least| *least > 0) {
        asked.push(format!("a text body of at least {least} characters"));
    }
    if asked.is_empty() {
        return None;
    }
    Some(format!(
        "this deliverable is {media_type}, a binary file, but its workflow asks it for {}. No file written there can \
         pass: say in your answer that the workflow's validate rules or mediaType for it must change",
        asked.join(" and ")
    ))
}

/// What the agent is told about a deliverable over the limit.
pub fn too_large_reason(error: &HostFileTooLarge) -> String {
    let HostFileTooLarge { max_bytes, size } = error;
    let size = size.map_or_else(String::new, |size| format!(" ({size} bytes)"));
    let limit = if max_bytes % MIB == 0 {
        format!("{} MiB", max_bytes / MIB)
    } else {
        format!("{max_bytes} bytes")
    };
    format!("the file is too large{size}: a binary deliverable may be at most {limit}. Write a smaller one")
}

/// A binary body that holds a secret value the run read: refused whole, before anything is stored.
/// The error carries this, as an instance of its class does.
#[derive(Clone, Copy, Debug)]
pub struct BinaryHoldsSecret;

impl BinaryHoldsSecret {
    pub fn error(details: Json) -> OrreryError {
        let message = "the file holds a secret value this run was given, and a value cannot be taken out of a \
                       binary file, so it was not stored. Write it again without that value";
        OrreryError::new(ErrorCode::ArtifactInvalid, message)
            .with_details(details)
            .attach(BinaryHoldsSecret)
    }
}

/// What a prompt or a condition gets as a binary artifact's `content`: what it is and where it is,
/// never its bytes read as text. The path is where the step that made it wrote it, on that step's
/// host. It says the file is an input because the prompt otherwise tells the agent to leave other
/// attempts' files alone.
pub fn describe_binary_artifact(artifact: &Artifact) -> String {
    let Artifact {
        name,
        media_type,
        size,
        path,
        ..
    } = artifact;
    let place = match path.as_deref() {
        None | Some("") => String::new(),
        Some(path) => format!(", path {path}. It is an input: open the file at that path"),
    };
    format!("[Binary file, not shown as text: name {name}, type {media_type}, size {size} bytes{place}]")
}
