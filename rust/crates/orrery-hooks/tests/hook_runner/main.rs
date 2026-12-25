//! The command hook runner and its containment against real processes. Linux only: every other system
//! refuses command hooks before anything starts, which the unit tests show.
#![cfg(target_os = "linux")]

mod command;
mod containment;
mod red_team;
mod support;
