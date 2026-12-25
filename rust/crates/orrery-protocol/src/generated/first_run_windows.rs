//! Generated from packages/protocol/src/first-run-windows.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsDirectory {
    pub path: String,
    pub dev: String,
    pub ino: String,
    pub uid: String,
}
