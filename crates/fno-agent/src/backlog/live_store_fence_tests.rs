use super::*;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("live-store-fence-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempRoot(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A worktree shape: `root/.git` is a FILE, and `exe` sits below `root`.
fn worktree_exe(root: &Path) -> PathBuf {
    std::fs::write(root.join(".git"), "gitdir: elsewhere").unwrap();
    let dir = root.join("target").join("debug");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("worker");
    std::fs::write(&exe, b"").unwrap();
    exe
}

/// A canonical checkout shape: `root/.git` is a DIRECTORY.
fn canonical_exe(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let dir = root.join("target").join("debug");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("worker");
    std::fs::write(&exe, b"").unwrap();
    exe
}

#[test]
fn worktree_exe_on_home_store_is_refused() {
    let root = TempRoot::new("worktree");
    let home = TempRoot::new("home");
    let exe = canonicalize_or_self(&worktree_exe(root.path()));
    let store = home.path().join(".fno").join("graph.db");
    std::fs::create_dir_all(home.path().join(".fno")).unwrap();
    let error = refusal(Some(&exe), Some(home.path()), &store).unwrap_err();
    assert!(error.contains("refusing to open the live store"));
    assert!(error.contains("graph.db"));
    assert!(error.contains(&root.path().to_string_lossy().as_ref()));
}

#[test]
fn canonical_checkout_on_home_store_is_allowed() {
    let root = TempRoot::new("canonical");
    let home = TempRoot::new("home2");
    let exe = canonicalize_or_self(&canonical_exe(root.path()));
    let store = home.path().join(".fno").join("graph.db");
    std::fs::create_dir_all(home.path().join(".fno")).unwrap();
    assert!(refusal(Some(&exe), Some(home.path()), &store).is_ok());
}

fn canonicalize_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// The fence must not block the sandbox feature's own stores: a sandbox
// root is disposable, while the live root beside it stays fenced.
#[test]
fn sandbox_store_is_openable_but_the_live_root_stays_fenced() {
    let root = TempRoot::new("fence-sandbox");
    let home = TempRoot::new("home3");
    let exe = canonicalize_or_self(&worktree_exe(root.path()));
    let sandbox = home
        .path()
        .join(".fno/state/sandboxes/demo/fno/db/graph.db");
    std::fs::create_dir_all(home.path().join(".fno/state/sandboxes/demo/fno/db")).unwrap();
    assert!(refusal(Some(&exe), Some(home.path()), &sandbox).is_ok());
    let live = home.path().join(".fno/db/graph.db");
    std::fs::create_dir_all(home.path().join(".fno/db")).unwrap();
    let error = refusal(Some(&exe), Some(home.path()), &live).unwrap_err();
    assert!(error.contains("refusing to open the live store"));
}
