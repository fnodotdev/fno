use super::daemon::Ctx;
use crate::protocol::{Request, Response};

pub(super) fn rpc(ctx: &Ctx, req: &Request) -> Response {
    match req.method.as_str() {
        "agent.needs" => crate::backlog::needs_rpc::rpc(&ctx.home, req),
        "agent.lanes" => crate::spawn_gate_probe::lanes_rpc(ctx, req),
        _ => crate::spawn_gate_probe::gate_probe_rpc(ctx, req),
    }
}
