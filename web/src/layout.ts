// Positions and labels for the map. Pure functions of the answer: the same answer gives the same
// positions, because every random choice is seeded from an id.

import type { Gap, Group, Link, MapBody, Node, Answer, Unresolved } from "./api";

export type Kind = "folder" | "file" | "outside" | "fact" | "stop";
export type Vec = [number, number, number];
export type Bounds = { minX: number; minY: number; maxX: number; maxY: number };

export type Cell = {
  /** The selection value: a path or a fact key. Stops use "stop:N". */
  id: string;
  kind: Kind;
  label: string;
  facts: number;
  radius: number;
  arms: number;
  hub: boolean;
  pos: Vec;
};

export type Edge = { from: number; to: number; count: number; possible: boolean };

/** `view` names the place the model is for, so the map frames it once per view. */
export type Model = { view: string; cells: Cell[]; edges: Edge[]; bounds: Bounds };

export function hash(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

/** mulberry32: a small seeded generator. */
export function random(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function shortName(key: string): string {
  const cut = key.lastIndexOf("#");
  return key.slice(cut >= 0 ? cut + 1 : key.lastIndexOf("/") + 1);
}

export function pathLabel(id: string, within: string): string {
  const prefix = within ? `${within}/` : "";
  return id.startsWith(prefix) ? id.slice(prefix.length) : id;
}

export function clip(text: string, max = 30): string {
  return text.length <= max ? text : `…${text.slice(text.length - max + 1)}`;
}

export function parentOf(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? "" : path.slice(0, cut);
}

/** The file an `at` value (`path:4-6`) points into. */
export function fileOf(at: string): string {
  return at.slice(0, at.lastIndexOf(":"));
}

// Force layout: linked places pull together, every pair pushes apart, z is flattened.
const STEPS = 240;
const REST = 2.6;
const SPRING = 0.4;
const REPEL = 1.2;
const FLAT = 0.33;

function relax(ids: string[], links: Link[]): Vec[] {
  const n = ids.length;
  const spread = Math.sqrt(Math.max(n, 1)) * REST;
  const pos: Vec[] = ids.map((id) => {
    const next = random(hash(id));
    return [(next() - 0.5) * 2 * spread, (next() - 0.5) * 2 * spread, (next() - 0.5) * 2 * REST * FLAT];
  });
  for (let step = 0; step < STEPS; step++) {
    const heat = 1 - step / STEPS;
    const force: Vec[] = pos.map(() => [0, 0, 0]);
    for (let i = 0; i < n; i++) {
      for (let j = i + 1; j < n; j++) {
        const d: Vec = [pos[i][0] - pos[j][0], pos[i][1] - pos[j][1], pos[i][2] - pos[j][2]];
        const dist = Math.max(Math.hypot(d[0], d[1], d[2]), 0.05);
        const push = REPEL / (dist * dist);
        for (let k = 0; k < 3; k++) {
          const f = (d[k] / dist) * push;
          force[i][k] += f;
          force[j][k] -= f;
        }
      }
    }
    for (const link of links) {
      const d: Vec = [0, 0, 0];
      for (let k = 0; k < 3; k++) d[k] = pos[link.to][k] - pos[link.from][k];
      const dist = Math.max(Math.hypot(d[0], d[1], d[2]), 0.05);
      const pull = (dist - REST) * SPRING * (1 + 0.5 * Math.log2(1 + link.count));
      for (let k = 0; k < 3; k++) {
        const f = (d[k] / dist) * pull;
        force[link.from][k] += f;
        force[link.to][k] -= f;
      }
    }
    for (let i = 0; i < n; i++) {
      for (let k = 0; k < 3; k++) {
        const pull = force[i][k] - pos[i][k] * 0.01;
        const move = Math.max(-0.8, Math.min(0.8, pull * heat * (k === 2 ? FLAT : 1)));
        pos[i][k] += move;
      }
    }
  }
  return pos;
}

/** Shown places first, relaxed. Places outside sit on a ring, in the order of the places they link to. */
function place(shown: string[], outside: string[], links: Link[]): Vec[] {
  const n = shown.length;
  const inner = relax(
    shown,
    links.filter((link) => link.from < n && link.to < n),
  );
  let reach = 2;
  for (const p of inner) reach = Math.max(reach, Math.hypot(p[0], p[1]));
  const angle = outside.map((id, k) => {
    let x = 0;
    let y = 0;
    let weight = 0;
    for (const link of links) {
      const other = link.from === n + k ? link.to : link.to === n + k ? link.from : -1;
      if (other < 0 || other >= n) continue;
      x += inner[other][0] * link.count;
      y += inner[other][1] * link.count;
      weight += link.count;
    }
    return weight > 0 ? Math.atan2(y, x) : (hash(id) / 4294967296) * 2 * Math.PI - Math.PI;
  });
  const order = outside.map((_, k) => k).sort((a, b) => angle[a] - angle[b] || a - b);
  const rim: Vec[] = outside.map(() => [0, 0, 0]);
  order.forEach((k, rank) => {
    const a =
      outside.length === 1 ? angle[k] : -Math.PI + ((rank + 0.5) * 2 * Math.PI) / outside.length;
    rim[k] = [Math.cos(a) * (reach + 3), Math.sin(a) * (reach + 3), 0];
  });
  return [...inner, ...rim];
}

function cell(id: string, kind: Kind, label: string, facts: number, pos: Vec, hub = false): Cell {
  const log = Math.log2(1 + facts);
  const base =
    kind === "outside"
      ? 0.24
      : kind === "stop"
        ? 0.2
        : kind === "fact"
          ? 0.42
          : 0.36 + 0.15 * log;
  const arms =
    kind === "outside" ? 3 : kind === "stop" ? 0 : kind === "fact" ? 5 : Math.min(24, Math.max(2, facts));
  return { id, kind, label: clip(label), facts, radius: hub ? base * 1.5 : base, arms, hub, pos };
}

function edgeOf(link: Link): Edge {
  return { from: link.from, to: link.to, count: link.count, possible: link.possible === true };
}

function finish(view: string, cells: Cell[], edges: Edge[]): Model {
  const bounds: Bounds = { minX: 0, minY: 0, maxX: 0, maxY: 0 };
  cells.forEach((c, i) => {
    const [x, y] = c.pos;
    if (i === 0 || x < bounds.minX) bounds.minX = x;
    if (i === 0 || x > bounds.maxX) bounds.maxX = x;
    if (i === 0 || y < bounds.minY) bounds.minY = y;
    if (i === 0 || y > bounds.maxY) bounds.maxY = y;
  });
  return { view, cells, edges, bounds };
}

/** A folder: its groups, then the places outside it. */
export function folderModel(body: MapBody, view: string): Model {
  const groups: Group[] = body.groups ?? [];
  const pos = place(
    groups.map((g) => g.id),
    body.outside,
    body.links,
  );
  const cells = [
    ...groups.map((g, i) =>
      cell(g.id, g.kind, pathLabel(g.id, body.within), g.facts, pos[i]),
    ),
    ...body.outside.map((id, k) => cell(id, "outside", id, 0, pos[groups.length + k])),
  ];
  return finish(view, cells, body.links.map(edgeOf));
}

/** A file: its facts, then the places outside it. */
export function fileModel(body: MapBody, view: string): Model {
  const items = body.items ?? [];
  const pos = place(
    items.map((item) => item.key),
    body.outside,
    body.links,
  );
  const cells = [
    ...items.map((item, i) => cell(item.key, "fact", shortName(item.key), 0, pos[i])),
    ...body.outside.map((id, k) => cell(id, "outside", id, 0, pos[items.length + k])),
  ];
  return finish(view, cells, body.links.map(edgeOf));
}

export type TraceRow = {
  key: string;
  side: "subject" | "uses" | "usedBy";
  depth: number;
  parent: number;
  item?: Node;
  stop?: Unresolved;
};

export type Trace = { rows: TraceRow[]; model: Model; gaps: Gap[] };

const COLUMN = 4.4;
const ROW = 2.1;

/**
 * The subject in the middle. What it uses runs to the right by depth, what uses it runs to the left.
 * Each column is ordered by the position of its parents, so lines rarely cross.
 */
export function traceModel(explore: Answer, impact: Answer | null, view: string): Trace {
  const rows: TraceRow[] = [];
  const seen = new Map<string, number>();
  const subject = explore.items[0];
  rows.push({ key: subject.key, side: "subject", depth: 0, parent: -1, item: subject });
  seen.set(subject.key, 0);

  const walk = (answer: Answer, side: "uses" | "usedBy") => {
    const slot: number[] = [0];
    answer.items.forEach((item, index) => {
      if (index === 0) return;
      const known = seen.get(item.key);
      if (known !== undefined) {
        slot[index] = known;
        return;
      }
      const from = item.from !== undefined && item.from < index ? item.from : 0;
      const parent = slot[from];
      rows.push({ key: item.key, side, depth: rows[parent].depth + 1, parent, item });
      seen.set(item.key, rows.length - 1);
      slot[index] = rows.length - 1;
    });
    for (const stop of answer.unresolved ?? []) {
      const parent = slot[stop.from] ?? 0;
      rows.push({
        key: `stop:${rows.length}`,
        side,
        depth: rows[parent].depth + 1,
        parent,
        stop,
      });
    }
  };
  walk(explore, "uses");
  if (impact) walk(impact, "usedBy");

  const ys: number[] = rows.map(() => 0);
  const deepest = Math.max(0, ...rows.map((row) => row.depth));
  for (let depth = 1; depth <= deepest; depth++) {
    for (const side of ["uses", "usedBy"] as const) {
      const column = rows
        .map((_, index) => index)
        .filter((index) => rows[index].side === side && rows[index].depth === depth);
      column.sort((a, b) => ys[rows[a].parent] - ys[rows[b].parent] || a - b);
      column.forEach((index, rank) => {
        ys[index] = (rank - (column.length - 1) / 2) * ROW;
      });
    }
  }

  const cells = rows.map((row, index) => {
    const x = row.side === "uses" ? row.depth * COLUMN : row.side === "usedBy" ? -row.depth * COLUMN : 0;
    const pos: Vec = [x, ys[index], 0];
    if (row.stop) {
      return cell(row.key, "stop", `stops here · ${shortName(row.stop.to)}`, 0, pos);
    }
    return cell(row.key, "fact", shortName(row.key), 0, pos, row.side === "subject");
  });
  const edges: Edge[] = [];
  rows.forEach((row, index) => {
    if (row.parent < 0) return;
    const possible = row.item?.ambiguous === true;
    // An arrow points at what is used: "uses" rows hang on their parent, "usedBy" rows point at it.
    edges.push(
      row.side === "usedBy"
        ? { from: index, to: row.parent, count: 1, possible }
        : { from: row.parent, to: index, count: 1, possible },
    );
  });

  const gaps = new Map<string, Gap>();
  for (const gap of [...(explore.gaps ?? []), ...(impact?.gaps ?? [])]) {
    gaps.set(`${gap.at}\u0000${gap.reason}`, gap);
  }
  return { rows, model: finish(view, cells, edges), gaps: [...gaps.values()] };
}

// Label placement. Labels never overlap one another; the most important ones are placed first.
// A label that finds no room is hidden, except the selected or hovered one, which is kept on screen.

export type Spot = { id: string; text: string; x: number; y: number; r: number; rank: number };
export type Placed = { id: string; text: string; left: number; top: number; rank: number };

const LABEL_HEIGHT = 18;
const GAP = 4;

export function placeLabels(
  spots: Spot[],
  width: number,
  height: number,
  measure: (text: string) => number,
): Placed[] {
  const order = [...spots].sort((a, b) => b.rank - a.rank || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  const taken: { l: number; t: number; r: number; b: number }[] = [];
  const placed: Placed[] = [];
  for (const spot of order) {
    const w = measure(spot.text) + 12;
    const h = LABEL_HEIGHT;
    const candidates: [number, number][] = [
      [spot.x + spot.r + 6, spot.y - h / 2],
      [spot.x - spot.r - 6 - w, spot.y - h / 2],
      [spot.x - w / 2, spot.y + spot.r + 4],
      [spot.x - w / 2, spot.y - spot.r - 4 - h],
    ];
    const overlaps = (l: number, t: number, b: { l: number; t: number; r: number; b: number }) =>
      l < b.r + GAP && b.l < l + w + GAP && t < b.b + GAP && b.t < t + h + GAP;
    const free = ([l, t]: [number, number]) =>
      l >= 4 &&
      t >= 4 &&
      l + w <= width - 4 &&
      t + h <= height - 4 &&
      !taken.some((b) => overlaps(l, t, b));
    let at = candidates.find(free);
    if (!at && spot.rank >= 2) {
      const [l, t] = candidates[0];
      at = [Math.max(4, Math.min(l, width - w - 4)), Math.max(4, Math.min(t, height - h - 4))];
    }
    if (!at) continue;
    taken.push({ l: at[0], t: at[1], r: at[0] + w, b: at[1] + h });
    placed.push({ id: spot.id, text: spot.text, left: at[0], top: at[1], rank: spot.rank });
  }
  return placed;
}
