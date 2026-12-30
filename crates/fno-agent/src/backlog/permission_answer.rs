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
    #[error("no call waits on this question any more")]
    NothingWaits,
    #[error("answer allow_once or deny. Or run: {command}")]
    BadChoice { command: String },
    #[error("{why}\nAnswer it at your terminal: {command}")]
    Refused { why: String, command: String },
}

/// The worker that waits, and the token of the call it waits on. Both come from
/// the holder's own record, never from the question's words.
fn waiting(home: &AgentsHome, question_id: &str) -> Option<(String, String)> {
    let codex = crate::codex_approval::pending(home)
        .into_iter()
        .find_map(|record| {
            let held = record
                .pending
                .iter()
                .find(|a| a.question_id.as_deref() == Some(question_id))?;
            Some((record.worker.clone(), held.token.clone()))
        });
    codex.or_else(|| {
        let turns = home.root().join("agents").join("turns");
        let (session, ask) = crate::opencode_turn::held_question(&turns, question_id)?;
        let registry = crate::state::load_registry(&home.registry_json()).ok()?;
        let worker = registry
            .find_name_or_full_session_id(&session)?
            .name
            .clone();
        Some((worker, ask))
    })
}

/// `None` when `id` is no permission ask: the ordinary close handles it. A
/// permission ask never takes that close, so `text` is `None` for a close that
/// carries no answer, and it is refused.
pub(crate) fn answer(
    home: &AgentsHome,
    id: &str,
    text: Option<&str>,
) -> Option<Result<String, AnswerError>> {
    let qid = crate::numbers::resolve('q', id).unwrap_or_else(|| id.to_string());
    let index = crate::provider_cap::questions_path(home);
    let open = crate::outstanding::read_open_questions(&index).ok()?;
    let question = open.iter().find(|q| q.id == qid)?;
    let marked = question
        .subject
        .as_deref()
        .is_some_and(|s| s.contains(crate::thread_permission::SUBJECT_MARK));
    marked.then(|| send(waiting(home, &qid), text.map(str::trim), &run_door))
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
    waiting: Option<(String, String)>,
    choice: Option<&str>,
    door: &dyn Fn(&[String]) -> Result<String, DoorRefusal>,
) -> Result<String, AnswerError> {
    let Some((worker, token)) = waiting else {
        return Err(AnswerError::NothingWaits);
    };
    let command = crate::thread_permission::answer_command(&worker, "allow_once|deny", &token);
    let Some(choice @ ("allow_once" | "deny")) = choice else {
        return Err(AnswerError::BadChoice { command });
    };
    let argv = [
        "mail",
        "ask",
        &worker,
        "--answer",
        choice,
        "--approval",
        &token,
    ]
    .map(str::to_string);
    door(&argv).map_err(|DoorRefusal(why)| AnswerError::Refused { why, command })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inbox_answer_takes_the_answer_door_and_a_refusal_names_the_command() {
        let held = || Some(("w1".to_string(), "tok".to_string()));
        let asked = std::cell::RefCell::new(Vec::new());
        let sent = send(held(), Some("allow_once"), &|argv| {
            asked.borrow_mut().push(argv.join(" "));
            Ok("sent".to_string())
        });
        assert_eq!(sent, Ok("sent".to_string()));
        assert_eq!(
            *asked.borrow(),
            ["mail ask w1 --answer allow_once --approval tok"]
        );

        // A caller the door refuses gets the command, and no other path.
        let refused = send(held(), Some("allow_once"), &|_| {
            Err(DoorRefusal("only the user".to_string()))
        });
        let line = refused.unwrap_err().to_string();
        assert!(line.contains("only the user"), "{line}");
        assert!(
            line.contains("fno mail ask w1 --answer allow_once|deny --approval tok"),
            "{line}"
        );

        let never = |_: &[String]| -> Result<String, DoorRefusal> { panic!("nothing to send") };
        assert!(send(None, Some("deny"), &never).is_err());
        assert!(send(held(), Some("allow_always"), &never).is_err());
        // A withdrawal carries no answer: it is refused, never closed.
        let withdrawn = send(held(), None, &never).unwrap_err().to_string();
        assert!(
            withdrawn.contains("fno mail ask w1 --answer"),
            "{withdrawn}"
        );
    }
}
