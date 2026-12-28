---
name: Synapse explorer
description: A project drawn as a quiet line plan
colors:
  ground: "#fafafb"
  panel: "#ffffff"
  tint: "#f1f2f5"
  ink: "#12151e"
  muted: "#5a6070"
  rule: "#dfe1e7"
  dot: "#d3d6de"
  line: "#4a5060"
  many: "#9298a7"
  quiet: "#d0d3db"
  error: "#a8261b"
typography:
  title:
    fontFamily: "system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "20px"
    fontWeight: 600
    lineHeight: 1.3
    letterSpacing: "-0.015em"
  body:
    fontFamily: "system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: 1.5
  label:
    fontFamily: "system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "13px"
    fontWeight: 500
  code:
    fontFamily: "ui-monospace, Menlo, Consolas, monospace"
    fontSize: "12.5px"
    lineHeight: 1.65
rounded:
  control: "8px"
  overlay: "12px"
components:
  button-primary:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.panel}"
    rounded: "{rounded.control}"
    padding: "8px 14px"
  station:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.ink}"
    rounded: "{rounded.control}"
    height: "48px"
  station-chosen:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.panel}"
---

# Design System: Synapse explorer

## Overview

A transit plan of a codebase. The page is light because it stands next to an editor in daylight, and quiet because the user's selection should be the loudest thing on it. It does not depict nerve cells, and it does not draw a cloud of dots.

## Colors

Ink and cool greys. There is no accent colour. Red is for errors only. Meaning is never carried by colour alone.

- **Ink** is for text, the primary button, lit lines and the chosen station.
- **Line** is for lines at rest, **many** for lines when all of a crowded plan show, **quiet** for lines that step back behind a selection.

## Typography

One system sans, because the service loads no outside fonts. Monospace is for code, keys and paths. Names on the map keep at least 13 px on the screen at every zoom.

## Layout

A left column of 320 px with name, search and outline. The map takes the rest. Details open as a column of 420 px on the right, or as a sheet below 900 px. In the map, columns run from left to right: what uses stands left, what is used stands right.

## Elevation & Depth

Flat, with 1 px borders. Only overlays have a shadow and then no border: search results and the sheet on a phone.

## Shapes

8 px corners on controls and stations, 12 px on overlays. Lines run at right angles with corners of 10 px.

## Components

- **Station:** a card with an icon, a name and one line of facts. Dashed border: outside the view, or where the evidence stops. Ink border: on the lit way. Inverted: chosen.
- **Line:** solid is confirmed, dashed is possible, heavier is more links. A double track moves data, a single one is any other use. A ring marks where it leaves, an arrowhead what it uses. A line never runs behind a station it does not serve.
- **List row:** the chosen one has a tinted ground and an ink border.
- **Record:** a note or feature as text, with its facts as buttons, its state in words, and its Edit, Forget and Still true buttons; its form opens in place below them.
- **Knowledge view:** a panel in the map's place with three parts, To review, Not shared yet and Shared; two versions stand side by side from 900 px.
- **Knowledge button:** a full-width secondary button under the search, with the number of records to review in words.

## Do's and Don'ts

- **Do** tell lines apart by stroke.
- **Do** show less in a crowded plan and say so.
- **Don't** add an accent colour, a gradient or a glow.
- **Don't** let the map show something that the outline does not list.
