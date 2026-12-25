//! What the hand-written stand-ins for SCHEMA's generated types share. Deleted with them.

macro_rules! text_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
            pub fn parse(text: &str) -> Option<Self> { Self::ALL.iter().copied().find(|v| v.as_str() == text) }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
    };
}

/// An event union whose members share their envelope: `id`, `seq`, `at`, who wrote it, a payload.
macro_rules! journal_events {
    ($union:ident, $by:ident: $by_type:ty, { $($variant:ident = $tag:literal => $body:ident($payload:ty)),+ $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = "type")]
        pub enum $union { $(#[serde(rename = $tag)] $variant($body)),+ }
        $(
            #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
            pub struct $body {
                pub id: String,
                pub seq: i64,
                pub at: String,
                pub $by: $by_type,
                pub payload: $payload,
            }
        )+
        impl $union {
            pub fn r#type(&self) -> &'static str { match self { $($union::$variant(_) => $tag),+ } }
            pub fn id(&self) -> &str { match self { $($union::$variant(e) => &e.id),+ } }
            pub fn seq(&self) -> i64 { match self { $($union::$variant(e) => e.seq),+ } }
            pub fn at(&self) -> &str { match self { $($union::$variant(e) => &e.at),+ } }
            pub fn $by(&self) -> &$by_type { match self { $($union::$variant(e) => &e.$by),+ } }
        }
    };
}

pub(crate) use {journal_events, text_enum};
