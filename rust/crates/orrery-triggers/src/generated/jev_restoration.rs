//! Generated from packages/integrations/src/jev/restoration.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JevCredentialBinding {
    pub account: String,
    pub reference: String,
}

impl Serialize for JevCredentialBinding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "typesafe")?;
        map.serialize_entry("account", &self.account)?;
        map.serialize_entry("reference", &self.reference)?;
        map.end()
    }
}

impl JevCredentialBinding {
    pub const PROVIDER: &'static str = "typesafe";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JevRestorationDescriptor {
    pub code_identity: String,
    pub dependency_identity: String,
    pub defaults: JevRestorationDescriptorDefaults,
    pub credential_binding: JevCredentialBinding,
}

impl Serialize for JevRestorationDescriptor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("plugin", "jev-eval")?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("codeIdentity", &self.code_identity)?;
        map.serialize_entry("dependencyIdentity", &self.dependency_identity)?;
        map.serialize_entry("transport", "typesafe-http-v1")?;
        map.serialize_entry("defaults", &self.defaults)?;
        map.serialize_entry("credentialBinding", &self.credential_binding)?;
        map.end()
    }
}

impl JevRestorationDescriptor {
    pub const PLUGIN: &'static str = "jev-eval";
    pub const SCHEMA_VERSION: i64 = 1;
    pub const TRANSPORT: &'static str = "typesafe-http-v1";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JevRestorationDescriptorDefaults {
    pub model: Option<String>,
    /// At most 2,048 characters, with no trailing `/` (`endpoint` below).
    pub base_url: String,
}

impl JevRestorationDescriptorDefaults {
    /// The fields without a default. The others have theirs.
    pub fn new(base_url: String) -> Self {
        Self { model: None, base_url }
    }
}

/// `digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 123);
/// `label`
pub static LABEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 124);
/// `bindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 126);
/// `descriptorSchema`
pub static DESCRIPTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 133);
orrery_schema::parsed!(JevCredentialBinding, BINDING_SCHEMA);
orrery_schema::parsed!(JevRestorationDescriptor, DESCRIPTOR_SCHEMA);
