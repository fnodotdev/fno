//! Front-door routes: the command families answered here or handed to fno-agent.

#[cfg(feature = "app")]
pub mod accounts_route;
#[cfg(feature = "app")]
pub mod agents_client_route;
#[cfg(feature = "app")]
pub mod agents_mcp_route;
#[cfg(feature = "app")]
pub mod agents_menu;
#[cfg(feature = "app")]
pub mod bootstrap;
#[cfg(feature = "app")]
pub mod command_names;
#[cfg(feature = "app")]
pub mod group_help;
#[cfg(feature = "app")]
pub mod lead_refresh_canon;
#[cfg(feature = "app")]
pub mod lead_route;
#[cfg(feature = "app")]
pub mod paths_route;
#[cfg(feature = "app")]
pub mod remote_target;
#[cfg(feature = "app")]
pub mod whoami_seam;
#[cfg(feature = "app")]
pub mod worktree_door;
