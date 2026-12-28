# Synapse

[![Rust checks](https://github.com/omit2c/Synapse/actions/workflows/rust.yml/badge.svg?branch=main)](https://github.com/omit2c/Synapse/actions/workflows/rust.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-467666)](LICENSE)

**Where does checkout happen, and what breaks if I change it?**

Synapse is a local-first code navigation project for developers and coding agents. The goal is to index a codebase once, then answer questions like this with a short path through the relevant functions, contracts and tests. A new session should be able to pick up that path and check whether the code has changed.

![The explorer traces a checkout form in a made-up shop. The line from the form over submitOrder to the post function is lit, and its source is shown on the right.](docs/assets/explorer.png)

*[The explorer](docs/explorer.md) on the made-up shop in `fixtures/shop`.*

## What works today

The local service registers source directories and worktrees, finds the checkout that contains a path, keeps a file index that follows edits, and answers authenticated requests on `127.0.0.1`. See [running the local service](docs/local.md). For TypeScript and TSX the index also records imports, calls, JSX use, exports and the gaps it cannot resolve; see [React and TypeScript analysis](docs/analyzers/react.md). It follows exported SAP sources from a Fiori model through OData, CDS and RAP to ABAP and its tables; see [SAP analysis](docs/analyzers/sap.md).

```sh
cargo run -- init path/to/project
cargo run -- serve
```

The [Rust library](src/lib.rs) looks up an exact symbol in a set of source locations supplied by the caller. It isolates working trees, rejects stale snapshot requests and returns unique locations ordered by path and line. The caller is responsible for authorization.

Code queries are available from the command line, over HTTP and through an MCP adapter; see [queries](docs/query.md). People write notes and features on facts, and share them through Git as files under `.synapse/knowledge/`; see [records](docs/knowledge.md). A browser view of the code map is described in [the explorer](docs/explorer.md). Analysis of other languages is on the [roadmap](docs/roadmap.md).

## Try the lookup

With Rust and Cargo installed, run the lookup tests. Cargo downloads the locked dependencies on the first run.

```sh
git clone https://github.com/omit2c/Synapse.git
cd Synapse
cargo test --locked --test scope
```

The [four tests](tests/scope.rs) cover two worktrees containing the same symbol, stale requests, obsolete rows and duplicate locations. To inspect just the worktree case, run `cargo test --locked isolates_worktrees`.

## Where this is going

- **For developers** — Follow a feature from a UI action to its implementation. The first examples cover React and an offline SAP Fiori, OData and RAP flow.
- **For agents** — Ask for context within a token budget, then expand individual source ranges. Carry verified findings between Codex and Claude Code sessions.
- **For teams** — Connect contracts across repositories and see when separate tasks affect the same dependency. Sharing will be optional.

We plan to measure token use and answer accuracy against ordinary repository search before publishing savings claims.

[Roadmap](docs/roadmap.md) · [Contributing](CONTRIBUTING.md) · [Report a vulnerability](SECURITY.md) · [MIT license](LICENSE)
