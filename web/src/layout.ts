// The line plan: stations in columns, and one line per station that branches to what it uses. The
// same answer gives the same plan.

import type { Gap, Group, Link, MapBody, Node, Answer, Unresolved } from "./api";

export type Kind = "folder" | "file" | "outside" | "fact" | "stop";
export type Point = [number, number];

export type Station = {
  /** The selection value: a path or a fact key. Stops use "stop:N". */
  id: string;
  kind: Kind;
  label: string;
  meta: string;
  /** In a trace, the station that leads here. -1 for the subject and outside a trace. */
  parent: number;
  x: number;
  y: number;
  w: number;
};

/**
 * `data` is a link that moves data. `why` says in words where the link comes from. `points` runs from the user to the used. In a crowded
 * plan only the `main` lines show until a station is chosen.
 */
export type Line = { main: boolean; from: number; to: number; count: number; possible: boolean; data: boolean; why: string; points: Point[] };

/** `view` names the place the model shows, so the map frames it once per place. */
export type Model = { view: string; stations: Station[]; lines: Line[]; loose: Point | null; width: number; height: number };

export function shortName(key: string): string {
  const cut = key.lastIndexOf("#");
  return key.slice(cut >= 0 ? cut + 1 : key.lastIndexOf("/") + 1);
}

/** `ERP · ` for a fact of that SAP system, and nothing for a system without a name or other code. */
export function systemLabel(key: string): string {
  const system = /^sap:([^/]+)\//.exec(key)?.[1] ?? ".";
  return system === "." ? "" : `${system} · `;
}

/** Whether a link moves data. The service decides by the same rule, `moves_data` in `graph.rs`. */
function movesData(via: string | undefined, user: string): boolean {
  return ["binds", "exposes", "projects", "reads", "writes"].includes(via ?? "") || user.startsWith("fiori:");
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

/** Fitting stops here: a plan that needs less is cut off instead, so its names stay readable. */
export const FIT_MIN = 0.55;
export const STATION_HEIGHT = 48;
const PASSAGE = 10;
const ROW_GAP = 20;
const TRACK = 12;
const GUTTER = 26;
/** Links that run back, or stay in their column, use ports of their own beside the middle one. */
const BACK_PORT = 13;

type Draft = Omit<Station, "x" | "y" | "w">;
type DraftLine = Omit<Line, "points" | "main">;

const pen = document.createElement("canvas").getContext("2d");

/** The system font differs from computer to computer, so the text is measured, not guessed. */
function measure(text: string, font: string): number {
  if (!pen) return text.length * 8;
  pen.font = `${font} ${getComputedStyle(document.body).fontFamily}`;
  return pen.measureText(text).width;
}

/** Wide enough for the name at the smallest size a plan is fitted to, where names take more of the card. */
function widthOf({ label, meta }: Draft): number {
  const name = measure(label, "500 13px");
  return Math.ceil(Math.min(280, Math.max(112, name / FIT_MIN + 20, name + 58, measure(meta, "11px") + 58)));
}

/**
 * The lines a crowded plan shows at first: the heaviest ones that connect everything, then the next
 * heaviest up to the limit.
 */
function mainOf(count: number, lines: DraftLine[], limit: number): boolean[] {
  const group = Array.from({ length: count }, (_, at) => at);
  const find = (at: number): number => (group[at] === at ? at : (group[at] = find(group[at])));
  const main: boolean[] = lines.map(() => false);
  const order = lines.map((_, index) => index).sort((a, b) => lines[b].count - lines[a].count || a - b);
  let shown = 0;
  for (const index of order) {
    const [a, b] = [find(lines[index].from), find(lines[index].to)];
    if (a === b) continue;
    group[a] = b;
    main[index] = true;
    shown++;
  }
  for (const index of order) {
    if (shown >= limit) break;
    if (main[index]) continue;
    main[index] = true;
    shown++;
  }
  return main;
}

/**
 * What is used stands to the right of what uses it. Where two use each other, the side with more links
 * decides. A link that would close a circle is left out here and runs backward later. A station that
 * uses nothing moves next to the last one that uses it.
 */
function columnsOf(count: number, lines: DraftLine[]): number[] {
  const uses: number[][] = Array.from({ length: count }, () => []);
  const total = new Map<string, number>();
  for (const { from, to, count: links } of lines) total.set(`${from}>${to}`, (total.get(`${from}>${to}`) ?? 0) + links);
  for (const { from, to } of lines) {
    if (total.get(`${from}>${to}`)! >= (total.get(`${to}>${from}`) ?? 0)) uses[from].push(to);
  }
  const height: number[] = Array(count).fill(-1);
  const open = new Set<number>();
  const visit = (at: number): number => {
    if (height[at] >= 0) return height[at];
    open.add(at);
    let most = 0;
    for (const next of uses[at]) if (!open.has(next)) most = Math.max(most, visit(next) + 1);
    open.delete(at);
    return (height[at] = most);
  };
  for (let at = 0; at < count; at++) visit(at);
  const top = Math.max(...height);
  const column = height.map((h) => top - h);
  for (let at = 0; at < count; at++) {
    const users = lines.filter((line) => line.to === at).map((line) => column[line.from]);
    if (uses[at].length === 0 && users.length > 0) column[at] = Math.max(...users) + 1;
  }
  return column;
}

/** Splits a column with too many stations, so the plan stays about as wide as a screen. */
function fold(column: number[]): number[] {
  const most = Math.max(5, Math.ceil(Math.sqrt(2.8 * column.length)));
  const folded: number[] = Array(column.length).fill(0);
  let next = 0;
  for (const value of [...new Set(column)].sort((a, b) => a - b)) {
    const members = column.map((_, at) => at).filter((at) => column[at] === value);
    const parts = Math.ceil(members.length / most);
    members.forEach((at, rank) => (folded[at] = next + Math.floor((rank * parts) / members.length)));
    next += parts;
  }
  return folded;
}

/** Shares the stations out evenly, in the same order, where circles and chains would make a long thin plan. */
function gather(column: number[]): number[] {
  const across = Math.max(4, Math.ceil(Math.sqrt(column.length / 3)));
  if (new Set(column).size <= across) return column;
  const order = column.map((_, at) => at).sort((a, b) => column[a] - column[b] || a - b);
  const gathered: number[] = [];
  order.forEach((at, rank) => (gathered[at] = Math.floor((rank * across) / order.length)));
  return gathered;
}

/** A place in a column: a station, or the passage of a line that runs on to a later column. */
type Slot = { column: number; station: number; y: number; h: number };
/**
 * All links that leave a station the same way share one line up to where they branch: "on" to later
 * columns, "back" to earlier ones, or "beside" in its own column, where they end on the right side too.
 */
type Way = "on" | "back" | "beside";
type Wire = { root: number; way: Way; ends: number[]; slots: Map<number, number> };
type Arc = { left: number; right: number; wire: number };
const pair = (a: number, b: number) => `${a}:${b}`;

const mean = (values: number[]) => values.reduce((sum, value) => sum + value, 0) / values.length;

/** Moves the slots of a column as close to where they want to be as their order and size allow. */
function settle(ids: number[], slots: Slot[], wanted: (id: number) => number) {
  let offset = 0;
  const offsets: number[] = [];
  const blocks: { sum: number; weight: number; size: number }[] = [];
  ids.forEach((id, rank) => {
    if (rank > 0) {
      const before = slots[ids[rank - 1]];
      // Two lines side by side need less room than a station does.
      offset += (before.h + slots[id].h) / 2 + (before.station < 0 && slots[id].station < 0 ? 2 : before.station < 0 || slots[id].station < 0 ? 8 : ROW_GAP);
    }
    offsets.push(offset);
    // A passage pulls harder: a long line should run straight.
    const weight = slots[id].station < 0 ? 4 : 1;
    blocks.push({ sum: (wanted(id) - offset) * weight, weight, size: 1 });
    while (blocks.length > 1) {
      const [a, b] = blocks.slice(-2);
      if (a.sum / a.weight <= b.sum / b.weight) break;
      blocks.splice(-2, 2, { sum: a.sum + b.sum, weight: a.weight + b.weight, size: a.size + b.size });
    }
  });
  let rank = 0;
  for (const block of blocks) {
    for (let k = 0; k < block.size; k++, rank++) slots[ids[rank]].y = block.sum / block.weight + offsets[rank];
  }
}

function plan(view: string, drafts: Draft[], links: DraftLine[], given?: number[]): Model {
  const stations: Station[] = drafts.map((draft) => ({ ...draft, x: 0, y: 0, w: widthOf(draft) }));
  const lines = links.filter((line) => line.from !== line.to);
  const linked = stations.map((_, at) => at).filter((at) => given || lines.some((line) => line.from === at || line.to === at));
  const position = new Map(linked.map((at, k) => [at, k]));
  const local = lines.map((line) => ({ ...line, from: position.get(line.from)!, to: position.get(line.to)! }));
  const crowded = !given && lines.length > 2 * linked.length;
  const main = crowded ? mainOf(linked.length, local, Math.round(1.2 * linked.length)) : lines.map(() => true);
  const track = crowded ? 7 : TRACK;
  // The main lines alone decide where a station stands.
  const guiding = local.filter((_, index) => main[index]);
  const column = linked.length > 0 ? fold(given ?? gather(columnsOf(linked.length, guiding))) : [];
  const last = Math.max(-1, ...column);

  // Slots 0 to linked.length - 1 are the stations; passages follow.
  const slots: Slot[] = linked.map((at, k) => ({ column: column[k], station: at, y: 0, h: STATION_HEIGHT }));
  const wires: Wire[] = [];
  const wireOf = local.map(({ from, to }) => {
    const way: Way = column[from] < column[to] ? "on" : column[from] > column[to] ? "back" : "beside";
    const [root, end] = way === "back" ? [to, from] : [from, to];
    let index = wires.findIndex((wire) => wire.root === root && wire.way === way);
    if (index < 0) index = wires.push({ root, way, ends: [], slots: new Map() }) - 1;
    wires[index].ends.push(end);
    return index;
  });
  const arcs: Arc[] = [];
  wires.forEach((wire, index) => {
    if (wire.way === "beside") {
      for (const end of new Set(wire.ends)) arcs.push({ left: wire.root, right: end, wire: index });
      return;
    }
    const reach = Math.max(...wire.ends.map((end) => column[end]));
    let left = wire.root;
    for (let c = column[wire.root] + 1; c <= reach; c++) {
      for (const end of new Set(wire.ends)) if (column[end] === c) arcs.push({ left, right: end, wire: index });
      if (c === reach) break;
      const passage = slots.push({ column: c, station: -1, y: 0, h: PASSAGE }) - 1;
      wire.slots.set(c, passage);
      arcs.push({ left, right: passage, wire: index });
      left = passage;
    }
  });
  const before: number[][] = slots.map(() => []);
  const after: number[][] = slots.map(() => []);
  const guided = new Set(guiding.flatMap(({ from, to }) => [pair(from, to), pair(to, from)]));
  for (const { left, right, wire } of arcs) {
    if (slots[left].column === slots[right].column) continue;
    // The passages of a line follow its stations; a station follows its main lines only.
    const { root, ends } = wires[wire];
    const matters = slots[right].station >= 0 ? guided.has(pair(root, right)) : ends.some((end) => guided.has(pair(root, end)));
    if (!matters) {
      if (slots[left].station < 0) after[left].push(right);
      if (slots[right].station < 0) before[right].push(left);
      continue;
    }
    after[left].push(right);
    before[right].push(left);
  }

  // Order each column by the middle of its neighbours, forth and back, so that lines rarely cross.
  const columns = Array.from({ length: last + 1 }, (_, c) => slots.map((_, id) => id).filter((id) => slots[id].column === c));
  const rank: number[] = slots.map(() => 0);
  const note = (ids: number[]) => ids.forEach((id, k) => (rank[id] = (k + 0.5) / ids.length));
  columns.forEach(note);
  const forth = columns.map((_, c) => c);
  const sweeps = [forth, [...forth].reverse()];
  for (let round = 0; round < 12; round++) {
    const near = round % 2 === 0 ? before : after;
    for (const c of sweeps[round % 2]) {
      const want = new Map(columns[c].map((id) => [id, near[id].length > 0 ? mean(near[id].map((n) => rank[n])) : rank[id]]));
      columns[c].sort((a, b) => want.get(a)! - want.get(b)!);
      note(columns[c]);
    }
  }
  for (const ids of columns) settle(ids, slots, () => 0);
  for (let round = 0; round < 12; round++) {
    const near = round >= 10 ? null : round % 2 === 0 ? before : after;
    for (const c of sweeps[round % 2]) {
      settle(columns[c], slots, (id) => {
        const others = near ? near[id] : [...before[id], ...after[id]];
        return others.length > 0 ? mean(others.map((n) => slots[n].y)) : slots[id].y;
      });
    }
  }

  // Between two columns every line that turns gets its own track.
  const shift = { on: 0, back: BACK_PORT, beside: -BACK_PORT };
  const portY = (slot: number, wire: number) => slots[slot].y + (slots[slot].station >= 0 ? shift[wires[wire].way] : 0);
  const trackX: Map<number, number>[] = [];
  let x = 0;
  columns.forEach((ids, c) => {
    const width = Math.max(24, ...ids.map((id) => (slots[id].station < 0 ? 0 : stations[slots[id].station].w)));
    for (const id of ids) if (slots[id].station >= 0) stations[slots[id].station].x = x;
    x += width;
    const turning = [...new Set(arcs.filter((arc) => slots[arc.left].column === c).map((arc) => arc.wire))].map((wire) => {
      const own = arcs.filter((arc) => arc.wire === wire && slots[arc.left].column === c);
      const start = portY(own[0].left, wire);
      const ends = own.map((arc) => portY(arc.right, wire));
      return { wire, start, lo: Math.min(start, ...ends), hi: Math.max(start, ...ends), down: mean(ends) > start, track: 0 };
    });
    // Lines that go down turn later the higher they start, lines that go up the lower they start.
    turning.sort((a, b) => Number(b.down) - Number(a.down) || (a.down ? b.start - a.start : a.start - b.start));
    turning.forEach((one, k) => {
      for (const other of turning.slice(0, k)) {
        if (one.lo < other.hi + track && other.lo < one.hi + track) one.track = Math.max(one.track, other.track + 1);
      }
    });
    trackX[c] = new Map(turning.map(({ wire, track: step }) => [wire, x + GUTTER + step * track]));
    if (c < last || turning.length > 0) x += 2 * GUTTER + Math.max(0, ...turning.map((one) => one.track)) * track;
  });

  const routed: Line[] = lines.map((line, index) => {
    const wire = wires[wireOf[index]];
    const end = wire.way === "back" ? local[index].from : local[index].to;
    const own = { ...line, main: main[index] };
    const points: Point[] = [];
    let slot = wire.root;
    const root = stations[linked[wire.root]];
    points.push([root.x + root.w, portY(slot, wireOf[index])]);
    if (wire.way === "beside") {
      const turn = trackX[column[end]].get(wireOf[index])!;
      const target = stations[linked[end]];
      points.push([turn, portY(slot, wireOf[index])], [turn, portY(end, wireOf[index])], [target.x + target.w, portY(end, wireOf[index])]);
      return { ...own, points };
    }
    for (let c = column[wire.root]; c < column[end]; c++) {
      const next = c + 1 === column[end] ? end : wire.slots.get(c + 1)!;
      const turn = trackX[c].get(wireOf[index])!;
      const [y, to] = [points[points.length - 1][1], portY(next, wireOf[index])];
      // A small step at the end is left out: the line enters its station just off the middle.
      if (next !== end || Math.abs(to - y) > 9) points.push([turn, y], [turn, to]);
      slot = next;
    }
    points.push([stations[linked[end]].x, points[points.length - 1][1]]);
    return { ...own, points: wire.way === "back" ? points.reverse() : points };
  });

  // Everything starts at 0, 0. Stations without a line stand in rows below the plan.
  const top = Math.min(0, ...slots.map((slot) => slot.y - slot.h / 2));
  slots.forEach((slot) => slot.station >= 0 && (stations[slot.station].y = slot.y - STATION_HEIGHT / 2 - top));
  for (const line of routed) line.points = line.points.map(([px, py]) => [px, py - top]);
  let height = linked.length > 0 ? Math.max(...slots.map((slot) => slot.y + slot.h / 2)) - top : 0;
  let width = x;
  let loose: Point | null = null;
  const rest = stations.filter((_, at) => !position.has(at));
  if (rest.length > 0) {
    if (linked.length > 0) {
      height += 72;
      loose = [0, height - 26];
    }
    const cell = Math.max(...rest.map((station) => station.w));
    const step = cell + ROW_GAP;
    const across = Math.max(1, Math.min(rest.length, Math.max(Math.floor((width + ROW_GAP) / step), Math.ceil(Math.sqrt(rest.length / 2)))));
    rest.forEach((station, k) => {
      station.w = cell;
      station.x = (k % across) * step;
      station.y = height + Math.floor(k / across) * (STATION_HEIGHT + ROW_GAP);
    });
    width = Math.max(width, across * step - ROW_GAP);
    height += Math.ceil(rest.length / across) * (STATION_HEIGHT + ROW_GAP) - ROW_GAP;
  }
  return { view, stations, lines: routed, loose, width, height };
}

/** The line as an SVG path. Its corners are round. */
export function pathOf(points: Point[], radius = 10): string {
  const turns = points.filter((p, i) => {
    if (i === 0 || i === points.length - 1) return true;
    const [a, b] = [points[i - 1], points[i + 1]];
    return !(a[1] === p[1] && p[1] === b[1]) && !(a[0] === p[0] && p[0] === b[0]);
  });
  let d = `M${turns[0]}`;
  for (let i = 1; i < turns.length - 1; i++) {
    const [a, p, b] = [turns[i - 1], turns[i], turns[i + 1]];
    const before = Math.hypot(p[0] - a[0], p[1] - a[1]);
    const after = Math.hypot(b[0] - p[0], b[1] - p[1]);
    const r = Math.min(radius, before / 2, after / 2);
    if (r < 0.5) continue;
    const toward = (q: Point, length: number): Point => [p[0] + ((q[0] - p[0]) * r) / length, p[1] + ((q[1] - p[1]) * r) / length];
    d += ` L${toward(a, before)} Q${p} ${toward(b, after)}`;
  }
  return `${d} L${turns[turns.length - 1]}`;
}

function counted(count: number, one: string): string {
  return `${count} ${count === 1 ? one : `${one}s`}`;
}

function linesOf(links: Link[], stations: Draft[]): DraftLine[] {
  return links.map((link) => ({
    from: link.from,
    to: link.to,
    count: link.count,
    possible: link.possible === true,
    data: link.data === true,
    why: `${stations[link.from].label} ${link.possible ? "possibly uses" : "uses"} ${stations[link.to].label}, ${counted(link.count, "link")}${link.data ? ", moves data" : ""}`,
  }));
}

function outsideOf(ids: string[]): Draft[] {
  return ids.map((id) => ({ id, kind: "outside", label: clip(id), meta: "outside", parent: -1 }));
}

/** A folder: its groups, then the places outside it. */
export function folderModel(body: MapBody, view: string): Model {
  const groups: Group[] = body.groups ?? [];
  const stations: Draft[] = [
    ...groups.map((g): Draft => {
      const meta = [counted(g.facts, "fact")];
      if (g.kind === "folder") meta.unshift(counted(g.files, "file"));
      if (g.gaps > 0) meta.push(counted(g.gaps, "gap"));
      return { id: g.id, kind: g.kind, label: clip(pathLabel(g.id, body.within)), meta: meta.join(" · "), parent: -1 };
    }),
    ...outsideOf(body.outside),
  ];
  return plan(view, stations, linesOf(body.links, stations));
}

/** A file: its facts, then the places outside it. */
export function fileModel(body: MapBody, view: string): Model {
  const items = body.items ?? [];
  const stations: Draft[] = [
    ...items.map((item): Draft => ({ id: item.key, kind: "fact", label: clip(shortName(item.key)), meta: item.kind, parent: -1 })),
    ...outsideOf(body.outside),
  ];
  return plan(view, stations, linesOf(body.links, stations));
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

/**
 * The subject in the middle. What it uses runs to the right by depth, what uses it runs to the left.
 * A fact that is on both sides, as in circular code, is shown on both.
 */
export function traceModel(explore: Answer, impact: Answer | null, view: string): Trace {
  const rows: TraceRow[] = [];
  // One key can be in two files, so the place is part of the identity.
  const place = (item: Node) => `${item.key}\u0000${item.at}`;
  const subject = explore.items[0];
  rows.push({ key: subject.key, side: "subject", depth: 0, parent: -1, item: subject });

  const walk = (answer: Answer, side: "uses" | "usedBy") => {
    const seen = new Map([[place(subject), 0]]);
    const slot: number[] = [0];
    answer.items.forEach((item, index) => {
      if (index === 0) return;
      const known = seen.get(place(item));
      if (known !== undefined) {
        slot[index] = known;
        return;
      }
      const from = item.from !== undefined && item.from < index ? item.from : 0;
      const parent = slot[from];
      rows.push({ key: item.key, side, depth: rows[parent].depth + 1, parent, item });
      seen.set(place(item), rows.length - 1);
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

  const stations: Draft[] = rows.map((row) => {
    const { parent } = row;
    if (row.stop) return { id: row.key, kind: "stop", label: "stops here", meta: clip(`to ${shortName(row.stop.to)}`), parent };
    const item = row.item as Node;
    return { id: row.key, kind: "fact", label: clip(shortName(row.key)), meta: clip(`${item.kind} · ${shortName(fileOf(item.at))}`, 36), parent };
  });
  const lines: DraftLine[] = [];
  rows.forEach((row, index) => {
    if (row.parent < 0) return;
    // A line points at what is used: "uses" rows hang on their parent, "usedBy" rows point at it.
    const [from, to] = row.side === "usedBy" ? [index, row.parent] : [row.parent, index];
    const possible = row.item?.ambiguous === true;
    const via = row.stop?.via ?? row.item?.via;
    const seen = row.stop?.seen ?? row.item?.seen;
    const target = row.stop ? shortName(row.stop.to) : stations[to].label;
    lines.push({
      from,
      to,
      count: 1,
      possible,
      data: movesData(via, rows[from].key),
      why: `${stations[from].label} ${possible ? "possibly uses" : "uses"} ${target}${via ? ` · ${via}` : ""}${seen ? `, seen in ${seen}` : ""}`,
    });
  });
  const columns = rows.map((row) => (row.side === "usedBy" ? -row.depth : row.depth));

  const gaps = new Map<string, Gap>();
  for (const gap of [...(explore.gaps ?? []), ...(impact?.gaps ?? [])]) {
    gaps.set(`${gap.at}\u0000${gap.reason}`, gap);
  }
  return { rows, model: plan(view, stations, lines, columns), gaps: [...gaps.values()] };
}
