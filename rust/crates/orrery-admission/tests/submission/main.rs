//! Request submission and the program service, over a stand-in for the orchestrator that starts runs
//! as orrery-engine's does and ends them without a node.

mod engine;
mod faults;
mod fixture;
mod program;
mod recovery;
mod requests;
