//! Which approval does an inbox answer to a permission ask belong to?
//!
//! The answer goes through `fno mail ask --answer`, the door a person already
//! uses, so its caller check and the daemon's user check decide every grant.
//! This module grants nothing. The daemon closes the question once it sends
//! the answer, and a refusal leaves the question open.

use crate::paths::AgentsHome;

/// What the answer door said when it refused, in its own words.
#[derive(Debug, PartialEq)]
pub(crate) struct DoorRefusal(String);

/// Why an inbox answer to a permission ask was not sent.
#[derive(Debug, PartialEq, thiserror::Error)]
pub(crate) enum AnswerError {
    #[error("the record of waiting calls is unreadable, so nothing was closed")]
    Unreadable,
    #[error("answer allow_once or deny. Or run: {command}")]
    BadChoice { command: String },
    #[error("{why}\nAnswer it at your terminal: {command}")]
    Refused { why: String, command: String },
}

/// The worker that waits and the token of its call, from the holder's own
/// record and never from the question's words. `Ok(None)`: no call waits.
fn waiting(home: &AgentsHome, question_id: &str) -> Result<Option<(String, String)>, AnswerError> {
    if !crate::codex_approval::pending_reachable(home) {
        return Err(AnswerError::Unreadable);
    }
    let codex = crate::codex_approval::pending(home)
        .into_iter()
        .find_map(|record| {
            let held = record
                .pending
                .iter()
                .find(|a| a.question_id.as_deref() == Some(question_id))?;
            Some((record.worker.clone(), held.token.clone()))
        });
    if codex.is_some() {
        return Ok(codex);
    }
    let turns = home.root().join("agents").join("turns");
    let Some((session, ask)) = crate::opencode_turn::held_question(&turns, question_id) else {
        return Ok(None);
    };
    let registry =
        crate::state::load_registry(&home.registry_json()).map_err(|_| AnswerError::Unreadable)?;
    let worker = registry
        .find_name_or_full_session_id(&session)
        .ok_or(AnswerError::Unreadable)?;
    Ok(Some((worker.name.clone(), ask)))
}

/// `None` hands `id` to the ordinary close: it is no permission ask, or no call
/// waits on it, so there is nothing to grant. While a call waits it never takes
/// that close, and `text` is `None` for a close that carries no answer.
pub(crate) fn answer(
    home: &AgentsHome,
    id: &str,
    text: Option<&str>,
) -> Option<Result<String, AnswerError>> {
    let qid = crate::numbers::resolve('q', id).unwrap_or_else(|| id.to_string());
    let index = crate::provider_cap::questions_path(home);
    let open = crate::outstanding::read_open_questions(&index).ok()?;
    let question = open.iter().find(|q| q.id == qid)?;
    question
        .subject
        .as_deref()
        .filter(|s| s.contains(crate::thread_permission::SUBJECT_MARK))?;
    let routed = route(waiting(home, &qid), text.map(str::trim), &run_door);
    if routed.is_none() {
        println!("outstanding: {id}: no call waits; closed");
    }
    routed
}

fn route(
    waiting: Result<Option<(String, String)>, AnswerError>,
    choice: Option<&str>,
    door: &dyn Fn(&[String]) -> Result<String, DoorRefusal>,
) -> Option<Result<String, AnswerError>> {
    match waiting {
        Ok(None) => None,
        Ok(Some((worker, token))) => Some(send(&worker, &token, choice, door)),
        Err(e) => Some(Err(e)),
    }
}

fn run_door(argv: &[String]) -> Result<String, DoorRefusal> {
    let out = std::process::Command::new(crate::mail_cli::send_raw::agents_binary())
        .args(argv)
        .output()
        .map_err(|e| DoorRefusal(e.to_string()))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(DoorRefusal(text(&out.stderr)))
    }
}

fn send(
    worker: &str,
    token: &str,
    choice: Option<&str>,
    door: &dyn Fn(&[String]) -> Result<String, DoorRefusal>,
) -> Result<String, AnswerError> {
    let command = crate::thread_permission::answer_command(worker, "allow_once|deny", token);
    let Some(choice @ ("allow_once" | "deny")) = choice else {
        return Err(AnswerError::BadChoice { command });
    };
    let argv = [
        "mail",
        "ask",
        worker,
        "--answer",
        choice,
        "--approval",
        token,
    ]
    .map(str::to_string);
    door(&argv).map_err(|DoorRefusal(why)| AnswerError::Refused { why, command })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_call_is_answered_at_its_door_and_a_dead_one_closes() {
        let held = || Ok(Some(("w1".to_string(), "tok".to_string())));
        let asked = std::cell::RefCell::new(Vec::new());
        let sent = route(held(), Some("allow_once"), &|argv| {
            asked.borrow_mut().push(argv.join(" "));
            Ok("sent".to_string())
        });
        assert_eq!(sent, Some(Ok("sent".to_string())));
        assert_eq!(
            *asked.borrow(),
            ["mail ask w1 --answer allow_once --approval tok"]
        );

        // A caller the door refuses gets the command, and no other path.
        let refused = route(held(), Some("allow_once"), &|_| {
            Err(DoorRefusal("only the user".to_string()))
        });
        let line = refused.and_then(Result::err).map(|e| e.to_string());
        let line = line.unwrap_or_default();
        assert!(line.contains("only the user"), "{line}");
        assert!(
            line.contains("fno mail ask w1 --answer allow_once|deny --approval tok"),
            "{line}"
        );

        // While a call waits, neither a withdrawal nor another word closes it.
        let never = |_: &[String]| -> Result<String, DoorRefusal> { panic!("nothing to send") };
        for choice in [None, Some("allow_always")] {
            assert!(matches!(
                route(held(), choice, &never),
                Some(Err(AnswerError::BadChoice { .. }))
            ));
        }
        // With no call waiting there is nothing to grant: the ordinary close.
        for choice in [None, Some("deny")] {
            assert_eq!(route(Ok(None), choice, &never), None);
        }
        assert_eq!(
            route(Err(AnswerError::Unreadable), None, &never),
            Some(Err(AnswerError::Unreadable))
        );
    }
}
