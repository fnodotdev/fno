#!/usr/bin/env python3
"""Orchestrator-effect arms (Amendment 17): one harness, bare or under fno target.

Four Harbor adapters over the stock ClaudeCode and OpenCode agents. All four run
the same pre-run step, so both arms of a lane start from one tree: git is
installed when the image lacks it, and a workdir with no `.git` gets `git init`
plus one commit on branch `task`, with no remote. A workdir that already holds
`.git` is left as it is. /logs/agent/pre-run.txt records which path ran.

The fno arms also upload the pinned linux/amd64 fno release binaries and the
plugin tree that `setup-imac.sh` stages in the run workspace, and write
$FNO_HOME/config.toml with `worktree.policy = "never"`, so target works in the
task workdir instead of a worktree the grader never reads. Then:

  claude-code-fno  passes `--plugin-dir /opt/fno-plugin` and sends
                   `/fno:target <instruction>` as the prompt.
  opencode-fno     runs `fno config plugin install opencode` and passes
                   `--command fno:target`, so the instruction is the command's
                   argument.

The container has no GitHub remote, so a gated run ends on plan, inline review
and local probes, never on CI (D3716). `setup-imac.sh` copies this file into the
run workspace, where `launch.py` imports it through PYTHONPATH.
"""
import os
import shlex
from pathlib import Path

from harbor.agents.installed.claude_code import ClaudeCode
from harbor.agents.installed.opencode import OpenCode
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

FNO_HOME = "/tmp/fno-home"
PLUGIN_DIR = "/opt/fno-plugin"
PRE_RUN_LOG = "/logs/agent/pre-run.txt"
FNO_CONFIG = '[worktree]\npolicy = "never"\n'

GIT_INSTALL = (
    "command -v git >/dev/null 2>&1 && echo git=present || { "
    "(apt-get update -qq && apt-get install -y -qq git) >/dev/null 2>&1 || "
    "apk add --no-cache git >/dev/null 2>&1 || "
    "(dnf install -y -q git || yum install -y -q git) >/dev/null 2>&1; "
    "command -v git >/dev/null 2>&1 && echo git=installed || echo git=missing; }"
)
GIT_INIT = (
    "if [ -e .git ]; then echo tree=existing; "
    "elif ! command -v git >/dev/null 2>&1; then echo tree=no-git; "
    "else git init -q -b task && git config user.name eval && "
    "git config user.email eval@localhost && git add -A && "
    "git commit -q --allow-empty -m base && "
    "echo tree=init || echo tree=init-failed; fi"
)


def workspace() -> Path:
    return Path(os.environ.get("HARNESS_FIT_WS", Path.home() / "evals-workspace" / "harness-fit")).expanduser()


async def pre_run(agent, environment: BaseEnvironment) -> None:
    """The step both arms of a lane share. Its output lands in PRE_RUN_LOG."""
    got = await agent.exec_as_root(environment, command=GIT_INSTALL)
    tree = await agent.exec_as_agent(environment, command=GIT_INIT)
    lines = f"{(got.stdout or '').strip()}\n{(tree.stdout or '').strip()}\n"
    await agent.exec_as_agent(environment, command=f"mkdir -p /logs/agent && printf %s {shlex.quote(lines)} > {PRE_RUN_LOG}")


async def install_fno(agent, environment: BaseEnvironment) -> None:
    ws = workspace()
    bins = ws / "bin" / "linux-amd64-fno"
    plugin = ws / "fno-plugin.tar.gz"
    for need in (bins / "fno", bins / "fno-agent", plugin):
        if not need.is_file():
            raise FileNotFoundError(f"missing {need}; run setup-imac.sh")
    for b in sorted(p for p in bins.iterdir() if p.is_file() and p.name.startswith("fno")):
        await environment.upload_file(b, f"/usr/local/bin/{b.name}")
    await environment.upload_file(plugin, "/tmp/fno-plugin.tar.gz")
    await agent.exec_as_root(environment, command=(
        "chmod 755 /usr/local/bin/fno* && "
        f"mkdir -p {PLUGIN_DIR} && tar -xzf /tmp/fno-plugin.tar.gz -C {PLUGIN_DIR} && "
        f"chmod -R a+rX {PLUGIN_DIR} && rm -f /tmp/fno-plugin.tar.gz"))
    await agent.exec_as_agent(environment, command=(
        f"mkdir -p {FNO_HOME} && printf %s {shlex.quote(FNO_CONFIG)} > {FNO_HOME}/config.toml"))


class BareClaudeCode(ClaudeCode):
    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        await pre_run(self, environment)
        await super().run(instruction, environment, context)


class BareOpenCode(OpenCode):
    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        await pre_run(self, environment)
        await super().run(instruction, environment, context)


class FnoClaudeCode(ClaudeCode):
    async def install(self, environment: BaseEnvironment) -> None:
        await super().install(environment)
        await install_fno(self, environment)

    def build_cli_flags(self) -> str:
        return f"{super().build_cli_flags()} --plugin-dir {PLUGIN_DIR}".strip()

    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        await pre_run(self, environment)
        await super().run(f"/fno:target {instruction}", environment, context)


class FnoOpenCode(OpenCode):
    async def install(self, environment: BaseEnvironment) -> None:
        await super().install(environment)
        await install_fno(self, environment)
        await self.exec_as_agent(environment, command=(
            f"cd {PLUGIN_DIR} && FNO_HOME={FNO_HOME} fno config plugin install opencode "
            "> /logs/agent/fno-plugin-install.txt 2>&1"))

    def build_cli_flags(self) -> str:
        return f"{super().build_cli_flags()} --command fno:target".strip()

    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        await pre_run(self, environment)
        await super().run(instruction, environment, context)
