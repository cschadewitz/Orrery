//! Generated from packages/core/src/template/render.ts by rust/schema-export. Do not edit.

/// The type of [`TEMPLATE_AUTHORING_BOUNDS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TemplateAuthoringBounds {
    pub max_output_length: i64,
    pub max_operations: i64,
}

/// The bounds for rendering a template outside a run: a preview, or a check of what it reads.
pub const TEMPLATE_AUTHORING_BOUNDS: TemplateAuthoringBounds = TemplateAuthoringBounds {
    max_output_length: 262_144,
    max_operations: 100_000,
};
