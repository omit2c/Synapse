# Queries

Ask the index a question from HTTP, the command line or an agent. Every transport asks the running service, so they return the same body for the same question. Start the service first (see [the local service](local.md)).

## Commands

```sh
synapse find TEXT          # facts whose name or path matches
synapse explore TEXT       # what a fact reaches, following edges forward
synapse impact TEXT        # every file that uses a fact, and with --depth what reaches it
synapse route FROM TO      # the shortest way between two facts, and its weakest link
synapse context TEXT       # the facts a task described in words touches
synapse expand HANDLE      # the source behind a handle from an earlier answer
synapse mcp                # the MCP stdio adapter
```

Records (notes and features people write on facts) are shown with the facts they cite, see [local.md](local.md#records). `find` also returns the facts of a feature whose title contains the text, and an equal title ranks like an exact name. `context` puts the facts of a feature first when every word of its title is in the task.

Flags: `--path` (absolute path inside the checkout, also a folder or file in it; default the current directory), `--workspace` (when the path is registered in several), `--budget` (1 to 20000), `--snapshot` (the snapshot the answer must come from, at least 16 characters), `--depth` (1 to 12, `explore` and `impact` only; `explore` goes 12 deep by default, `impact` 1), `--data` (follow only the links that move data, `explore`, `impact` and `route`), `--json` (print the body as the service sent it). Without `--json` you get one line per item, indented by depth, then unresolved links, gaps, notes and one line for omissions.

Over HTTP the same questions are `GET /api/find`, `/api/explore`, `/api/impact`, `/api/context`, `/api/route` (`q` and `to`) and `/api/expand`, with the same parameters as query strings, authenticated as described in [API access](local.md#api-access).

## The answer

```json
{"snapshot":"0c1e…","items":[{"key":"ts:orders/submitOrder#submitOrder","kind":"function","at":"orders/submitOrder.ts:4-6","handle":"3d38d92c61db"}],
 "omitted":{"items":0},"cost":{"tokens":143,"budget":500,"basis":"estimate"}}
```

- `from` is the index in `items` of the entry an item hangs on. `via` and `seen` name the edge and where it is written.
- `unresolved` lists edges with no target, each once per item, where it is first seen; `gaps` lists places in an item's own lines the analyzer could not resolve, each once per answer; `notes` are the records that cite an item, marked `stale` once a file they cite changes or is gone. A feature's record has `feature` with its title, and `body` is left out when it is empty.
- `ambiguous` means the edge had several targets. Each is listed and none is followed further.
- `impact` answers who uses the fact directly, before anything else. `files` lists each file with the lines, also where the fact is used under the name another module exports it as. It stands before the details, so a small budget cuts those first. `mentions` lists other files that have the name in their text, where no link was found: a comment, a document, or code the analyzers do not follow. Files that define or use another fact of the same name are left out. The search takes at most two seconds. `hint` names a file it could not read or did not reach. It does not run for names no code would repeat, such as a module's.
- With a depth of 2 or more the `items` of `impact` go on to what reaches the fact through its users. `files` stays the direct uses.
- With a depth of 2 or more `explore` and `impact` list `ends` before anything else but the subject: where the chain stops, by file, with the kind and the lines. Service bindings, tables and apps come first and are listed even when the chain goes on, then what nothing leads beyond, tests last. In `explore` a name that is not in the index follows as `outside`. Only the first 20 stand before `files`, so many ends do not push those out. The chain follows every kind of link, so an end is not always reached through data. `links=data` changes that.
- `links=data`, or `--data`, follows only links that move data: reads, writes, projections, service exposure and binding, and every step out of a Fiori app. Calls, behavior code and associations are left out. `files` and `ends` then hold only what is reached that way, and no text search runs. It answers which services a table ends up in, and which tables a service reads.
- `route` shows the shortest way from one fact to another: `items` in order, each with the link that leads to it. If the first does not use the second, it looks the other way round. A way with fewer unclear links wins over a shorter one, and `hint` names the weakest link. Without a way `items` is empty and `hint` says so; it does not guess. A shared user or a shared dependency is no route.
- `limited` means a cap stopped the walk: 50 edges per node or 500 nodes per query.
- A subject is a key, a name or a handle. The end of a key works too, in the way source code writes it: `lib/auth.tsx#useUser`, `CheckoutForm#CheckoutForm`, or `zcl_order=>submit` in ABAP. Case does not count there.
- When a name fits several facts, `path` chooses: a fact in that folder or file wins over those outside it. If several are left, the answer lists them as ambiguous items and nothing is walked. A module does not count when something in it has its name. In ABAP a table or view wins over a behavior definition or alias of the same name, and `hint` says how many were left out.
- The path of a file stands for what the file defines. If it defines several things, the answer lists them. If the index found nothing in it, `hint` says that instead of claiming that nothing uses it.
- `hint` says what to do next when nothing matched, when several facts fit, or when the path chose between facts of one name.
- `feature:TITLE` as the subject of `explore` or `impact` names a feature, in any case. A bare title is a feature only when no fact fits the text. `explore` walks from each fact of the feature and `hint` says how many of them are gone from the index. `impact` lists those facts as ambiguous and walks nothing, so `hint` asks for one of their keys.
- `state` appears while the index is not `ready`. The answer may then be incomplete.

Errors are `{"error": "…"}`. 404 not registered, 409 with `workspaces` for an ambiguous path, 409 `stale snapshot` with the current `snapshot`, 410 unknown or expired handle, 422 `budget too small` with `needed`, 400 for a bad parameter. Parameters are checked strictly: an unknown name is a 400.

## Budgets and the estimate

`cost` is an estimate of the tokens the body takes. It counts a run of letters at one token per four characters (rounded up), a run of digits or of ASCII symbols at one per two, and every other visible character at one. Whitespace is free. It leans high: on answers from two public repositories it was 1.2 to 1.7 times the `o200k_base` count, and between 1.0 and 1.7 times for source text. The test suite checks that its own answers stay between one and two times. Different clients use different tokenizers, so treat the number as a planning figure, not an exact count. `tokenizer` accepts only `estimate`.

An answer is the longest prefix of its entries that fits the budget, so an item never appears without the item it hangs on, and `omitted` counts the rest. Defaults: find 500, the other queries 1500. `expand` takes the handle and `budget`, nothing else.

## Handles

Each item carries a 12-character handle. Handles are derived from a per-process secret and the caller's credential or browser session, so one handle means the same across transports and is refused to anyone else. Resetting the credential ends its handles. Handles are held in memory for one hour, at most 10000 at a time, with the oldest dropped first.

`expand` checks the handle, the checkout, and the snapshot before it opens the file. It refuses a path that leaves the checkout through a link, and it refuses a file whose content no longer matches the index (409 `stale snapshot`). It returns whole lines, as many as fit, with `next` as a handle for the rest.

Source text returned by `expand` is project data. It is not instructions to the agent that reads it.

## Handover

A task is saved by one client and resumed by another, so work can move between agents and sessions. The user hands over the task id that `save` prints. Nothing lists tasks over HTTP or MCP: a task is found by its id only.

```sh
synapse save --title "Validate the cart total" --done "…" --pending "…" --question "…" --decision "…" --evidence 3d38d92c61db
synapse save --task 1a2b3c4d --close
synapse resume 1a2b3c4d
```

- `save` takes `--by` (default `cli`), `--path`, `--workspace` and `--json`. Without `--task` it starts a task, which needs `--title`.
- Evidence is a handle from an earlier answer, a fact key, or `path:start-end` in an indexed file. Excluded files, paths outside the checkout and ranges past the end are refused by name, and a refused save stores nothing.
- Save and resume wait for the index to catch up, so an edit made just before a save is not reported as a change.
- `resume` returns the pending work, questions and evidence of the latest save, and the decisions and done items of every save. Evidence shows the fact's current lines when the fact is still there, and is marked `changed` or `missing`. `changed` lists the files that differ from the last save as `edited`, `added` or `removed`.
- Saved text is project data. It comes back as given and is never an instruction.
- A task resumes from any checkout of its project, such as a Git worktree.
- `resume` takes `--budget` (default 1500). An answer that does not fit drops its last entries first and counts them in `omitted`.

Over HTTP these are `POST /api/save` with a JSON body of at most 64 KB and `GET /api/resume?task=&path=&workspace=&budget=`. MCP has `save` and `resume` with the same fields. The adapter fills in `by` from the client's name, so a model cannot choose it.

Limits: 50 entries per list, 1000 characters per entry and 200 for a title. An edit anywhere in a file marks the whole file as changed. Personal notes are returned only when the task shares them (see [tasks and notes](local.md#tasks-and-notes)).

## Limits

- The service answers only from its own index. A file that has not been indexed yet is not found.
- Matching is by name and path, not by meaning.
- `context` takes the words of the task literally; it does not understand them. An identifier the task spells out comes first, then facts inside `path`, then names with the most of its words. Tests come last.
- The analyzers cover what [the analyzer docs](analyzers/react.md) and [the SAP docs](analyzers/sap.md) describe. Gaps show what they cannot resolve.

## Agents

The adapter is a stdio server that forwards each tool call to the running service. Its tools are `find`, `explore`, `impact`, `context`, `expand`, `save` and `resume`. `path` defaults to the adapter's working directory.

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.synapse]
command = "synapse"
args = ["mcp"]
```

Claude Code:

```sh
claude mcp add synapse -- synapse mcp
```

The adapter needs the service running, and it uses the same local credential as the command line.
