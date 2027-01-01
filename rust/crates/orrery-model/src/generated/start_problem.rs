//! Generated from packages/core/src/start-problem.ts by rust/schema-export. Do not edit.

/// How a configuration a daemon could not start with is refused before it is saved (#2603). The daemon writes the rest
/// of the sentence from ids and paths only, so a client that withholds other validation messages, which can quote the
/// file, may show one that starts with this.
pub const START_PROBLEM: &str = "A daemon could not start with this configuration: ";
