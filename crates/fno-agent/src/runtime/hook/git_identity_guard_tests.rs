use super::*;
use serde_json::json;

fn bash(cmd: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": cmd}})
}

#[test]
fn refuses_each_identity_override() {
    for cmd in [
        r#"git -c user.name="J.N. Choi" -c user.email=bb16@users.noreply.github.com commit -m x"#,
        "git -c user.email=a@b commit -m x",
        "git -cuser.email=a@b commit -m x",
        "git -c Author.Email=a@b commit -m x",
        "git -C sub -c committer.name=x commit -m x",
        "git --config-env=user.email=FAKE commit -m x",
        "git commit --author='X <a@b>' -m x",
        "git commit -m x --author=X",
        "GIT_AUTHOR_EMAIL=a@b git commit -m x",
        "GIT_COMMITTER_NAME=x git commit -m x",
        "export GIT_AUTHOR_NAME=x && git commit -m x",
        "env GIT_COMMITTER_EMAIL=a@b git commit -m x",
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=user.email GIT_CONFIG_VALUE_0=a@b git commit -m x",
        "sudo env GIT_AUTHOR_EMAIL=a@b git commit -m x",
        "bash -c 'git -c user.email=a@b commit -m x'",
        "echo ok\nGIT_AUTHOR_NAME=x git commit -m y",
    ] {
        assert!(judge(&bash(cmd)).is_some(), "should refuse: {cmd:?}");
    }
}

#[test]
fn allows_ordinary_git_and_lookalikes() {
    for cmd in [
        "git commit -m 'set user.email later'",
        "git -c core.editor=true commit",
        "git -c color.ui=always log",
        "git config user.email t@t",
        "git config --get user.email",
        "git log --author=bob",
        "git -C sub status",
        "echo GIT_AUTHOR_EMAIL=x",
        "GIT_DIR=x git status",
        "GIT_CONFIG_KEY_0=core.editor git commit",
        "GIT_AUTHOR_DATE=2026-01-01 git commit -m x",
        "echo 'unterminated GIT_AUTHOR_NAME=x",
    ] {
        assert!(judge(&bash(cmd)).is_none(), "should allow: {cmd:?}");
    }
}

#[test]
fn other_tools_and_blank_input_allow() {
    assert!(judge(&Value::Null).is_none());
    assert!(judge(
        &json!({"tool_name": "Read", "tool_input": {"command": "git -c user.email=a@b commit"}})
    )
    .is_none());
    assert!(judge(&bash("   ")).is_none());
}
