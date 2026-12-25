//! Agent-designed views: catalog, resolvers, view service and feedback. And the daemon's models over
//! project memory and peer collaboration.
//!
//! Piece: PEERS. See rust/PORTING.md.

pub mod caller;
pub mod catalog_methods;
pub mod data;
pub mod feedback;
pub mod memory_methods;
pub mod memory_model;
pub mod memory_people;
pub mod peers_methods;
pub mod peers_model;
pub mod peers_principal;
pub mod peers_toolset;
pub mod view_methods;
pub mod view_service;
