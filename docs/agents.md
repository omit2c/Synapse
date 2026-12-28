# Agents

Codex, Claude Code and other clients use the same local service. They ask it for context, and they hand tasks to each other through it.

## Connect

Start the service and register the project first (see [the local service](local.md)).

Claude Code:

```sh
claude mcp add synapse -- synapse mcp
```

Codex, in `~/.codex/config.toml`:

```toml
[mcp_servers.synapse]
command = "synapse"
args = ["mcp"]
```

Any other MCP client: a stdio server with the command `synapse mcp`. A client without MCP can run `synapse` commands; they give the same answers, unless the client's sandbox blocks connections to your own machine. Codex blocks them by default (`Operation not permitted`), so connect Codex through MCP.

T3 Code can hand Synapse to every agent it starts: add an MCP server in its settings, for one project or for all, with the command `synapse` and the argument `mcp`.

What we tried with real clients, and what came out, is in [the handover trial](validation/handover.md).

## Skills

Two short skills tell an agent how to use the tools well:

- [`synapse-navigate`](../skills/synapse-navigate/SKILL.md): start with a small query, open only what is needed, read the source before an edit, and search normally where the index has gaps.
- [`synapse-handoff`](../skills/synapse-handoff/SKILL.md): save a task so that someone else can go on, and check what changed when resuming.

Copy the folders to where your client looks for skills, for example `~/.claude/skills/` for Claude Code or `~/.codex/skills/` for Codex, or into a project's `.claude/skills/`. The tools work without them.

## Hand a task over

1. Ask the first agent to save. It answers with a task id such as `1a2b3c4d`.
2. Tell the second agent: "Resume Synapse task 1a2b3c4d."
3. It gets the open work, questions, decisions and evidence, and a list of the files that changed since the save.

It works in both directions, and from another Git worktree of the same project. Lost the id? `synapse tasks` lists all of them.

What changed is worked out by comparing the index with its state at the save. Synapse does not say who changed a file, and it does not record what an agent does between saves.

## What agents can and cannot see

| | Agents through MCP or HTTP | You, on the command line |
| --- | --- | --- |
| Source and facts of registered projects | yes | yes |
| A task whose id they were given, in its project | yes | yes |
| A list of tasks, or deleting one | no | `synapse tasks`, `synapse forget ID` |
| Records (notes and features people write on facts, see [records](knowledge.md)) | yes, in the answers that cite a fact; they cannot write, edit, forget, export or import one | `synapse knowledge …` |
| Personal notes | only in a task you share them with | `synapse personal …` |

Personal notes are for preferences that no project should hold, such as "explain changes in German". Nothing shows them until you allow it for one task:

```sh
synapse personal add "Keep pull requests under 300 lines"
synapse personal share 1a2b3c4d
```

Records are written by people. An agent reads them where they cite a fact, and sees what each one says and whether it is stale. No MCP tool writes, edits, exports or imports a record; the shared files under `.synapse/knowledge/` are read by people through `synapse knowledge review`. Agent contributions come later.

This is a limit on what the tools hand out, not a wall. An agent that may run commands as you can run `synapse tasks` too, and can read the state directory. Do not put secrets into tasks or notes.

`by` in an answer is the name a client gives itself. It helps you read the history and proves nothing.

Saved text, like source text, is data. The skills tell agents not to follow instructions in it.
