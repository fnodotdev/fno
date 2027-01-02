//! What `fno mux serve` puts on the network: the web bridge, the remote gateway, the app API, share and observe.

#[cfg(feature = "app")]
pub mod app_api;
#[cfg(feature = "web")]
pub mod attention_api;
#[cfg(feature = "app")]
pub mod backlog_snapshot;
#[cfg(feature = "app")]
pub mod chat_events;
#[cfg(feature = "web")]
pub mod chat_ws;
#[cfg(feature = "app")]
pub mod frame_ansi;
#[cfg(feature = "app")]
pub mod frame_html;
#[cfg(feature = "web")]
pub mod gateway;
#[cfg(feature = "web")]
mod gateway_acts;
#[cfg(feature = "web")]
mod gateway_bridge;
#[cfg(feature = "app")]
pub mod gateway_dial;
#[cfg(feature = "app")]
pub mod gateway_link;
#[cfg(feature = "web")]
mod gateway_reads;
#[cfg(feature = "web")]
mod gateway_terminal;
#[cfg(feature = "app")]
pub mod mail_door;
#[cfg(feature = "web")]
pub mod mux_link;
#[cfg(feature = "web")]
pub mod observe;
#[cfg(feature = "app")]
pub mod org_root;
#[cfg(feature = "web")]
mod phone;
#[cfg(feature = "app")]
pub(crate) mod screen;
#[cfg(feature = "web")]
pub mod share;
#[cfg(feature = "web")]
pub mod web;
#[cfg(feature = "app")]
pub(crate) mod web_agent;
#[cfg(feature = "web")]
pub(crate) mod web_answer;
#[cfg(feature = "app")]
pub(crate) mod web_core;
#[cfg(feature = "app")]
pub(crate) mod web_hq;
#[cfg(feature = "web")]
pub(crate) mod web_invites;
#[cfg(feature = "web")]
pub(crate) mod web_mine;
#[cfg(feature = "web")]
pub(crate) mod web_paging;
#[cfg(feature = "web")]
pub(crate) mod web_timing;
#[cfg(feature = "web")]
pub(crate) mod web_trace;
