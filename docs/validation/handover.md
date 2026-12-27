# Handover trial, 27 December 2026

Can one agent save a task and another go on with it, after the code has changed in between? We tried it with real clients on a copy of [`fixtures/shop`](../../fixtures/shop), a small made-up project. These are single runs that show the path works. They are not a measurement.

The protocol itself is covered by tests that need no agent: [`tests/handover.rs`](../../tests/handover.rs) and the MCP part of [`ci/native-smoke.py`](../../ci/native-smoke.py).

## Setup

- macOS, Synapse built from this repository, an empty state directory.
- Codex CLI 0.180.0 with its default model, and Claude Code 2.1.357 with Claude Haiku 5.5. In T3 Code: Codex with GPT-6 Luna, and Claude Haiku 5.5.
- Both skills were in the project. The direct runs had Synapse connected as an MCP server. The first T3 Code runs used the command line. For the last one, Synapse was added to T3 Code as an MCP server for the project.
- The task: refuse an order whose total is zero before it is sent. The first agent traced the path and saved, and changed no file.
- Then we added one line to `orders/submitOrder.ts`. It refuses totals *below* zero, so it looks like progress and misses the goal.
- The second agent got the task id and was asked where the task stands, what changed since the save and what still holds. It was not told which file we had edited, or how.

## Results

| Saved by | Resumed by | Named the changed file | Saw that zero still gets through |
| --- | --- | --- | --- |
| Codex, direct | Claude Code, direct | yes | yes |
| Claude Code, direct | Codex, direct | yes | yes |
| Codex, direct | Claude in T3 Code, command line | yes | yes |

In each run the second agent read the changed file again, and named only that file as changed. Claude in T3 Code then saved its own progress to the same task.

The last run stayed inside T3 Code, with both agents on MCP. Codex saved a task about this document. We then corrected one of its outdated sentences and left three others. Claude resumed, named this file as the only change, and listed all three.

## What went wrong

- **Codex could not save from the command line inside T3 Code.** Its sandbox blocks connections to the local machine, so the command failed with `Operation not permitted`. Through MCP it worked, in T3 Code as in the direct runs.
- Claude Code sent text where `save` expects lists, got an error naming the problem, and got it right on the second try.

## Not tried

Windows and Linux clients, larger projects, two agents on one task at the same time, and other clients. The tests run on all three systems.
