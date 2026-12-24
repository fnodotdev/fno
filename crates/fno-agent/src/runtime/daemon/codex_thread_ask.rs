//! `agent.ask` on a hosted codex thread: a message drives or steers its turn,
//! and `--answer` settles the approval it is waiting on.

use super::*;
use crate::codex_approval::{ApprovalError, Choice, PersonAnswer};

pub(super) async fn ask_codex_thread(
    ctx: &Ctx,
    req: &Request,
    entry: &RegistryEntry,
    message: String,
) -> Response {
    if let Some(raw) = req.params.pointer("/answer").and_then(Value::as_str) {
        return answer_approval(ctx, req, entry, raw).await;
    }
    // An ask is a person's own word, so it opens a stopped worker too.
    let closed = entry.status == AgentStatus::Orphaned || entry.is_stopped_on_purpose();
    let opened = if closed {
        super::codex_thread_resume::reopen_codex_thread(ctx, entry, true).await
    } else {
        ensure_codex_thread_handle(ctx, entry).await
    };
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => return Response::err(req.id, ErrorCode::InvalidStatus, error),
    };
    // Submit + bounded wait: while a turn is driving this STEERS into
    // it instead of queueing behind a whole 600s turn, and a turn
    // longer than the bound answers `in_flight` (reply: null) with the
    // turn id - the old shape held a lock past the client's 120s
    // RESPONSE_DEADLINE and the ask failed silently while the daemon
    // kept driving. The reply is never lost: it persists in the
    // rollout and surfaces via `agent_ask_done` when the turn ends.
    let submitted = match handle.submit(message).await {
        Ok(reply_rx) => reply_rx,
        Err(error) => return Response::err(req.id, ErrorCode::InvalidStatus, error),
    };
    let turn = match tokio::time::timeout(crate::codex_thread::ask_wait(), submitted).await {
        Ok(Ok(Ok(receipt))) => receipt,
        Ok(Ok(Err(error))) => {
            return Response::err(req.id, ErrorCode::Internal, error);
        }
        Ok(Err(_)) => {
            return Response::err(req.id, ErrorCode::Internal, "codex thread actor is gone");
        }
        Err(_) => {
            return Response::ok(
                req.id,
                json!({
                    "reply": null,
                    "backend": "codex-thread",
                    "turn_id": handle.current_turn_id(),
                    "status": "in_flight",
                    "harness_session_id": entry.harness_session_id,
                }),
            );
        }
    };
    // The registry bump + agent_ask_done event fire from the actor's
    // on-done hook now, not here: an in_flight ask returns before the
    // turn ends, so this path only formats the answer.
    Response::ok(
        req.id,
        json!({
            "reply": turn.text,
            "backend": "codex-thread",
            "turn_id": turn.turn_id,
            "status": turn.status,
            "harness_session_id": entry.harness_session_id,
        }),
    )
}

/// Send a person's answer to the approval its `--approval` token names.
/// The client proves the caller and stamps the request; a grant that arrives
/// with any other stamp, or none, is refused.
async fn answer_approval(ctx: &Ctx, req: &Request, entry: &RegistryEntry, raw: &str) -> Response {
    let refuse = |error: ApprovalError| {
        Response::err(
            req.id,
            ErrorCode::InvalidStatus,
            format!("ask --answer: {}: {error}", entry.name),
        )
    };
    let Some(choice) = Choice::parse(raw) else {
        return refuse(ApprovalError::BadChoice(raw.to_string()));
    };
    let caller = req
        .params
        .pointer("/answer_caller")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if choice.grants() && caller != "user" {
        return Response::err(
            req.id,
            ErrorCode::InvalidStatus,
            format!("ask --answer: only the user at their terminal grants a permission answer (caller: {caller})"),
        );
    }
    let handle = match ensure_codex_thread_handle(ctx, entry).await {
        Ok(handle) => handle,
        Err(error) => return Response::err(req.id, ErrorCode::InvalidStatus, error),
    };
    let answer = PersonAnswer {
        choice,
        approval: req
            .params
            .pointer("/approval")
            .and_then(Value::as_str)
            .map(str::to_string),
        caller: caller.to_string(),
    };
    let receipt = match handle.answer(answer).await {
        Ok(receipt) => receipt,
        Err(error) => return refuse(error),
    };
    crate::claude_ask::emit_event(
        &ctx.home.events_jsonl(),
        "agent_prompt_answered",
        &[
            ("name", json!(entry.name)),
            ("answer", json!(choice.as_str())),
            ("short_id", json!(entry.short_id)),
            ("approval", json!(receipt.approval)),
            ("resolved", json!(receipt.resolved)),
            ("caller", json!(caller)),
            ("via", json!("codex-app-server")),
        ],
    );
    let outcome = if receipt.resolved {
        "codex reads the request as resolved, and does not say whose answer it took"
    } else {
        "sent, but codex has not confirmed it yet"
    };
    Response::ok(
        req.id,
        json!({
            "reply": format!(
                "sent: {} for approval {} (item {} of turn {}): {}; {outcome}",
                receipt.answer, receipt.approval, receipt.item_id, receipt.turn_id, receipt.scope
            ),
            "backend": "codex-thread",
            "receipt": receipt,
        }),
    )
}
