//! Prompt templates: rendering, the registry and the deliverables block.

pub mod deliverables;
pub mod load;
pub mod registry;
pub mod render;

pub use deliverables::{
    BlockItem, Deliverable, compose_agent_prompt, parse_deliverables_block, render_deliverables_block,
};
pub use load::load_templates;
pub use registry::{PromptTemplate, TemplateRegistry, parse_prompt_template};
pub use render::{
    EachTag, ExpressionUse, OnExpression, RenamedPartial, RenderOptions, TEMPLATE_AUTHORING_BOUNDS, Tag,
    TemplateAuthoringBounds, check_template, format_value, parse_each_tag, rename_partial, render_template, scan_tags,
    template_references, template_values, unknown_item,
};
