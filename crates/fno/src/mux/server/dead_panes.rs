use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const CAP: usize = 32;
const TAIL_LINES: usize = 20;

struct DeadPane {
    id: u64,
    exit: String,
    tail: String,
}

fn history() -> &'static Mutex<VecDeque<DeadPane>> {
    static HISTORY: OnceLock<Mutex<VecDeque<DeadPane>>> = OnceLock::new();
    HISTORY.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub(super) fn remember(id: u64, exit: Option<String>, output: &str) {
    let tail = output
        .lines()
        .rev()
        .take(TAIL_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    let tail = crate::mux::redact::redact_text(&tail);
    let char_count = tail.chars().count();
    let tail = if char_count > 512 {
        tail.chars().skip(char_count - 512).collect()
    } else {
        tail
    };
    let mut rows = history().lock().unwrap_or_else(|e| e.into_inner());
    rows.retain(|row| row.id != id);
    rows.push_back(DeadPane {
        id,
        exit: exit.unwrap_or_else(|| "exit status unavailable".into()),
        tail,
    });
    while rows.len() > CAP {
        rows.pop_front();
    }
}

pub(super) fn describe(id: u64) -> Option<String> {
    let rows = history().lock().unwrap_or_else(|e| e.into_inner());
    let row = rows.iter().find(|row| row.id == id)?;
    Some(if row.tail.is_empty() {
        format!(
            "no such pane: {id} (exited {}; no output captured)",
            row.exit
        )
    } else {
        format!(
            "no such pane: {id} (exited {}; last output: {})",
            row.exit, row.tail
        )
    })
}

pub(super) fn error(id: u64) -> crate::proto::ServerMsg {
    crate::proto::ServerMsg::Err {
        code: crate::proto::err_code::DEAD_PANE,
        msg: describe(id).unwrap_or_else(|| format!("no such pane: {id}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{describe, remember};

    #[test]
    fn dead_pane_error_keeps_exit_and_last_output() {
        let id = u64::MAX - 10;
        remember(id, Some("exit code 2".into()), "booting\nunknown flag");
        let detail = describe(id).unwrap();
        assert!(detail.contains("exit code 2"));
        assert!(detail.contains("unknown flag"));
    }
}
