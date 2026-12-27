# Explorer

The explorer is the web interface of the local service. It shows a checkout as a map of folders, files and facts, with the links between them, and lists the same entries as an outline for keyboard and screen reader use. It reads the index only; it never changes project files.

## Build

The service embeds the built interface, so build it before the binary:

```sh
cd web
npm ci --ignore-scripts
npm run build
cd ..
cargo build
```

Run the browser tests with `npm run test:e2e` from `web/`. They start their own services on scratch state directories and use Chrome through Playwright (`channel: "chrome"`). Set `SYNAPSE_BIN` to test another binary.

## Open it

Start the service and sign in:

```sh
synapse serve
synapse login
```

`synapse login` prints a one-time link. Open it once; the browser keeps a session until the service stops or `synapse reset-credential` is run. Without a session the page says so and does not show project data.

Add a folder with the form on first use, or with the `Add folder` button later. Each checkout has a workspace name; the checkout menu switches between them.

## Read a map

- The map shows the current folder. Folders and files are grouped; facts are inside them.
- Lines are links. A dashed line is a link that may exist: the analysis found a possible target but could not confirm it. An arrow points to the part that is used.
- Labels are names. Selecting an entry shows its source lines, its links and any notes.
- A gap is something the analysis could not follow. The detail panel lists gaps and the place where the evidence ends.

Three depths of view are available:

- **Folder** (`in=`): the folders and files inside a folder, and the links between them.
- **Fact** (`at=`): one fact selected, with its source lines and its links.
- **Trace** (`trace=`): the facts reached from the selected fact, forward and backward, up to 8 links away and at most 6000 tokens of answer. Entries past that stop; the outline says "stops here" where the trace ends. A trace shows what a change could reach; it does not prove a path is used at run time.

The trace depth is 8, not 3, because the explorer follows the chain a SAP app takes from its manifest down to its data model, which is longer than three links.

## Keys

- `/` moves to the search field. Choose a result with Enter.
- In the outline: Arrow keys move the selection, Enter opens a folder or traces a fact, Backspace or Left Arrow goes up.
- `f` fits the map to the view.
- Escape closes the details panel and returns focus to the entry that opened it.
- Drag rotates the map and the scroll wheel zooms; the Zoom in, Zoom out and Fit buttons do the same.

On a phone the outline sits below the map and the details open as a sheet.

## Limits

- At most 60 entries per view. More are counted in the `omitted` field and can be reached by choosing a folder.
- At most 12 outside places (facts that link into the view from elsewhere) are drawn. The rest are counted.
- Folders group entries; they are not facts. A file with nothing to show is not listed; the outline says how many.
- Without WebGL the map falls back to a flat drawing with the same labels and the same outline.

## Map API

`GET /api/map?path=&workspace=&within=` returns the body the map is drawn from:

- `within`: the folder shown, or empty for the checkout.
- `groups`: folders and files, with counts of facts, gaps and unresolved names.
- `items`: facts inside the view, with their kind, location and handle.
- `outside`: facts that link into the view from elsewhere, with their place.
- `links`: `from`, `to`, `count` and `possible` (dashed when true).
- `omitted`: how many entries were left out of the view.

The explorer uses the same query routes as the command line and the MCP adapter for details: `/api/find`, `/api/explore`, `/api/impact` and `/api/expand`. See [queries](query.md). `/api/expand` takes a handle and a budget only; a path or workspace is refused with status 400.

Every request from the page is same-origin and needs the session cookie. The service sends a Content-Security-Policy that allows only itself, so the page loads no outside fonts, scripts or images.
