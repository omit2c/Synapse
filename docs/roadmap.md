# Roadmap

The first milestone is a working path from a question to a source line and back to a later session. The checkboxes track capabilities demonstrated in this repository.

## 1. Local demonstration

- [x] Look up supplied symbol locations within one checkout and snapshot.
- [x] Register local projects and isolate working trees in an authenticated loopback service.
- [x] Index changed files into SQLite and preserve human corrections when the index changes.
- [x] Trace a React checkout across imports. Trace an offline Fiori request through OData, CDS and RAP to ABAP.
- [x] Expose the same scoped context through a CLI and Model Context Protocol (MCP). Count the serialized response against a requested token budget.
- [x] Explore the graph and its supporting source ranges through a map of stations and lines or a keyboard-accessible outline.
- [x] Hand off a task between Codex and Claude Code, change a file and flag the stale evidence on resume.

## 2. Local release

Extend deep analysis to JavaScript, TypeScript, React, Python, Rust, Swift and ABAP. Add structural analysis for data definitions, manifests, infrastructure and contracts. Follow interfaces into other projects and show gaps when the evidence runs out.

Keep the index local by default. Make conversation imports, agent enrichment, SAP MCP metadata and selective Git exports opt-in. Test both direct and T3 Code agent workflows. Compare feature discovery, impact analysis and handover against conventional search on the same revision. Report incorrect answers and setup cost alongside token counts.

Target macOS, Windows and Linux on Intel/AMD 64-bit and ARM64, plus Docker on both architectures. CI results describe the runners tested so far.

## 3. Optional team service

Share selected records under workspace and project permissions. Keep personal notes private. Show ownership separately from current activity, expire inactive reservations and explain overlapping work through the affected dependency.

## Future decisions

Direct SAP connectivity, built-in model providers, local inference, a desktop shell and agent orchestration each need their own scope and permissions review.
