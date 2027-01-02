//! The daemon dashboard (docs/adr/0015-daemon-dashboard.md).

pub mod daemon;
pub mod events;
pub mod facade;
pub mod file_route;
pub mod files;
pub mod gate;
pub mod headers;
pub mod http;
pub mod hub;
pub mod hub_links;
pub mod invalidations;
pub mod lan;
pub mod lan_certificate;
pub mod methods;
pub mod options;
pub mod owner;
pub mod rate_limit;
pub mod routes;
pub mod sessions;
pub mod signin;
pub mod static_files;

#[cfg(test)]
mod event_routes_test;
#[cfg(test)]
mod facade_rows_test;
#[cfg(test)]
mod facade_test;
#[cfg(test)]
mod facade_testing;
#[cfg(test)]
mod fleet_test;
#[cfg(test)]
mod hub_test;
#[cfg(test)]
mod hub_testing;
#[cfg(test)]
mod lan_certificate_test;
#[cfg(test)]
mod lan_live_test;
#[cfg(test)]
mod lan_test;
#[cfg(test)]
mod options_test;
#[cfg(test)]
mod owner_approval_test;
#[cfg(test)]
mod rate_limit_test;
#[cfg(test)]
mod security_test;
#[cfg(test)]
mod sessions_test;
#[cfg(test)]
mod signin_test;
#[cfg(test)]
mod site_testing;
#[cfg(test)]
mod static_files_test;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod watch_testing;
