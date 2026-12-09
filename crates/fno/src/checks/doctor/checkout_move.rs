//! `fno doctor migrate checkout <new-path> [--from <old>] [--apply]`: move the
//! canonical checkout folder and re-key the state the path names. The default
//! is a dry run that prints every step.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A refusal or failed step, printed as one line.
#[derive(Debug)]
struct MoveError(String);

impl std::fmt::Display for MoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for MoveError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for MoveError {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

const BACKUP_SUFFIX: &str = ".bak-checkout-move";

#[derive(Debug, PartialEq)]
enum Step {
    MoveFolder {
        from: PathBuf,
        to: PathBuf,
    },
    RepairWorktrees {
        repo: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Rewrite {
        file: PathBuf,
        pairs: Vec<(String, String)>,
    },
}

impl Step {
    fn describe(&self) -> String {
        match self {
            Step::MoveFolder { from, to } => {
                format!("move folder {} -> {}", from.display(), to.display())
            }
            Step::RepairWorktrees { repo } => {
                format!(
                    "git worktree repair for the linked worktrees of {}",
                    repo.display()
                )
            }
            Step::Rename { from, to } => format!("rename {} -> {}", from.display(), to.display()),
            Step::Rewrite { file, pairs } => format!(
                "rewrite path text in {} (backup {}{BACKUP_SUFFIX}): {}",
                file.display(),
                file.display(),
                pairs
                    .iter()
                    .map(|(a, b)| format!("{a} -> {b}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut new: Option<PathBuf> = None;
    let mut from: Option<PathBuf> = None;
    let mut apply = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--apply" => apply = true,
            "--from" => {
                i += 1;
                match args.get(i) {
                    Some(v) => from = Some(PathBuf::from(v)),
                    None => return usage("--from needs a path"),
                }
            }
            w if w.starts_with('-') => return usage(&format!("unknown flag {w}")),
            w if new.is_none() => new = Some(PathBuf::from(w)),
            w => return usage(&format!("unexpected argument {w}")),
        }
        i += 1;
    }
    let Some(new) = new else {
        return usage("the new checkout path is required");
    };
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("fno doctor migrate checkout: HOME is not set");
        return 2;
    };
    let old = match from.map(Ok).unwrap_or_else(canonical_checkout) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("fno doctor migrate checkout: {e}");
            return 2;
        }
    };
    let steps = match plan(&home, &old, &new) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("fno doctor migrate checkout: {e}");
            return 2;
        }
    };
    for step in &steps {
        println!(
            "{} {}",
            if apply { "apply:" } else { "plan:" },
            step.describe()
        );
        if apply {
            if let Err(e) = execute(step) {
                eprintln!("fno doctor migrate checkout: step failed: {e}");
                return 1;
            }
        }
    }
    if !apply {
        println!(
            "dry run: nothing changed. Re-run with --apply to perform the {} steps.",
            steps.len()
        );
    }
    0
}

fn usage(message: &str) -> i32 {
    eprintln!(
        "Usage: fno doctor migrate checkout <new-path> [--from <old-path>] [--apply]\n\nError: {message}"
    );
    2
}

/// The canonical checkout of the repo holding the cwd, whichever of its
/// worktrees the cwd sits in.
fn canonical_checkout() -> Result<PathBuf, MoveError> {
    let out = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .map_err(|e| format!("git did not run: {e}"))?;
    if !out.status.success() {
        return Err("not inside a git repository: pass --from <old-path>".into());
    }
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    common
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "git common dir has no parent".into())
}

fn plan(home: &Path, old: &Path, new: &Path) -> Result<Vec<Step>, MoveError> {
    let old = old
        .canonicalize()
        .map_err(|e| format!("{} does not resolve: {e}", old.display()))?;
    if !old.join(".git").is_dir() {
        return Err(format!(
            "{} is not a canonical checkout (no .git directory)",
            old.display()
        )
        .into());
    }
    if new.exists() {
        return Err(format!("{} already exists: refusing to overwrite", new.display()).into());
    }
    let new_name = new
        .file_name()
        .ok_or_else(|| format!("{} has no folder name", new.display()))?;
    let new_parent = new
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .map_err(|e| format!("the parent of {} does not resolve: {e}", new.display()))?;
    let new = new_parent.join(new_name);
    if new.starts_with(&old) {
        return Err("the new path sits inside the old checkout".into());
    }

    let mut steps = vec![
        Step::MoveFolder {
            from: old.clone(),
            to: new.clone(),
        },
        Step::RepairWorktrees { repo: new.clone() },
    ];

    let spaces = home.join(".fno").join("spaces");
    let old_space = spaces.join(slash_slug(&old));
    if old_space.exists() {
        steps.push(Step::Rename {
            from: old_space,
            to: spaces.join(slash_slug(&new)),
        });
    }

    let projects = home.join(".claude").join("projects");
    let old_slug = crate::ui::transcript_tail::claude_project_slug(&old);
    let new_slug = crate::ui::transcript_tail::claude_project_slug(&new);
    let worktree_prefix = format!("{old_slug}--claude-worktrees-");
    if let Ok(entries) = fs::read_dir(&projects) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| *n == old_slug || n.starts_with(&worktree_prefix))
            .collect();
        names.sort();
        for name in names {
            let renamed = format!("{new_slug}{}", &name[old_slug.len()..]);
            steps.push(Step::Rename {
                from: projects.join(&name),
                to: projects.join(renamed),
            });
        }
    }

    let mut pairs = vec![(old.display().to_string(), new.display().to_string())];
    if let Ok(rel) = old.strip_prefix(home) {
        if let Ok(new_rel) = new.strip_prefix(home) {
            pairs.push((
                format!("~/{}", rel.display()),
                format!("~/{}", new_rel.display()),
            ));
        }
    }
    for file in [
        home.join(".fno").join("config.toml"),
        home.join(".claude").join("settings.json"),
    ] {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        if pairs
            .iter()
            .any(|(from, _)| replace_path(&text, from, "") != text)
        {
            steps.push(Step::Rewrite {
                file,
                pairs: pairs.clone(),
            });
        }
    }
    for step in &steps {
        if let Step::Rename { to, .. } = step {
            if to.exists() {
                return Err(
                    format!("{} already exists: refusing to overwrite", to.display()).into(),
                );
            }
        }
    }
    Ok(steps)
}

fn slash_slug(path: &Path) -> String {
    path.to_string_lossy().replace('/', "-")
}

/// Replace `from` with `to` where the match ends a path component: a longer
/// sibling (`fno-demo` beside `fno`) is left alone.
fn replace_path(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let end = at + from.len();
        let continues = rest[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        out.push_str(&rest[..at]);
        out.push_str(if continues { from } else { to });
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn execute(step: &Step) -> Result<(), MoveError> {
    match step {
        Step::MoveFolder { from, to } | Step::Rename { from, to } => {
            if to.exists() {
                return Err(format!("{} already exists", to.display()).into());
            }
            fs::rename(from, to)
                .map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()).into())
        }
        Step::RepairWorktrees { repo } => {
            let admin = repo.join(".git").join("worktrees");
            let mut dirs: Vec<PathBuf> = Vec::new();
            if let Ok(entries) = fs::read_dir(&admin) {
                for entry in entries.flatten() {
                    let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else {
                        continue;
                    };
                    if let Some(dir) = Path::new(gitdir.trim()).parent() {
                        if dir.exists() {
                            dirs.push(dir.to_path_buf());
                        }
                    }
                }
            }
            if dirs.is_empty() {
                return Ok(());
            }
            let status = Command::new("git")
                .current_dir(repo)
                .args(["worktree", "repair"])
                .args(&dirs)
                .status()
                .map_err(|e| format!("git worktree repair did not run: {e}"))?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("git worktree repair exited {status}").into())
            }
        }
        Step::Rewrite { file, pairs } => {
            let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
            let mut backup = file.as_os_str().to_owned();
            backup.push(BACKUP_SUFFIX);
            fs::write(&backup, &text).map_err(|e| format!("backup of {}: {e}", file.display()))?;
            let mut out = text;
            for (from, to) in pairs {
                out = replace_path(&out, from, to);
            }
            fs::write(file, out).map_err(|e| format!("{}: {e}", file.display()).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn replace_path_skips_a_longer_sibling() {
        let text = "a=/c/fno b=/c/fno-demo c=/c/fno/x d=/c/fno\"";
        assert_eq!(
            replace_path(text, "/c/fno", "/c/new"),
            "a=/c/new b=/c/fno-demo c=/c/new/x d=/c/new\""
        );
    }

    #[test]
    fn plan_refuses_an_existing_destination() {
        let tmp = tempfile::TempDir::new().unwrap();
        let old = tmp.path().join("old");
        fs::create_dir_all(old.join(".git")).unwrap();
        let new = tmp.path().join("taken");
        fs::create_dir(&new).unwrap();
        let err = plan(tmp.path(), &old, &new).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn migration_on_a_temp_copy_rekeys_every_surface() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path().canonicalize().unwrap().join("home");
        let old = home.join("code/footnote/footnote");
        let new = home.join("code/fnodotdev/fno");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        git(&old, &["init", "-q", "-b", "main"]);
        git(&old, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let wt = home.join("wt");
        git(
            &old,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "w"],
        );

        let space = home.join(".fno/spaces").join(slash_slug(&old));
        fs::create_dir_all(space.join("worktrees")).unwrap();
        let slug = crate::ui::transcript_tail::claude_project_slug(&old);
        let projects = home.join(".claude/projects");
        for name in [
            slug.clone(),
            format!("{slug}--claude-worktrees-x"),
            format!("{slug}-demo"),
        ] {
            fs::create_dir_all(projects.join(name)).unwrap();
        }
        let config = home.join(".fno/config.toml");
        fs::write(
            &config,
            format!(
                "path = \"{}\"\nother = \"~/code/footnote/footnote\"\n",
                old.display()
            ),
        )
        .unwrap();

        let steps = plan(&home, &old, &new).unwrap();
        assert!(old.exists(), "planning moves nothing");
        for step in &steps {
            execute(step).unwrap();
        }

        assert!(!old.exists() && new.join(".git").is_dir());
        assert!(home
            .join(".fno/spaces")
            .join(slash_slug(&new))
            .join("worktrees")
            .is_dir());
        let new_slug = crate::ui::transcript_tail::claude_project_slug(&new);
        assert!(projects.join(&new_slug).is_dir());
        assert!(projects
            .join(format!("{new_slug}--claude-worktrees-x"))
            .is_dir());
        assert!(
            projects.join(format!("{slug}-demo")).is_dir(),
            "a sibling project stays put"
        );
        let text = fs::read_to_string(&config).unwrap();
        assert!(
            text.contains(&new.display().to_string()) && text.contains("~/code/fnodotdev/fno"),
            "{text}"
        );
        assert!(config
            .with_file_name(format!("config.toml{BACKUP_SUFFIX}"))
            .exists());
        let out = Command::new("git")
            .current_dir(&wt)
            .args(["status", "--short"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "the linked worktree resolves its repo after repair"
        );
    }
}
