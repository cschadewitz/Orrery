//! Content blocks: what a prompt sends and what an agent says.

use serde::{Deserialize, Serialize};

use super::{Meta, lossy};

/// Who a piece of content is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Assistant,
    User,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    #[serde(
        default,
        deserialize_with = "lossy::opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub audience: Option<Vec<Role>>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `ContentBlock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextContent),
    Image(ImageContent),
    Audio(AudioContent),
    ResourceLink(ResourceLink),
    Resource(EmbeddedResource),
}

impl ContentBlock {
    /// `{ type: "text", text }`.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(TextContent {
            text: text.into(),
            annotations: None,
            meta: None,
        })
    }

    /// The block's text, when it is a text block.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(block) => Some(&block.text),
            _ => None,
        }
    }

    /// The block's `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Image(_) => "image",
            Self::Audio(_) => "audio",
            Self::ResourceLink(_) => "resource_link",
            Self::Resource(_) => "resource",
        }
    }
}

/// A prompt is a string or blocks; a string is one text block.
impl From<&str> for ContentBlock {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextContent {
    pub text: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioContent {
    pub data: String,
    pub mime_type: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceLink {
    pub uri: String,
    pub name: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedResource {
    pub resource: EmbeddedResourceContents,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `EmbeddedResourceResource`: text first, as the SDK's union tries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddedResourceContents {
    #[serde(rename_all = "camelCase")]
    Text {
        uri: String,
        #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        text: String,
        #[serde(
            rename = "_meta",
            default,
            deserialize_with = "lossy::opt",
            skip_serializing_if = "Option::is_none"
        )]
        meta: Option<Meta>,
    },
    #[serde(rename_all = "camelCase")]
    Blob {
        uri: String,
        #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        blob: String,
        #[serde(
            rename = "_meta",
            default,
            deserialize_with = "lossy::opt",
            skip_serializing_if = "Option::is_none"
        )]
        meta: Option<Meta>,
    },
}
