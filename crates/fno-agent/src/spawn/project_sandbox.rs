//! `fno config project sandbox`: one named sandbox holds its own fno state
//! root, mux dir, claude config dir and codex home, so a demo or a
//! fresh-install test logs in once, wipes fno state between runs, and never
//! sees or touches the live fleet. The full contract lives in
//! docs/architecture/fno-project-environments.md ("Sandbox: both layers").
//!
//! Route: a sandbox `HOME` (route 1). Every HOME-rooted reader is sandboxed
//! by construction. Two create-time links keep the real-home tools working:
//! `home/Library/Keychains` (macOS resolves the default keychain through
//! `$HOME/Library/Keychains`; without the link no login is reachable) and
//! `home/.ssh`. The env table carries the tool roots (`GIT_CONFIG_GLOBAL`,
//! `GH_CONFIG_DIR`, `CARGO_HOME`, `RUSTUP_HOME`) and unsets every inherited
//! `ANTHROPIC_*` key next to the identity keys: a parent
//! `ANTHROPIC_AUTH_TOKEN` reads `loggedIn: true` in a scratch config dir.

use std::io::IsTerminal;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where sandbox roots live (`~` expands against `$HOME`). Under the
/// baseline-named `state/` folder: the state-root row gate is shrink-only
/// and refuses a new top-level folder.
const SANDBOXES_ROOT: &str = "~/.fno/state/sandboxes";

/// One stored sandbox. `root` is canonicalized once at create so the claude
/// Keychain hash (sha256 over the config dir path string) never drifts.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct Manifest {
    pub name: String,
    pub root: PathBuf,
    pub created_at: String,
    pub layout_version: i64,
    /// The invoking HOME at create; the tool carries point here so they
    /// survive being read from inside the sandbox shell.
    pub real_home: PathBuf,
}

fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(rest),
            None => PathBuf::from(path),
        },
        None => PathBuf::from(path),
    }
}

fn sandboxes_root() -> PathBuf {
    expand_tilde(SANDBOXES_ROOT)
}

pub(crate) fn root_for(name: &str) -> PathBuf {
    sandboxes_root().join(name)
}

/// Sandbox names are one path segment of a stored root: lowercase
/// alphanumeric lead, then alphanumerics or dashes, at most 32 chars.
pub(crate) fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub(crate) fn read_manifest(root: &Path) -> Option<Manifest> {
    let body = std::fs::read_to_string(root.join("sandbox.toml")).ok()?;
    toml::from_str::<Manifest>(&body).ok()
}

fn write_manifest(manifest: &Manifest) -> std::io::Result<()> {
    let mut doc = toml_edit::DocumentMut::new();
    doc.insert("name", toml_edit::value(manifest.name.as_str()));
    doc.insert(
        "root",
        toml_edit::value(manifest.root.to_string_lossy().as_ref()),
    );
    doc.insert("created_at", toml_edit::value(manifest.created_at.as_str()));
    doc.insert("layout_version", toml_edit::value(manifest.layout_version));
    doc.insert(
        "real_home",
        toml_edit::value(manifest.real_home.to_string_lossy().as_ref()),
    );
    std::fs::write(manifest.root.join("sandbox.toml"), doc.to_string())
}

/// The sandbox env table: (sets, unsets). One function serves `shell`, `env`
/// and `status`, so a shell and its printed env can never disagree. The
/// unsets enumerate the caller's own `ANTHROPIC_*` keys at call time: the
/// family is open-ended (new exporter keys appear every few versions), and a
/// parent token here reads as a live login in a scratch config dir.
pub(crate) fn env_table(manifest: &Manifest) -> (Vec<(String, String)>, Vec<String>) {
    let root = &manifest.root;
    let home = root.join("home");
    let real = &manifest.real_home;
    let carry = |sub: &str| {
        let path = real.join(sub);
        path.exists()
            .then(|| (sub_carrier(sub), path.to_string_lossy().into_owned()))
    };
    let mut sets = vec![
        (
            "FNO_CONFIG".to_string(),
            root.join("fno/config.toml").to_string_lossy().into_owned(),
        ),
        (
            "FNO_MUX_DIR".to_string(),
            root.join("fno/mux").to_string_lossy().into_owned(),
        ),
        (
            "FNO_AGENT_HOME".to_string(),
            root.join("agents").to_string_lossy().into_owned(),
        ),
        (
            "FNO_CLAIMS_ROOT".to_string(),
            root.join("claims").to_string_lossy().into_owned(),
        ),
        (
            "FNO_SPACES_DIR".to_string(),
            root.join("fno/spaces").to_string_lossy().into_owned(),
        ),
        (
            "CLAUDE_CONFIG_DIR".to_string(),
            home.join(".claude").to_string_lossy().into_owned(),
        ),
        (
            "CODEX_HOME".to_string(),
            home.join(".codex").to_string_lossy().into_owned(),
        ),
        ("FNO_SANDBOX".to_string(), manifest.name.clone()),
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
    ];
    for sub in [".gitconfig", ".config/gh", ".cargo", ".rustup"] {
        if let Some((carrier, path)) = carry(sub) {
            sets.push((carrier.to_string(), path));
        }
    }
    for key in ["USER", "LOGNAME"] {
        if let Ok(value) = std::env::var(key) {
            sets.push((key.to_string(), value));
        }
    }
    sets.sort();
    sets.dedup();
    let mut unsets: Vec<String> = UNSET_KEYS.iter().map(|key| key.to_string()).collect();
    let inherited = std::env::vars()
        .map(|(key, _)| key)
        .filter(|key| key.starts_with("ANTHROPIC_"));
    unsets.extend(inherited);
    unsets.sort();
    unsets.dedup();
    (sets, unsets)
}

/// The identity keys `scripts/ops/mux-demo-snapshot.sh` unsets, plus the
/// owner-pid family, the auth-scoped keychain override, the OAuth token, and
/// the roster override. An inherited one stamps the live session into the
/// sandbox store or points the sandbox at the live login.
const UNSET_KEYS: [&str; 30] = [
    "FNO_SERVER",
    "FNO_SESSION",
    "FNO_PANE",
    "FNO_OWNER_PID",
    "FNO_OWNER_BIRTH",
    "FNO_OWNER_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_SESSION_ID",
    "CLAUDECODE",
    "CLAUDECODE_SESSION_ID",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_COMPANION_SESSION_ID",
    "CODEX_COMPANION_TRANSCRIPT_PATH",
    "GEMINI_SESSION_ID",
    "OPENCODE_SESSION_ID",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_AGENT",
    "HERMES_SESSION_ID",
    "TARGET_SESSION_ID",
    "FNO_HARNESS_NAME",
    "FNO_HARNESS_SESSION_ID",
    "REX_SERVER",
    "REX_SESSION",
    "REX_BLOCK",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_DIR_OVERRIDE",
];

fn sub_carrier(sub: &str) -> &'static str {
    match sub {
        ".gitconfig" => "GIT_CONFIG_GLOBAL",
        ".config/gh" => "GH_CONFIG_DIR",
        ".cargo" => "CARGO_HOME",
        ".rustup" => "RUSTUP_HOME",
        _ => "",
    }
}

/// Entry for the `fno config project sandbox <action>` surface.
pub fn run(args: &[String]) -> i32 {
    match args.split_first() {
        Some((action, rest)) if action == "create" => cmd_create(rest),
        Some((action, rest)) if action == "shell" => cmd_shell(rest),
        Some((action, rest)) if action == "env" => cmd_env(rest),
        Some((action, rest)) if action == "status" => cmd_status(rest),
        Some((action, rest)) if action == "reset" => cmd_reset(rest),
        Some((action, rest)) if action == "rm" => cmd_rm(rest),
        Some((action, rest)) if action == "list" => cmd_list(rest),
        _ => usage(),
    }
}

fn usage() -> i32 {
    eprintln!("usage: fno config project sandbox <create|shell|env|status|reset|rm|list> [<name>] (create takes --recipe first-fleet)");
    2
}

const RECIPE_FIRST_FLEET: &str = "first-fleet";

/// `create`'s argv: the one name plus an optional `--recipe <name>`. Prints
/// its own refusal and answers `None` on a malformed argv or unknown recipe.
fn parse_create(args: &[String]) -> Option<(String, Option<String>)> {
    let mut rest = Vec::new();
    let mut recipe = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--recipe" {
            let Some(value) = it.next() else {
                eprintln!(
                    "fno config project sandbox: --recipe needs a name ({RECIPE_FIRST_FLEET})"
                );
                return None;
            };
            recipe = Some(value.clone());
        } else {
            rest.push(arg.clone());
        }
    }
    if let Some(r) = recipe.as_deref().filter(|r| *r != RECIPE_FIRST_FLEET) {
        eprintln!("fno config project sandbox: unknown recipe '{r}' (known: {RECIPE_FIRST_FLEET})");
        return None;
    }
    let (Some(name), _) = parse_name_flags(&rest)? else {
        return None;
    };
    Some((name, recipe))
}

/// The commands the first-fleet recipe runs, in order, from the demo repo
/// under the sandbox env. Every spawn goes through `fno agent spawn` on the
/// default thread lane: a headless one-shot keeps no registry row and blocks
/// until the agent stops, so the mail step could never reach the worker.
fn first_fleet_steps() -> Vec<Vec<String>> {
    let step = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    vec![
        step(&["git", "init", "-q"]),
        step(&[
            "git",
            "-c",
            "user.name=fno",
            "-c",
            "user.email=fno@localhost",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "demo repo",
        ]),
        step(&[
            "fno",
            "backlog",
            "idea",
            "Add a greeting to the demo README",
            "--audience",
            "internal",
            "--why",
            "first-fleet recipe",
            "--done-means",
            "README.md greets the reader",
            "--source-kind",
            "operator_request",
        ]),
        step(&[
            "fno",
            "agent",
            "spawn",
            "lead",
            "You lead the demo repo. Watch the board and the mail, then stop.",
        ]),
        step(&[
            "fno",
            "agent",
            "spawn",
            "worker",
            "You work the demo repo. Read your mail, then stop.",
        ]),
        step(&[
            "fno",
            "agent",
            "mail",
            "send",
            "worker",
            "Claim the greeting node on the board.",
            "--from-name",
            "lead",
        ]),
    ]
}

/// One recipe step's verdict. The mail step retries: a freshly spawned
/// worker registers its mailbox a moment after `spawn` returns.
fn step_succeeds(cmd: &mut Command, retry: bool) -> bool {
    let attempts = if retry { 5 } else { 1 };
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        if cmd.status().map(|s| s.success()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// Run the recipe inside the sandbox, then print the three reads a stranger
/// looks at and the teardown. A failed step stops the run and names itself;
/// the sandbox stays so the failure can be read.
fn run_first_fleet(manifest: &Manifest) -> i32 {
    let demo = manifest.root.join("demo");
    if let Err(error) = std::fs::create_dir_all(&demo) {
        eprintln!("fno config project sandbox create: {error}");
        return 1;
    }
    for words in first_fleet_steps() {
        let Some((program, rest)) = words.split_first() else {
            continue;
        };
        let mut cmd = Command::new(program);
        cmd.args(rest).current_dir(&demo);
        apply_env(&mut cmd, manifest);
        if !step_succeeds(&mut cmd, words.get(2).is_some_and(|w| w == "mail")) {
            eprintln!(
                "recipe {RECIPE_FIRST_FLEET}: step failed: {}",
                words.join(" ")
            );
            return 1;
        }
    }
    println!("recipe {RECIPE_FIRST_FLEET}: one lead, one worker, one node, one mail");
    println!(
        "  read in the sandbox: fno config project sandbox shell {}",
        manifest.name
    );
    println!("    mail        fno agent mail unread worker");
    println!("    board       fno backlog list");
    println!("    provenance  fno agent session list");
    println!(
        "  teardown      fno config project sandbox rm {}",
        manifest.name
    );
    0
}

fn cmd_create(args: &[String]) -> i32 {
    let Some((name, recipe)) = parse_create(args) else {
        return usage();
    };
    let Some(real_home_os) = std::env::var_os("HOME") else {
        eprintln!("refusing: HOME is unset, so no sandbox root can be placed");
        return 2;
    };
    let real_home =
        std::fs::canonicalize(&real_home_os).unwrap_or_else(|_| PathBuf::from(&real_home_os));
    let keychains = real_home.join("Library/Keychains");
    if !keychains.is_dir() {
        eprintln!(
            "refusing: {} is missing. The sandbox login needs the real keychain dir.",
            keychains.display()
        );
        return 2;
    }
    if !valid_name(&name) {
        eprintln!(
            "refusing: '{name}' is not a sandbox name (lowercase letters, digits and dashes, at most 32 chars)"
        );
        return 2;
    }
    let root = root_for(&name);
    if root.exists() {
        eprintln!(
            "refusing: {} already holds a sandbox. rm it first or pick another name.",
            root.display()
        );
        return 2;
    }
    let home = root.join("home");
    for dir in [
        "fno",
        "agents",
        "claims/.fno/claims",
        "home/.claude",
        "home/.codex",
        "home/Library",
    ] {
        if let Err(error) = std::fs::create_dir_all(root.join(dir)) {
            eprintln!("fno config project sandbox create: {error}");
            return 1;
        }
    }
    if let Err(error) = write_fresh_config(&root) {
        eprintln!("fno config project sandbox create: {error}");
        return 1;
    }
    if std::fs::write(
        home.join(".codex/config.toml"),
        "cli_auth_credentials_store = \"file\"\n",
    )
    .is_err()
    {
        eprintln!("fno config project sandbox create: could not write the codex pin");
        return 1;
    }
    use std::os::unix::fs::symlink;
    if symlink(&keychains, home.join("Library/Keychains")).is_err() {
        eprintln!("fno config project sandbox create: could not link the keychain dir");
        return 1;
    }
    let ssh = real_home.join(".ssh");
    if ssh.is_dir() && symlink(&ssh, home.join(".ssh")).is_err() {
        eprintln!("fno config project sandbox create: could not link the ssh dir");
        return 1;
    }
    let stored_root = std::fs::canonicalize(&root).unwrap_or(root.clone());
    let manifest = Manifest {
        name,
        root: stored_root,
        created_at: chrono::Utc::now().to_rfc3339(),
        layout_version: 1,
        real_home,
    };
    if let Err(error) = write_manifest(&manifest) {
        eprintln!("fno config project sandbox create: {error}");
        return 1;
    }
    if std::io::stdin().is_terminal() {
        run_login_if_needed(&manifest);
    }
    println!("sandbox {}: created", manifest.name);
    println!("  root {}", manifest.root.display());
    println!("  env    fno config project sandbox env {}", manifest.name);
    if let Ok(item) = crate::claude_vault::scoped_service(&claude_dir_of(&manifest)) {
        println!("  keychain item {item} (written on first login)");
    }
    if recipe.is_some() {
        return run_first_fleet(&manifest);
    }
    0
}

/// The fresh empty state config both create and reset lay down.
fn write_fresh_config(root: &Path) -> std::io::Result<()> {
    let state_dir = root.join("fno");
    std::fs::write(
        root.join("fno/config.toml"),
        format!(
            "schema_version = 1\nstate_dir = '{}'\n",
            state_dir.display()
        ),
    )
}

/// One login per harness, only for what is missing, under the sandbox env.
/// Runs from create on a TTY: the person signs in once and types no command.
fn run_login_if_needed(manifest: &Manifest) {
    let claude_missing = crate::claude_vault::scoped_service(&claude_dir_of(manifest))
        .map(|item| !keychain_item_exists(&item))
        .unwrap_or(true);
    if claude_missing {
        let mut cmd = Command::new("claude");
        cmd.arg("auth").arg("login");
        apply_env(&mut cmd, manifest);
        let _ = cmd.status();
    }
    if !codex_login_pinned(&manifest.root.join("home/.codex")) {
        let mut cmd = Command::new("codex");
        cmd.arg("login");
        apply_env(&mut cmd, manifest);
        let _ = cmd.status();
    }
}

fn cmd_reset(args: &[String]) -> i32 {
    let Some((Some(name), _)) = parse_name_flags(args) else {
        return usage();
    };
    let Ok(manifest) = load_manifest(&name) else {
        return 2;
    };
    // Refuse while a sandbox session is live, and name it.
    let live = processes_with_root(&manifest.root);
    if !live.is_empty() {
        let pids = live
            .iter()
            .map(|pid| pid.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("refusing: live sandbox process(es) {pids} - stop them first");
        return 2;
    }
    stop_sandbox_processes(&manifest);
    for dir in ["fno", "agents", "claims"] {
        match std::fs::remove_dir_all(manifest.root.join(dir)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("fno config project sandbox reset: {error}");
                return 1;
            }
        }
        if let Err(error) = std::fs::create_dir_all(manifest.root.join(dir)) {
            eprintln!("fno config project sandbox reset: {error}");
            return 1;
        }
    }
    if let Err(error) = write_fresh_config(&manifest.root) {
        eprintln!("fno config project sandbox reset: {error}");
        return 1;
    }
    if let Err(error) = std::fs::create_dir_all(manifest.root.join("claims/.fno/claims")) {
        eprintln!("fno config project sandbox reset: {error}");
        return 1;
    }
    println!("sandbox {}: reset (harness homes untouched)", manifest.name);
    0
}

/// One optional positional name plus boolean flags.
/// One optional positional name plus boolean flags. Prints its own refusal
/// and answers `None` on a malformed argv; callers answer with their exit.
fn parse_name_flags(args: &[String]) -> Option<(Option<String>, bool)> {
    let mut name: Option<String> = None;
    let mut json = false;
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            eprintln!("fno config project sandbox: unknown flag {arg}");
            return None;
        } else if name.is_none() {
            name = Some(arg.clone());
        } else {
            eprintln!("fno config project sandbox: unexpected argument {arg}");
            return None;
        }
    }
    Some((name, json))
}

fn load_manifest(name: &str) -> Result<Manifest, i32> {
    let root = root_for(name);
    match read_manifest(&root) {
        Some(manifest) => Ok(manifest),
        None => {
            eprintln!(
                "fno config project sandbox: no stored sandbox at {} (create it first)",
                root.display()
            );
            Err(2)
        }
    }
}

/// Apply the table to a spawned command. The `ANTHROPIC_*` family is
/// removed from the parent env explicitly: the unsets list was computed for
/// a possibly different caller env.
fn apply_env(cmd: &mut Command, manifest: &Manifest) {
    let (sets, unsets) = env_table(manifest);
    for (key, value) in sets {
        cmd.env(key, value);
    }
    for key in unsets {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars().filter(|(key, _)| key.starts_with("ANTHROPIC_")) {
        cmd.env_remove(key);
    }
}

fn cmd_shell(args: &[String]) -> i32 {
    let Some((Some(name), _)) = parse_name_flags(args) else {
        return usage();
    };
    let Ok(manifest) = load_manifest(&name) else {
        return 2;
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let mut cmd = Command::new(&shell);
    cmd.arg("-l");
    apply_env(&mut cmd, &manifest);
    let error = cmd.exec();
    eprintln!("fno config project sandbox shell: exec {shell} failed: {error}");
    2
}

/// Shell-quote one value for an `export` line.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn cmd_env(args: &[String]) -> i32 {
    let Some((Some(name), json)) = parse_name_flags(args) else {
        return usage();
    };
    let Ok(manifest) = load_manifest(&name) else {
        return 2;
    };
    let (sets, unsets) = env_table(&manifest);
    if json {
        let mut set = serde_json::Map::new();
        for (key, value) in &sets {
            set.insert(key.clone(), serde_json::Value::String(value.clone()));
        }
        let out = serde_json::json!({
            "name": manifest.name,
            "root": manifest.root.display().to_string(),
            "set": set,
            "unset": unsets,
        });
        println!("{out}");
        return 0;
    }
    for (key, value) in &sets {
        println!("export {}={}", key, shell_quote(value));
    }
    for key in &unsets {
        println!("unset {key}");
    }
    0
}

/// The claude config dir of a stored sandbox.
fn claude_dir_of(manifest: &Manifest) -> PathBuf {
    manifest.root.join("home/.claude")
}

/// The 8-hex daemon-dir suffix claude derives from the config dir path (the
/// same sha256[..8] the scoped Keychain item name uses). Reuses
/// `claude_vault::scoped_service` so fno adds no second hash.
fn daemon_hash(manifest: &Manifest) -> Option<String> {
    crate::claude_vault::scoped_service(&claude_dir_of(manifest))
        .ok()
        .and_then(|service| service.rsplit('-').next().map(str::to_string))
}

fn daemon_dir_of(manifest: &Manifest) -> Option<PathBuf> {
    let hash = daemon_hash(manifest)?;
    Some(
        std::env::temp_dir()
            .join(format!("cc-daemon-{}", unsafe { libc::geteuid() }))
            .join(hash),
    )
}

/// Cheap presence checks for `list`: the scoped Keychain item and the codex
/// auth file. The live probe stays in `status`, where one sandbox at a time
/// pays the ~5s.
fn keychain_item_exists(service: &str) -> bool {
    let mut cmd = Command::new("security");
    cmd.args(["find-generic-password", "-s", service]);
    crate::bounded_cmd::output_with_timeout_result(cmd, 5)
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn codex_login_pinned(codex_home: &Path) -> bool {
    codex_home.join("auth.json").is_file()
}

/// Live processes tied to `root`: argv carries it (`pgrep -f`), or only the
/// environment does (a daemon the sandbox env launched with a bare argv).
fn processes_with_root(root: &Path) -> Vec<u32> {
    let needle = root.to_string_lossy();
    let mut cmd = Command::new("pgrep");
    cmd.arg("-f").arg(needle.as_ref());
    let mut pids = pids_of(cmd);
    let me = std::process::id();
    for pid in crate::proc_table::process_table()
        .0
        .into_iter()
        .map(|row| row.pid)
    {
        if pid != me
            && !pids.contains(&pid)
            && crate::runtime::process_owner::environment_contains(pid, needle.as_bytes())
        {
            pids.push(pid);
        }
    }
    pids
}

fn pids_of(cmd: Command) -> Vec<u32> {
    crate::bounded_cmd::output_with_timeout_result(cmd, 5)
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn codex_login_status(codex_home: &Path) -> &'static str {
    let mut cmd = Command::new("codex");
    cmd.args(["login", "status"]).env("CODEX_HOME", codex_home);
    for name in crate::accounts::store::CODEX_AUTH_ENV_VARS {
        cmd.env_remove(name);
    }
    match crate::bounded_cmd::output_with_timeout_result(cmd, 10) {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            classify_codex_login(&text, out.status.success())
        }
        Err(_) => "unknown",
    }
}

/// `codex login status` prints its verdict to stderr, so both streams count.
fn classify_codex_login(text: &str, success: bool) -> &'static str {
    if text.contains("Not logged in") {
        "logged_out"
    } else if success {
        "logged_in"
    } else {
        "unknown"
    }
}

fn cmd_status(args: &[String]) -> i32 {
    let Some((Some(name), json)) = parse_name_flags(args) else {
        return usage();
    };
    let Ok(manifest) = load_manifest(&name) else {
        return 2;
    };
    let claude = match crate::claude_login::probe_config_dir(&claude_dir_of(&manifest)) {
        crate::claude_login::Login::LoggedIn => "logged_in",
        crate::claude_login::Login::LoggedOut(_) => "logged_out",
        crate::claude_login::Login::Unknown(_) => "unknown",
    };
    let codex = codex_login_status(&manifest.root.join("home/.codex"));
    let daemon_dir = daemon_dir_of(&manifest);
    let daemon = daemon_dir
        .as_ref()
        .map(|dir| {
            if dir.is_dir() {
                processes_with_root(dir).len()
            } else {
                0
            }
        })
        .unwrap_or(0);
    let mux_dir = manifest.root.join("fno/mux");
    let sockets = std::fs::read_dir(&mux_dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "sock"))
                .count()
        })
        .unwrap_or(0);
    let live = processes_with_root(&manifest.root).len();
    if json {
        let out = serde_json::json!({
            "name": manifest.name,
            "root": manifest.root.display().to_string(),
            "claude": claude,
            "codex": codex,
            "daemon_pids": daemon,
            "mux_sockets": sockets,
            "live_processes": live,
        });
        println!("{out}");
        return 0;
    }
    println!("name: {}", manifest.name);
    println!("root: {}", manifest.root.display());
    println!("claude: {claude}");
    println!("codex: {codex}");
    println!(
        "claude daemon dir: {} ({daemon} live)",
        daemon_dir.map_or_else(|| "unresolvable".to_string(), |d| d.display().to_string())
    );
    println!("mux sockets: {sockets}");
    println!("live processes: {live}");
    0
}

/// Stop the sandbox's own processes: the claude supervisor (scoped by the
/// config dir, per the measured `daemon stop` semantics) and the mux server
/// under the sandbox env. The live fleet's supervisor is never addressed:
/// every stop command runs with the sandbox env applied, so claude resolves
/// the sandbox daemon dir.
fn stop_sandbox_processes(manifest: &Manifest) {
    if daemon_dir_of(manifest).is_some_and(|dir| dir.is_dir()) {
        let mut cmd = Command::new("claude");
        cmd.args(["daemon", "stop", "--any"]);
        apply_env(&mut cmd, manifest);
        let _ = crate::bounded_cmd::output_with_timeout_result(cmd, 15);
    }
    let mut cmd = Command::new("fno");
    cmd.args(["mux", "kill-server"]);
    apply_env(&mut cmd, manifest);
    let _ = crate::bounded_cmd::output_with_timeout_result(cmd, 15);
}

fn cmd_rm(args: &[String]) -> i32 {
    let Some((Some(name), _)) = parse_name_flags(args) else {
        return usage();
    };
    let Ok(manifest) = load_manifest(&name) else {
        return 2;
    };
    stop_sandbox_processes(&manifest);
    if let Ok(item) = crate::claude_vault::scoped_service(&claude_dir_of(&manifest)) {
        let mut cmd = Command::new("security");
        cmd.args(["delete-generic-password", "-s", &item]);
        let _ = crate::bounded_cmd::output_with_timeout_result(cmd, 5);
    }
    if let Err(error) = std::fs::remove_dir_all(&manifest.root) {
        eprintln!(
            "fno config project sandbox rm: could not remove {}: {error}",
            manifest.root.display()
        );
        return 1;
    }
    println!("removed {}", manifest.root.display());
    0
}

fn cmd_list(args: &[String]) -> i32 {
    let Some((None, json)) = parse_name_flags(args) else {
        return usage();
    };
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(sandboxes_root()) {
        for entry in entries.flatten() {
            let Some(manifest) = read_manifest(&entry.path()) else {
                continue;
            };
            let claude = crate::claude_vault::scoped_service(&claude_dir_of(&manifest))
                .map(|service| keychain_item_exists(&service))
                .unwrap_or(false);
            let row = serde_json::json!({
                "name": manifest.name,
                "root": manifest.root.display().to_string(),
                "claude": claude,
                "codex": codex_login_pinned(&manifest.root.join("home/.codex")),
                "live": processes_with_root(&manifest.root).len(),
            });
            rows.push(row);
        }
    }
    if json {
        println!("{}", serde_json::Value::Array(rows));
        return 0;
    }
    for row in &rows {
        println!(
            "{}  claude={} codex={} live={}  {}",
            row["name"].as_str().unwrap_or("?"),
            row["claude"]
                .as_bool()
                .map_or("?", |b| if b { "yes" } else { "no" }),
            row["codex"]
                .as_bool()
                .map_or("?", |b| if b { "yes" } else { "no" }),
            row["live"].as_u64().unwrap_or(0),
            row["root"].as_str().unwrap_or("?"),
        );
    }
    0
}

#[cfg(test)]
#[path = "project_sandbox_tests.rs"]
mod tests;
