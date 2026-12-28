# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Developers who work in a codebase they do not fully know, often together with coding agents such as Codex and Claude Code. They open the explorer next to their editor to see how the parts of a project hang together, and then follow one part to its source.

## Product Purpose

Synapse indexes a local project and answers how its parts are linked, down to the source line. The explorer is the part people look at. The first thing it must answer is: how does all of this hang together?

## Positioning

Every link can be traced to the lines it comes from. Links that were confirmed and links that are only possible are kept apart, and the page says where the evidence ends.

## Operating Context

Runs on the developer's own computer as a loopback service. No account, no outside requests: fonts, scripts and images come from the service itself. Agents use the same index through MCP and the command line.

## Capabilities and Constraints

- Four views: a folder, a file, a trace of what a fact uses and what uses it, and the route between two facts.
- At most 60 entries and 12 outside places per view.
- Read only. It never changes project files.
- Words used in the product: checkout, workspace, fact, link, gap, trace, stale, possible.

## Brand Commitments

- The name is Synapse. The explorer does not depict nerve cells.
- The map reads like a transit map: small cards as stations, lines between them. Lines differ by how they are drawn, not by colour.

## Evidence on Hand

The made-up projects in `fixtures/` (a shop and a SAP shipping app). There are no customers, testimonials or measured savings to quote.

## Product Principles

1. Show what is known and mark what is not.
2. The outline and the map always show the same entries.
3. From any entry, the source is one step away.
4. Quiet by default. Emphasis belongs to what the user selected.

## Accessibility & Inclusion

Everything on the map can also be reached in the outline with the keyboard and a screen reader. Reduced motion is respected. No meaning is carried by colour alone.
