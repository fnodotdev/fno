use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct Labels {
    labels: Vec<Label>,
}

#[derive(Deserialize)]
struct Head {
    r#ref: String,
    sha: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Open,
    Closed,
}

#[derive(Deserialize)]
struct Pull {
    head: Head,
    state: State,
    merged: bool,
}

pub(super) fn labels(body: &str) -> serde_json::Result<Value> {
    let pull: Labels = serde_json::from_str(body)?;
    Ok(
        json!({"labels": pull.labels.into_iter().map(|label| json!({"name": label.name})).collect::<Vec<_>>()}),
    )
}

pub(super) fn head(body: &str) -> serde_json::Result<Value> {
    let pull: Pull = serde_json::from_str(body)?;
    if pull.head.r#ref.is_empty() || pull.head.sha.is_empty() {
        return Err(<serde_json::Error as serde::de::Error>::custom(
            "PR read carried no head ref",
        ));
    }
    let state = match (pull.state, pull.merged) {
        (State::Closed, true) => "MERGED",
        (State::Closed, false) => "CLOSED",
        (State::Open, false) => "OPEN",
        (State::Open, true) => {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "open PR marked merged",
            ))
        }
    };
    Ok(json!({"headRefName": pull.head.r#ref, "headRefOid": pull.head.sha, "state": state}))
}
