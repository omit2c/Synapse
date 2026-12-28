# Records

People write notes and features on facts. A note is a text on facts. A feature is a title with the facts that belong to it and an optional text. Answers show the records that cite a fact (see [queries](query.md#the-answer)).

Records belong to one checkout in the state directory, so another worktree does not see them. To share them, export them into the checkout as files under `.synapse/knowledge/`, commit those files yourself, and import them in the other checkout. Synapse never commits, and it never runs Git.

## Write and change

The explorer does the same from the detail panel of a fact and its Knowledge view; see [explorer](explorer.md#notes-features-and-the-knowledge-view).

```sh
synapse knowledge                                  # every record: id, kind, stale or current, title or text
synapse knowledge note "Retries are missing here" --about ts:api/client#post
synapse knowledge feature "Checkout" --about ts:orders/submitOrder#submitOrder --text "From the form to the order."
synapse knowledge edit ID --text "…"               # what is left out stays; saving again confirms the evidence
synapse knowledge forget ID
```

`--about` takes a fact key, a handle from an earlier answer, or `path:start-end` in an indexed file. Repeat it for each fact. `--path`, `--workspace`, `--json` and `--by` (default `cli`) work as for `save`, but an edit keeps the author unless `--by` names another. `edit` reads the current revision first, and an unknown id fails with status 1.

- A note has 1 to 1000 characters and at least one `--about` that names a fact key.
- A feature needs a title of one line, up to 200 characters. Its text is up to 1000 characters and may be empty.
- A record cites 1 to 50 entries when it starts, and `edit --about` replaces them. A checkout holds at most 1000 records.
- A record is stale when a file it cites changed or is gone. Saving it again without `--about` confirms the lines that are still there, and keeps it stale when the fact is gone.
- Each save gives a new revision. A change made against an older one is refused with 409, and nothing is stored.

## Share through Git

```sh
synapse knowledge export ID… | --all    # write files to .synapse/knowledge/
synapse knowledge review                # what is waiting, and which records are not shared
synapse knowledge import ID… | --all    # take shared records into this checkout
synapse knowledge keep ID…              # keep the local text of a record the file changed
```

One file holds one record, as pretty JSON: its text, author, time and evidence. One file per record keeps Git merges small. The file does not hold the revision; it is computed from the content, so the same content gives the same revision in every checkout.

Each record has a state against its file:

| State | Meaning | What to do |
| --- | --- | --- |
| `private` | Not exported | `export` |
| `same` | The file and the record are equal | nothing |
| `changed` | Local edits that are not exported yet | `export` |
| `missing` | Exported before, and the file is gone; the record stays | `export` writes it again, or `forget` |
| `new` | A file with no record here | `import` |
| `update` | The file is newer than the record, which has not changed here | `import` |
| `older` | The file is an earlier version of this record, from another branch | `import` only by id |
| `conflict` | Both sides changed | `import` or `keep`, by id |
| `invalid` | The file is there but cannot be read, for example after a merge with conflict markers | repair or delete the file; an export does not overwrite it |

`review` prints the whole text and evidence of everything that is waiting, and your own text below it when both sides have the record.

`export` refuses a record in `update`, `older` or `conflict` with 409: import or keep it first. `--all` takes the records in `private`, `missing` and `changed` for export, and the new records and updates for import. Conflicts and older files are only taken by id. `import` and `keep` refuse a stale revision: a file that changed after `review` gives 409, and nothing is stored. A write of several records is all or nothing, except that a failed file write during an export names the files that were written.

`forget` does not delete the file. The record then comes back as `new`, and the command says to delete the file too.

`synapse init` prints the number of shared records to review, when there are any.

Over HTTP: `GET /api/knowledge?path=&workspace=` lists the records and what is waiting, `POST /api/knowledge/export`, `…/import` and `…/keep` take `{"path","workspace","records":[{"id","revision"}]}` of 1 to 1000 entries, and `POST /api/knowledge/save` and `…/forget` are described above. A save or forget takes JSON of at most 64 KB, the others of at most 256 KB, and each needs the session or bearer checks in [local.md](local.md#api-access).

## What is blocked

A record that holds one of these cannot be exported. It is shown with `blocked` and the reason, and export names it and stops. The reason names the field (`title`, `body`, `by`, `about path`, `about key`) and never the value.

- A private path: the checkout root, the home folder (`HOME`, `USERPROFILE`), or a home folder shape such as `/Users/NAME`, `/home/NAME` or `X:\Users\NAME`. The checkout root and your own home folder match in any case and with either slash. A folder inside the project, such as `src/home/Page.tsx`, is no private path. A root or home folder with one part, such as `/`, is not private.
- A private key header (`-----BEGIN … PRIVATE KEY`).
- A known token prefix (GitHub, GitLab, Slack, AWS, Google, `sk-`) followed by at least 16 characters, or a JWT.
- `password`, `passwd`, `secret`, `token`, `api_key`, `apikey` or `api-key`, then `=` or `:` and a value of at least 8 characters with no space.
- A URL with a password in it (`user:password@`).

Secrets are looked for in the title, the text and the author, because paths and keys are names in the repository already. A plain sentence can be caught too, such as "password: required": reword it.

Nothing is redacted. A blocked record is kept as it is, and it is not exported. Remove the text, or forget the record. Near misses pass: the word token in a sentence, or `/users/list` as a route.

## Files that come from others

Files in `.synapse/knowledge/` come from a repository that someone else may have written. Synapse reads them with care:

- Only regular files directly in that folder, named as a record id and `.json`, are read. Links are not followed, and neither is `.synapse` or `knowledge` when it is a link or not a folder.
- A file is read only up to 64 KB, and at most 1000 are read.
- A file that is not valid JSON, has another `version`, an `id` that is not its name, unknown fields, or text over the limits is listed under `invalid` with its reason. The other files are offered as usual. A Git conflict marker makes a file invalid.
- Text with control characters is invalid, because a terminal would act on them.
- A cite path must be a plain relative path with `/` between parts, and no `..`. A digest must be 64 lowercase hex characters.

Nothing deletes a file in `.synapse/`. Export writes each file under a temporary name in the same folder, then renames it. An export refuses a `.synapse` or `knowledge` that is a link or not a folder, and it never overwrites a file that it cannot read.

The folder `.synapse/` at the root of a checkout is not indexed. An export does not change the snapshot, and the watcher does not reindex when the folder changes. `.synapseignore` and `.synapse-sap.json` are other files and work as before.

The review is computed when it is asked for. A file that changes in the background is seen at the next `review` or list, and nothing is watched.
