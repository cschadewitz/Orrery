//! The command hook runner and its containment against real processes. Linux and Windows only: every other
//! system refuses command hooks before anything starts, which the unit tests show.
#![cfg(any(target_os = "linux", windows))]

mod command;
mod containment;
mod job_object;
mod red_team;
mod support;
