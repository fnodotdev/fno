# System Architecture

This document describes the internal architecture of the **footnote** Claude Code plugin. The plugin runs coding agents as one team: one backlog they all work from, and a chat where they message each other and you. It works across harnesses and machines.

---

## Table of Contents

1. [High-Level Overview](#high-level-overview)
2. [Component Relationship Diagram](#component-relationship-diagram)
3. [Data Flow - Feature Lifecycle](#data-flow---feature-lifecycle)
4. [Service Dependency Graph](#service-dependency-graph)
5. [Execution Model](#execution-model)
6. [State Management](#state-management)
7. [Plugin Loading Mechanism](#plugin-loading-mechanism)
8. [Skill Resolution Chain](#skill-resolution-chain)
9. [Hook Event System](#hook-event-system)
10. [Multi-CLI Adapter Pattern](#multi-cli-adapter-pattern)
11. [Wave Orchestration Engine](#wave-orchestration-engine)
12. [Cross-Project Worktree Architecture](#cross-project-worktree-architecture)
13. [Context Forking](#context-forking)

---

## High-Level Overview

footnote is structured as a layered plugin with six architectural layers:

| Layer | Count | Purpose |
|-------|-------|---------|
| Skills | 26 | Markdown files with YAML frontmatter defining capabilities |
| Agents | 12 | Subagent definitions spawned by skills for isolated work |
| Hooks | 8 scripts + 3 configs | Event interceptors for lifecycle control |
| Commands | 6 | Slash command entry points mapping to skills |
| Scripts | 40+ | Shell/Python utilities for validation, orchestration, metrics |
| Runtime | 2 YAML | Provider capabilities and target adapters per CLI |

---

## Component Relationship Diagram

```mermaid
graph TB
    subgraph "Entry Points"
        CMD["/target, /blueprint, /execute, /execute waves, /fix investigate, /fix, /review, /think, /think what-if"]
    end

    subgraph "Skills Layer (24 skills)"
        direction TB
        WF["Workflow Skills<br/>target, plan, execute, operator"]
        DS["Design Skills<br/>think, what-if, audit"]
        EX["Execution Skills<br/>tdd, fix, debug"]
        RV["Review Skills<br/>review, create-pr,<br/>check-pr"]
        UT["Utility Skills<br/>setup, ship-docs,<br/>git-worktrees"]
    end

    subgraph "Agents Layer (12 agents)"
        direction TB
        EXEC["Executors<br/>archer"]
        REV["Reviewers<br/>code-reviewer,<br/>silent-failure-hunter,<br/>integration-test-analyzer,<br/>type-design-analyzer,<br/>ux-flow-tester,<br/>multi-device-checker"]
        VER["Verifiers<br/>goal-verifier, verifier"]
        SPEC["Specialists<br/>tournament-debugger"]
    end

    subgraph "Hooks Layer"
        STOP["Stop Hooks<br/>target-stop-hook.sh"]
        SESS["Session Hooks<br/>session-start.sh<br/>inject-project-vision.sh"]
        TOOL["Tool Hooks<br/>hook-front.sh PostToolUse"]
        HELP["Helpers<br/>init-target-state.sh<br/>init-session-state.sh<br/>enforce-fork-context.sh"]
    end

    subgraph "Scripts Layer"
        VAL["Validation<br/>validate-plan.sh<br/>validate-test-first.sh<br/>scan-antipatterns.sh"]
        ORC["Orchestration<br/>fno agent internal target wave<br/>run-target-loop.sh"]
        MET["Metrics<br/>register-task.py"]
    end

    CMD --> WF
    CMD --> DS
    CMD --> EX
    CMD --> RV
    CMD --> UT

    WF --> EXEC
    WF --> VER
    RV --> REV
    EX --> EXEC
    DS -.-> VAL

    WF --> ORC
    WF --> STOP
    SESS --> FEE
    STOP --> HELP

    EXEC --> VAL
```

---

## Data Flow - Feature Lifecycle

How a feature flows from idea through the target pipeline to shipped PR:

```mermaid
sequenceDiagram
    participant U as User
    participant R as /target
    participant P as /blueprint
    participant O as /execute waves or /execute
    participant A as Agents (target/archer)
    participant CR as /review
    participant GV as goal-verifier
    participant PR as /fno:ship pr create
    participant SH as Stop Hook

    U->>R: "build auth feature"
    R->>R: Write the session manifest<br/>(inputs only, no status)

    Note over R: Phase 1 - Plan (idea input only)
    R->>P: Create implementation plan
    P-->>R: One Markdown plan file

    Note over R: Phase 2 - Execute
    R->>O: Execute plan waves
    O->>A: Dispatch tasks to agents
    A-->>O: RESULT: SUCCESS + commit hash
    O-->>R: All waves complete

    Note over R: Phase 3 - Review
    R->>CR: Run one reviewer inline
    CR-->>R: Findings + a verdict for this commit

    Note over R: Phase 4 - Verify
    R->>GV: Independent goal verification
    GV-->>R: 3-level verification results

    Note over R: Phase 5 - Ship
    R->>PR: Create PR (Haiku fork)
    PR-->>R: PR URL

    R->>SH: <promise>MISSION COMPLETE</promise>

    Note over SH: The stop hook reads the PR,<br/>CI, review and plan checks.<br/>If one is missing, it blocks<br/>the exit and names it.
    SH-->>U: Run ends when all agree
```

---

## Service Dependency Graph

```mermaid
graph TB
    subgraph "CLI Provider Layer"
        CC["Claude Code<br/>(native hooks, subagents)"]
        GC["Gemini CLI<br/>(AfterAgent hooks, sequential)"]
        CX["Codex CLI<br/>(custom agents, Stop hooks)"]
    end

    subgraph "Plugin Layer"
        MAN["plugin.json<br/>(manifest)"]
        HC["hooks.json / hooks-gemini.json / hooks-codex.json"]
        RT["Runtime YAML<br/>(capabilities + adapters)"]
    end

    subgraph "Skills Layer"
        SK["26 Skills<br/>(SKILL.md with YAML frontmatter)"]
    end

    subgraph "Agent Layer"
        AG["14 Agents<br/>(agent.md with model, tools, skills)"]
    end

    subgraph "Tool Layer"
        RD["Read"]
        WR["Write"]
        ED["Edit"]
        GR["Grep"]
        GL["Glob"]
        BA["Bash"]
        TA["Task (Agent)"]
    end

    CC --> MAN
    GC --> MAN
    CX --> MAN

    CC --> HC
    GC --> HC
    CX --> HC

    MAN --> SK
    HC --> RT

    SK --> AG
    SK --> BA

    AG --> RD
    AG --> WR
    AG --> ED
    AG --> GR
    AG --> GL
    AG --> BA
    SK -.->|"dispatch via Task"| TA
    TA --> AG
```

---

## Execution Model

Three execution paths with increasing autonomy:

```mermaid
graph LR
    subgraph "Lightweight - /execute"
        DO_IN["Plan path<br/>(flat plan)"] --> DO_READ["Read plan"]
        DO_READ --> DO_EXEC["Execute sequentially<br/>in main session"]
        DO_EXEC --> DO_COMMIT["Atomic commit"]
        DO_COMMIT --> DO_DONE["Done"]
    end

    subgraph "Heavy - /execute waves"
        OP_IN["Plan path<br/>(one .md file)"] --> OP_PARSE["Parse waves<br/>(fno agent internal target wave ready)"]
        OP_PARSE --> OP_W1["Wave 1<br/>(sequential)"]
        OP_W1 --> OP_W2["Wave 2<br/>(parallel subagents)"]
        OP_W2 --> OP_WN["Wave N..."]
        OP_WN --> OP_STATE["Update STATE.md"]
        OP_STATE --> OP_DONE["All waves done"]
    end

    subgraph "Autonomous - /target"
        RA_IN["Feature string<br/>or plan path"] --> RA_INIT["Write the manifest"]
        RA_INIT --> RA_PLAN["Plan"]
        RA_PLAN --> RA_DO["Execute<br/>(/execute waves or /execute)"]
        RA_DO --> RA_REVIEW["Code Review<br/>(one inline reviewer)"]
        RA_REVIEW --> RA_VERIFY["Goal Verify<br/>(3-level)"]
        RA_VERIFY --> RA_SHIP["Ship PR"]
        RA_SHIP --> RA_GATES{"PR, CI, review<br/>and plan checks agree?"}
        RA_GATES -->|No| RA_DO
        RA_GATES -->|Yes| RA_PROMISE["promise tag"]
    end

    style DO_DONE fill:#90EE90
    style OP_DONE fill:#90EE90
    style RA_PROMISE fill:#90EE90
```

### Execution Path Comparison

| Aspect | /execute (Lightweight) | /execute waves (Heavy) | /target (Autonomous) |
|--------|-------------------|--------------------|---------------------|
| Input | Plan file | Plan file that declares waves | Feature string or plan path |
| Session | Single | Single | Multi-iteration, stop-hook enforced |
| Parallelism | None | Wave-based via subagents | Inherits from /execute waves |
| State tracking | None | STATE.md | STATE.md (the manifest holds inputs only) |
| Completion | Manual | Manual | External truth: PR green + reviewed (loop-check) |
| Exit control | Normal | Normal | Stop hook blocks until loop-check confirms done |

---

## State Management

```mermaid
stateDiagram-v2
    [*] --> Initialized: init-target-state.sh

    state "target-state.md" as RS {
        Initialized --> ThinkPhase: /target starts
        ThinkPhase --> PlanPhase: design complete
        PlanPhase --> ExecutePhase: plan created
        ExecutePhase --> ReviewPhase: implementation done
        ReviewPhase --> VerifyPhase: review passed
        VerifyPhase --> ShipPhase: verification passed
        ShipPhase --> Complete: PR green + reviewed (loop-check confirms)

        ExecutePhase --> ExecutePhase: not yet done, retry
        ReviewPhase --> ExecutePhase: review finds issues
        VerifyPhase --> ExecutePhase: tests fail
    }

    state "STATE.md" as ST {
        state "Wave Tracking" as WT {
            WavePending --> WaveActive: wave starts
            WaveActive --> WaveDone: all tasks done
            WaveDone --> WavePending: next wave
        }
    }

    state "SUMMARY.md" as SM {
        state "Task Notes" as TN {
            TaskStarted --> TaskCompleted: agent returns SUCCESS
            TaskStarted --> TaskBlocked: agent returns BLOCKED
            TaskStarted --> TaskFailed: agent returns FAILED
        }
    }

    Complete --> [*]
```

### State File Details

**target-state.md** (session manifest):

Inputs-only and immutable after `fno do target init` (control-plane collapse). No `status`, no `current_phase`, no gate booleans, no `iteration`.
```yaml
---
session_id: "..."
created_at: 2026-06-07T12:00:00Z
input: "feature description or plan path"
plan_path: null            # first-fill only after init
provider: claude
provider_mode: standard
claude_transcript_id: "..."
graph_node_id: ab-xxxxxxxx
# plus skip flags, budget caps, ownership fields - see control-plane-loop.md
---
```

**STATE.md** (wave-level):
```markdown
## Wave Progress

| Wave | Mode | Tasks | Status |
|------|------|-------|--------|
| 1 | sequential | 1.1 | DONE |
| 2 | parallel | 2.1, 2.2, 2.3 | IN_PROGRESS |
| 3 | sequential | 3.1 | PENDING |
```

**SUMMARY.md** (task-level):
```markdown
## Task 2.1: Implement auth middleware
- Status: SUCCESS
- Commit: abc1234
- Notes: Added JWT validation, rate limiting
- Concerns: Token refresh not covered in plan
```

---

## Plugin Loading Mechanism

The plugin is loaded via the `.claude-plugin/plugin.json` manifest:

```json
{
  "name": "footnote",
  "version": "1.0.0",
  "description": "Autonomous development workflow: think -> plan -> execute -> review -> ship.",
  "author": {"name": "Jason Noah Choi"},
  "keywords": ["workflow", "tdd", "planning", "code-review", "autonomous", "target"]
}
```

**Installation methods:**

1. **Development** (temporary): `claude --plugin-dir /path/to/footnote`
2. **Permanent** (symlink): `ln -s /path/to/footnote ~/.claude/plugins/footnote`

The CLI discovers skills from `skills/*/SKILL.md`, agents from `agents/*.md`, and commands from `commands/*.md`. Hook configurations are loaded from `hooks/hooks.json` (Claude Code), `hooks-gemini.json` (Gemini CLI), or `hooks-codex.json` (Codex CLI).

---

## Skill Resolution Chain

```
User input -> Slash command -> Command definition -> Skill SKILL.md -> Agent dispatch -> Tool calls
```

1. **Command lookup**: `/target "build auth"` matches `commands/` entry or skill name
2. **Skill loading**: `skills/target/SKILL.md` is loaded with YAML frontmatter parsed
3. **Hook execution**: Skill-level hooks fire (e.g., `init-target-state.sh` via PreToolUse)
4. **Agent dispatch**: Skill spawns agents via the `Task` tool (e.g., archer for execution)
5. **Tool access**: Agents receive their declared tool set (Read, Write, Edit, Grep, Glob, Bash)
6. **Return contract**: Agents return structured results (RESULT, TASK, COMMIT, CONCERNS, ERROR)

### Skill Frontmatter Schema

```yaml
---
name: skill-name
description: "When to use this skill"
argument-hint: "<required> [--optional]"
context: fork          # Optional: run in isolated subprocess
model: haiku           # Optional: override model
hooks:                 # Optional: skill-specific hooks
  PreToolUse:
    - matcher: ".*"
      once: true
      hooks:
        - type: command
          command: "path/to/script.sh"
---
```

---

## Hook Event System

Hooks intercept CLI lifecycle events to enforce behavior. The footnote plugin uses three event types across three platform configs.

### Event Types

| Event | Claude Code | Gemini CLI | Codex CLI |
|-------|-------------|------------|-----------|
| Session start | `SessionStart` | `SessionStart` | `SessionStart` |
| Stop/exit | `Stop` | `AfterAgent` | `Stop` |
| Tool use | `PostToolUse` | `BeforeAction` | `PreToolUse` |

### Hook Scripts

| Script | Event | Purpose |
|--------|-------|---------|
| `target-stop-hook.sh` | Stop | Passes the stop event to `fno agent internal harness hook stop`, which decides from the PR, CI and review |
| `session-start.sh` | SessionStart | Cross-platform wrapper that injects vision |
| `inject-project-vision.sh` | SessionStart | Loads project context into session |
| `spend-drift-monitor.sh` (front leg) | PostToolUse | Interactive spend cap + model-drift check (Claude Code only) |
| `init-target-state.sh` | PreToolUse | Initializes target-state.md before first tool action |

### Stop Hook Blocking Mechanism

The stop hook keeps an autonomous run going until the facts prove that it is done:

1. `hooks/target-stop-hook.sh` passes the event to `fno agent internal harness hook stop`. The script holds no policy.
2. The handler finds the manifest of this session. A session with no manifest of its own can stop.
3. If a cancel signal exists, the run ends as `Interrupted`.
4. If the last message carries a `<promise>` tag, the handler reads the PR, CI, the review and the plan's `done_probes`.
5. If one of them is missing, the handler blocks the stop. The reason becomes the next message to the agent.
6. If all of them agree, the run ends. A spent budget or a run with no progress also ends it, with its own reason.

[The control plane loop](architecture/control-plane-loop.md) has the full rules.

Platform-specific output formats:
- **Claude Code**: `{"decision":"block","reason":"...","systemMessage":"..."}`
- **Gemini CLI**: `{"decision":"deny","reason":"..."}`
- **Codex CLI**: `{"decision":"block","reason":"...","systemMessage":"..."}`

---

## Multi-CLI Adapter Pattern

The plugin supports three CLI providers with a capability-based abstraction layer.

### Provider Capabilities Matrix

| Capability | Claude Code | Codex CLI | Gemini CLI |
|-----------|-------------|-----------|------------|
| Native hooks | Yes | Yes | Yes |
| Stop blocking | Yes | Yes | No (soft fallback) |
| Subagents | Yes (native) | Yes (custom) | No (sequential) |
| Parallel dispatch | Yes | Yes | No |
| Lifecycle mode | hook_enforced | hook_enhanced | hook_enhanced |
| Orchestration surface | native_subagents | custom_agents | sequential_main_thread |

### Target Adapters

The `target-adapters.yaml` maps each pipeline phase to provider-specific implementations:

| Phase | Core Runtime | Claude Adapter | Codex Adapter | Gemini Adapter |
|-------|-------------|----------------|---------------|----------------|
| think | fno:think | (default) | (default) | (default) |
| plan | fno:blueprint | (default) | (default) | (default) |
| execute | fno:operator | native_subagents | custom_agents | sequential_fallback |
| review | fno:review | (inline lane) | reviewer | in_session |
| verify | goal-verifier | goal-verifier | verifier | in_session |
| ship | fno:create-pr | (default) | (default) | (default) |

### Fallback Policies

When a provider lacks a capability, the system degrades gracefully:

- **Missing subagents**: Fall back to sequential main thread execution
- **Missing hooks**: Continue with manual lifecycle (hooks enhance but do not replace core semantics)
- **Hidden shared outputs**: Downgrade parallel wave to sequential (prevents concurrent writes to shared state files)

Degradation is resolved per wave at dispatch time, not stamped into the session manifest: `harness_mode` / `provider_mode` are constant `standard` for every harness. The Gemini dynamic upgrade to experimental project-agent mode was removed along with the Gemini CLI's upstream deprecation.

---

## Wave Orchestration Engine

`fno agent internal target wave ready` (`crates/fno-agent/src/backlog/wave_ready.rs`) parses the plan and prints the tasks `/execute waves` dispatches to agents.

### Execution Strategy Format

The plan file holds this block under its `## Execution Strategy` heading.

```yaml
execution_mode: mixed    # sequential | parallel | mixed
waves:
  - wave: 1
    mode: sequential
    tasks: [1.1]
  - wave: 2
    mode: parallel
    tasks: [2.1, 2.2, 2.3]
  - wave: 3
    mode: sequential
    tasks: [3.1]
```

### Agent Routing

Tasks are routed to specialized agent profiles based on keywords in the task description:

| Keywords | Domain | Agent Profile |
|----------|--------|---------------|
| frontend, react, ui, component, tailwind | Frontend | target (frontend) |
| backend, api, supabase, auth, database | Backend | target (backend) |
| devops, docker, ci/cd, deploy, terraform | DevOps | target (devops) |
| etl, pipeline, data, analytics | Data | target (data) |

### Hidden Shared Output Protection

`fno agent internal target wave ready` finds parallel tasks that write to one shared path. It serializes the overlapping tasks in wave order, and the rest of the wave stays parallel. The roots are `HIDDEN_SHARED_OUTPUT_ROOTS` in `crates/fno-agent/src/backlog/collision.rs`:

```text
HIDDEN_SHARED_OUTPUT_ROOTS = (
    ".fno/",
    ".codex/agents/",
    ".gemini/agents/",
    "docs/",
    "internal/",
)
```

### Wave Execution Flow

```mermaid
graph TD
    IDX["Parse the plan file"] --> W1["Wave 1"]
    W1 --> W1_CHK{"Sequential<br/>or parallel?"}
    W1_CHK -->|Sequential| W1_SEQ["Execute tasks in order"]
    W1_CHK -->|Parallel| W1_PAR{"File or shared-output<br/>conflicts?"}
    W1_PAR -->|No| W1_DISPATCH["Dispatch subagents"]
    W1_PAR -->|Yes| W1_SEQ
    W1_SEQ --> W1_DONE["Wave 1 done"]
    W1_DISPATCH --> W1_DONE
    W1_DONE --> W2["Wave 2..."]
    W2 --> WN["Wave N"]
    WN --> DONE["All waves complete"]
```

---

## Multi-Repo Features (spawn-into-project)

There is no cross-project orchestration pipeline. A multi-repo feature is
decomposed into one backlog node per project (linked by `blocked_by`); each
node ships its own PR from its own repo. A `/target` session works only in its
own project; a foreign, unblocked wave is dispatched into its project via
`fno agent spawn --cwd <root> "/target <node>"`, and `fno backlog advance`
dispatches now-unblocked cross-project dependents when a node's PR merges.

---

## Context Forking

Some skills use `context: fork` in their frontmatter to run in an isolated subprocess with fresh context. This preserves main conversation context for complex work while offloading template-driven tasks.

| Skill | Model | Rationale |
|-------|-------|-----------|
| `/fno:ship pr create` | Haiku | Mechanical task - read commits, generate PR description |

Forked skills:
- Run in a separate process
- Get their own context window
- Cannot access main conversation history
- Use a lighter/cheaper model when appropriate
- Return results to the main session when complete

The `enforce-fork-context.sh` helper ensures fork isolation is maintained.

---

## Directory Structure Reference

```
footnote/                               # Flat root (plugin.json at .claude-plugin/)
    .claude-plugin/
        plugin.json                      # Plugin manifest
        marketplace.json                 # Marketplace listing
    skills/                              # 26 skills
        target/SKILL.md                   # Autonomous pipeline
        plan/SKILL.md                    # Implementation planning
        do/SKILL.md                      # Lightweight executor
        operator/SKILL.md               # Heavy orchestrator
        review/SKILL.md                  # The owned review lane
        ...
    agents/                              # 17 agents
        archer.md                       # TDD task executor (Sonnet)
        code-reviewer.md                # Code review (Opus)
        goal-verifier.md               # Goal verification (Sonnet)
        verifier.md                    # Task verification (Haiku)
        ...
    hooks/
        hooks.json                       # Claude Code hook config
        hooks-gemini.json               # Gemini CLI hook config
        hooks-codex.json                # Codex CLI hook config
        target-stop-hook.sh             # Stop hook (blocks exit)
        session-start.sh              # Cross-platform session init
        spend-drift-monitor.sh            # Shim: spend cap + model drift leg
        helpers/                       # Hook helper scripts
    commands/                            # 6 slash commands
    scripts/                             # Shell/Python utilities
        lib/                            # Shared libraries
        metrics/                        # Cost tracking
```
