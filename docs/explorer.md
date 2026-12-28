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

`synapse login` prints a one-time link. Open it once; the browser stays signed in for 8 hours, or until `synapse reset-credential` is run. Without a session the page says so and does not show project data.

Add a folder with the form on first use, or with the `Add folder` button later. Each checkout has a workspace name; the checkout menu switches between them.

## Read a map

The map is drawn like a transit plan: small cards are the stations, and lines connect them.

- The map shows one folder: a station for each folder and file in it. Opening a file shows its facts. A station with a dashed border is outside the view.
- Lines are links. An arrow points to the part that is used, which stands to the right of what uses it where possible. A dashed line is a link that may exist: the analysis found a possible target but could not confirm it. A heavier line stands for more links. A double track moves data: a read, a write, a projection, or a step from an app over its service to the data. Point at a line to read what it stands for.
- All links that leave a station the same way share one line up to where they branch.
- Choosing a station lights its lines. In a trace it lights the way from the subject to that station. Selecting a fact also shows its source lines and any notes.
- A crowded map shows its main lines first: the heaviest ones that connect everything, about one per station. Choosing a station shows all of its lines, and `Show all lines` shows every one. The outline always lists all links.
- Stations without links in the view stand below the plan.
- A gap is something the analysis could not follow. The detail panel lists gaps and the place where the evidence ends.

There are four views, and the address holds the current one, so back, forward and reload work:

- **Folder** (`in=`): the folders and files inside a folder, and the links between them. A folder that holds only one folder opens as that one.
- **File** (`in=`): the facts of one file, and the places they link to.
- **Trace** (`trace=`): what a fact uses, to the right, and what uses it, to the left. It follows up to 8 links, enough to get from a SAP app's manifest to its tables, and at most 6000 tokens of answer for each side. A fact on both sides is listed on both. "stops here" marks a name that could not be resolved. A trace shows what a change could reach; it does not prove that a path runs.
- **Route** (`trace=` and `to=`): the shortest way from one fact to another. Choose a fact, press `Route to…` and search for the end. The outline says over how many links the one uses the other and which link is the weakest. When there is no way it says that instead of guessing.

`at=` is the selected entry in any of them. `links=data`, or the button `Data only` on the map, leaves only the links that move data. In a folder that shows how the parts of a project pass data on, in a trace where the data of a fact comes from and ends up. An association offers a way to data but does not move any, so it is left out.

## Keys

- `/` moves to the search field. Choose a result with Enter.
- In the outline: Arrow keys move the selection, Enter opens a folder or traces a fact, Backspace or Left Arrow goes up.
- `f` fits the map to the view.
- Escape closes the details panel and returns focus to the entry that opened it.
- Drag moves the map; the scroll wheel, a pinch or the buttons zoom. One click chooses a station, a double click opens it.

On a phone the outline sits below the map and the details open as a sheet.

## Limits

- At most 60 entries per view. The outline says how many are left out; search finds them.
- At most 12 places outside the view are drawn, those with the most links first.
- Folders group entries; they are not facts. A file with nothing to show is not listed; the outline says how many.
- A large map does not shrink until it fits: below about half size names would not be readable, so part of it starts outside the window. Drag to see it.

## Map API

`GET /api/map?path=&workspace=&within=&links=` returns the body the map is drawn from:

- `within`: the folder shown, or empty for the checkout.
- `groups`: folders and files, with counts of facts, gaps and unresolved names.
- `items`: in place of `groups` when `within` is a file: its facts, with their kind, location and handle.
- `outside`: folders and files outside the view that have links with it.
- `links`: `from`, `to`, `count`, `possible` (dashed when true) and `data` (true when at least one of the links moves data). With `links=data` only those are listed. The two ends are positions in `groups` or `items`, continued by `outside`.
- `omitted`: how many entries were left out of the view.

The explorer uses the same query routes as the command line and the MCP adapter for details: `/api/find`, `/api/explore`, `/api/impact`, `/api/route` and `/api/expand`. See [queries](query.md). `/api/expand` takes a handle and a budget only; a path or workspace is refused with status 400.

Every request from the page is same-origin and needs the session cookie. The service sends a Content-Security-Policy that allows only itself, so the page loads no outside fonts, scripts or images.
