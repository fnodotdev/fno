# Think and plan

Use `/fno:think` to answer a question with evidence. Use `/fno:blueprint` to write the plan that target builds. Both commands work in one Markdown file. In Codex, type `$fno:think` and `$fno:blueprint`.

## The path of one file

1. Run `/fno:think "How should we notify users about failed payments?"`. Think writes its findings to one Markdown file and prints the path.
2. Run `/fno:blueprint <path>` with that path. Blueprint adds the plan to the same file.
3. Run `/fno:target <path>`. Target builds the plan, reviews it and opens the pull request (PR).

The path stays the same in all three steps. The default file name is the date and a short name, for example `20261218-failed-payment-notices.md`. If the work belongs to a backlog node, the name also holds the node id.

You can start at step 2. If you already know what to build, give blueprint the idea instead of a path:

```
/fno:blueprint "add retry logic to API calls"
```

Blueprint then writes a new file.

## Think

Think is research. It reads the source code, the specifications and first-party documentation. Each claim in the file carries a `file:line` reference or a URL. Think does not write a plan, and it does not write code.

| Command | The question it answers |
|---|---|
| `/fno:think "X"` | What is true about X? |
| `/fno:think what-if "X"` | How does X break? Each failure it lists comes from the real error paths. |
| `/fno:think panel "X"` | What does X look like from several points of view? Each one reads the code it covers. |
| `/fno:think class "X"` | Which code owns X, and which places disagree about it? |

Two words change where think runs. They go first, before the words in the table.

- `bg` sends the question to a background worker and returns at once.
- `subagent` runs the research in a subagent of this session.

You can give think a backlog node id instead of a question. Think then claims the node while it works and links the file to the node.

## Blueprint

Blueprint turns an idea or a findings file into a plan. The output is always one Markdown file. It never creates a folder.

| You give it | What happens |
|---|---|
| The path of a findings file | It adds the plan to that file. |
| An idea in quotes | It writes a new file. |
| A backlog node id | It reads the node, then writes the file or updates the linked one. |
| The path of a ready plan | It changes only the parts that a new decision affects. |

Add `quick` for a small change: `/fno:blueprint quick "add a health check"`. The plan is still one file. It has fewer sections and one task.

### What the plan holds

- **Routes** are the ways to build the change. Target picks one after it measures the facts.
- **Unknowns** are the facts that nobody has measured yet. Target answers each one before it edits the code.
- **Execution Strategy** groups the tasks into waves.
- **Done** gives a number that proves the work is complete, and the command that measures it.

A wave is a group of tasks. Tasks in one wave can run at the same time. The next wave waits for all of them.

```yaml
execution_mode: mixed
waves:
  - wave: 1
    mode: sequential
    tasks: [1.1]
  - wave: 2
    mode: parallel
    tasks: [2.1, 2.2, 2.3]
```

## Run the plan

- `/fno:target <path>` builds the plan, reviews the change and opens the PR.
- `/fno:execute <path>` builds the plan in this session. It runs no review and opens no PR.
- `/fno:execute waves <path>` does the same and gives the tasks of each wave to subagents.

## Next steps

- [The target pipeline](target.md) describes the run from plan to PR.
- [Plan claims](../architecture/plan-claims.md) explains how a plan takes an existing backlog node.
- [Workflows](../workflows.md) maps each daily task to its command.
