# Synapse

Run `cargo test --locked --offline` to check the local evidence lookup.

The caller supplies an authorized checkout and its current snapshot. The lookup
returns exact symbol matches sorted by relative path and one-based start line.
A mismatched snapshot returns StaleSnapshot. The library does not read a project
or provide a server at this milestone.
