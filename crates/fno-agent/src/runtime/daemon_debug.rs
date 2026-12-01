//! The daemon's debug breadcrumbs: the startup line and one line per served
//! request, routed into the shared debug log. The module exists so
//! runtime/daemon.rs, already over the file budget, stays shrink-only.

use super::daemon::{dispatch_agent, dispatch_channel, Ctx};
use crate::protocol::{ErrorCode, Namespace, Request, Response, ResponsePayload};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

fn debug_path(state_root: &Path) -> PathBuf {
    crate::state_layout::home_of(state_root, "logs").join("debug.log")
}

/// The daemon's startup line: names the log and records the start.
pub fn startup(state_root: &Path) {
    crate::debug_log::note_startup(
        &debug_path(state_root),
        "fno-agent-daemon",
        &format!("start pid {}", std::process::id()),
    );
}

/// One line per served request: method, outcome and duration.
pub fn request_note(state_root: &Path, req: &Request, started: Instant, response: &Response) {
    let verdict = match &response.payload {
        ResponsePayload::Ok(_) => "ok",
        ResponsePayload::Err(_) => "err",
    };
    crate::debug_log::note(
        &debug_path(state_root),
        "fno-agent-daemon",
        &format!(
            "request {} {} {}ms",
            req.method,
            verdict,
            started.elapsed().as_millis()
        ),
    );
}

/// Route one request to its namespace handler, the daemon's arm selector.
/// The handlers stay in daemon.rs (pub(super) to the runtime group); this
/// module times and logs the round trip so daemon.rs stays shrink-only.
pub(super) async fn serve(ctx: &Arc<Ctx>, req: &Request) -> Response {
    match Namespace::of(&req.method) {
        Namespace::Agent => dispatch_agent(ctx, req).await,
        Namespace::Channel => dispatch_channel(ctx, req).await,
        Namespace::Unknown => Response::err(
            req.id,
            ErrorCode::UnknownMethod,
            format!("unknown namespace for method `{}`", req.method),
        ),
    }
}
