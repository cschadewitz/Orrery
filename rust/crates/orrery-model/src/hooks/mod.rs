//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the hand-written half of the hook
//! contract. The schemas are generated; what is here is what their refinements need, and the pure
//! functions beside them. `orrery_core::hooks` re-exports all of it next to the parts that read the
//! file system.
//!
//! Piece: HOOKS.

pub mod canonical;
pub mod command_handler;
pub mod decision;
pub mod decision_schema;
pub mod definition;
pub mod delivery;
pub mod events;
pub mod http_url;
pub mod issue_path;
pub mod limits;
pub mod older_releases;
pub mod reference;
pub mod secret_refs;
pub mod strictest;
pub mod tool_handlers;
pub mod variables;

pub use canonical::*;
pub use command_handler::*;
pub use decision::*;
pub use decision_schema::*;
pub use definition::*;
pub use delivery::*;
pub use events::*;
pub use http_url::*;
pub use issue_path::*;
pub use limits::*;
pub use older_releases::*;
pub use reference::*;
pub use secret_refs::*;
pub use strictest::*;
pub use tool_handlers::*;
pub use variables::*;

pub use crate::{
    EnvValue, HOOK_COMMAND_VARIABLES, HOOK_DIGEST, HOOK_ENVELOPE_VERSION, HOOK_HANDLER_KINDS,
    HOOK_ORRERY_FILLED_ARGUMENTS, HOOK_ORRERY_READ_TOOLS, HOOK_ORRERY_RUN_TOOLS, HOOK_ORRERY_WITHHELD_READ_TOOLS,
    HOOK_TEMPLATE_LIMITS, HOOKS_FLAG, HOOKS_FLAG_OFF_MESSAGE, HOOKS_OFF_MESSAGE, HOOKS_OPT_IN, HookCommandHandler,
    HookDefinition, HookDefinitionCoverage, HookEventName, HookEvents, HookHttpHandler, HookHttpHandlerHeaders,
    HookMcpHandler, HookOnFailure, HookOrreryHandler, HookPayloadMode, HookShell, HookTemplate, HookTemplateValue,
    HookTemplateValueField, HooksConfig, LIFECYCLE_EVENT_VERSION, SecretRef,
};

/// A fixed set of names that no schema has on its own.
macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        pub enum $name { $($(#[$inner])* #[serde(rename = $text)] $variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}
pub(crate) use names;
