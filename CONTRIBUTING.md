# Contributing to Synapse

A small example of a lookup that returns the wrong location is especially useful. Open an issue with synthetic inputs, what you expected and what happened. For a new analyzer, include one relationship it should find and one plausible match it should reject.

Check the [roadmap](docs/roadmap.md) and discuss significant changes before starting a large patch. Use [private reporting](SECURITY.md) for security issues.

## Local checks

Use stable Rust with rustfmt and Clippy. Run these commands from the repository root.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

For a bug fix, first add a test that reproduces the problem. Keep the patch focused and update the documentation if behavior changes. Include the commands you ran and any platforms you could not check.

Only submit code and fixtures you have permission to publish. Use fictional paths, system names and identifiers. Keep credentials, private code, conversation histories, local indexes and SAP exports out of commits, logs and screenshots.
