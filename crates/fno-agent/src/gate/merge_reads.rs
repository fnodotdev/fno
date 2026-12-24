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

#[derive(Deserialize)]
struct File {
    filename: String,
    status: String,
    previous_filename: Option<String>,
    patch: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum FilesError {
    #[error("{0}")]
    Read(String),
    #[error("unreadable PR files: {0}")]
    Json(#[from] serde_json::Error),
}

pub(super) fn files(cwd: &std::path::Path, args: &[String]) -> Option<Result<String, FilesError>> {
    let (path, projection) = match args {
        [api, path, paginate, jq, projection]
            if api == "api" && paginate == "--paginate" && jq == "--jq" =>
        {
            (path, projection.as_str())
        }
        [api, paginate, slurp, path]
            if api == "api" && paginate == "--paginate" && slurp == "--slurp" =>
        {
            (path, "slurp")
        }
        _ => return None,
    };
    if !path.ends_with("/files") || !path.contains("/pulls/") {
        return None;
    }
    if !matches!(
        projection,
        ".[] | (.filename // empty), (.previous_filename // empty)"
            | ".[] | select(.patch != null) | {filename, patch}"
            | ".[] | {f: .filename, s: .status, p: (.patch // \"\")} | @json"
            | "slurp"
    ) {
        return None;
    }
    Some((|| {
        let mut pages = Vec::new();
        for page in 1.. {
            let path = super::pr_push::literalize(cwd, &format!("{path}?per_page=100&page={page}"));
            let body = super::gh_files_cache::preview_page(cwd, path.clone(), || {
                super::pr_push::gh_api("gh", cwd, &path, &[]).map_err(FilesError::Read)
            })?;
            let rows: Vec<File> = serde_json::from_str(&body)?;
            let last = rows.len() < 100;
            pages.push(rows);
            if last {
                break;
            }
        }
        project_files(&pages, projection).map_err(FilesError::Json)
    })())
}

fn project_files(pages: &[Vec<File>], projection: &str) -> serde_json::Result<String> {
    if projection == "slurp" {
        return serde_json::to_string(
            &pages
                .iter()
                .map(|page| {
                    page.iter()
                        .map(|file| {
                            json!({"filename": file.filename, "status": file.status,
                "previous_filename": file.previous_filename, "patch": file.patch})
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>(),
        );
    }
    let mut lines = Vec::new();
    for file in pages.iter().flatten() {
        match projection {
            ".[] | (.filename // empty), (.previous_filename // empty)" => {
                lines.push(file.filename.clone());
                lines.extend(file.previous_filename.iter().cloned());
            }
            ".[] | select(.patch != null) | {filename, patch}" => {
                if let Some(patch) = &file.patch {
                    lines.push(json!({"filename": file.filename, "patch": patch}).to_string());
                }
            }
            _ => lines.push(
                json!({"f": file.filename, "s": file.status,
                "p": file.patch.as_deref().unwrap_or("")})
                .to_string(),
            ),
        }
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
#[path = "merge_reads_tests.rs"]
mod tests;
