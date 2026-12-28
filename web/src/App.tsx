// The page: the address holds the view, the outline and the map show the same data, and the detail
// panel shows the selection. Everything the service returns is shown as text.

import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import {
  ApiError,
  get,
  register,
  type Answer,
  type Checkout,
  type Gap,
  type Group,
  type Knowledge,
  type MapBody,
  type Node,
  type Source,
  type Status,
} from "./api";
import { fileModel, fileOf, folderModel, parentOf, shortName, systemLabel, traceModel, type Model, type Trace } from "./layout";
import { fileSections, folderSections, Outline, pickerSections, reachLines, routeSections, traceSections, type Row, type Section } from "./Outline";
import { DetailPanel, type Block, type Detail } from "./Source";
import { KnowledgeView, type Ctx } from "./Review";
import { Icon } from "./icons";
import MapView from "./Map";

const RELOADED = "The code changed. This view was reloaded.";
const NONE: never[] = [];

// Class lists that repeat in this file.
const NOTICE = "m-0 rounded-lg bg-tint px-3 py-2 text-[13px]";
const CENTER = "mx-auto grid h-full w-full max-w-[520px] content-center justify-items-start gap-4 overflow-auto px-5 py-10";
const STAGE = "relative grid h-full min-h-0 grid-rows-[auto_minmax(0,1fr)] max-tablet:grid-cols-[minmax(0,1fr)] max-tablet:grid-rows-[auto_45%_minmax(0,1fr)] max-tablet:[grid-template-areas:'head'_'map'_'outline']";
const STAGE_CLOSED = "grid-cols-[320px_minmax(0,1fr)] [grid-template-areas:'head_map'_'outline_map']";
const STAGE_OPEN = "grid-cols-[320px_minmax(0,1fr)_420px] max-desk:grid-cols-[280px_minmax(0,1fr)_360px] [grid-template-areas:'head_map_detail'_'outline_map_detail']";
const DETAIL = "detail min-h-0 min-w-0 overflow-auto border-l border-rule bg-panel [grid-area:detail] max-tablet:absolute max-tablet:inset-x-0 max-tablet:bottom-0 max-tablet:z-[3] max-tablet:max-h-[48%] max-tablet:rounded-t-xl max-tablet:border-l-0 max-tablet:shadow-[0_-8px_32px_rgba(18,21,30,0.16)]";
const WORDMARK = "text-[17px]/none font-semibold tracking-[-0.02em]";
const CRUMB = "not-first:before:mr-1 not-first:before:text-muted not-first:before:content-['/']";
const CRUMB_LINK = "text-muted no-underline [overflow-wrap:anywhere] hover:text-ink hover:underline underline-offset-3 aria-[current=page]:font-medium aria-[current=page]:text-ink";

/**
 * With `to` the trace is a route that ends there. `data` leaves only the links that move data.
 * `review` puts the knowledge view in place of the map.
 */
type View = { c: string | null; in: string; at: string | null; trace: string | null; to: string | null; data: boolean; review: boolean };

function readView(): View {
  const params = new URLSearchParams(location.hash.slice(1));
  return {
    c: params.get("c") || null,
    in: params.get("in") ?? "",
    at: params.get("at") || null,
    trace: params.get("trace") || null,
    to: params.get("to") || null,
    data: params.get("links") === "data",
    review: params.get("review") === "1",
  };
}

function hashOf(view: Partial<View>): string {
  const params = new URLSearchParams();
  if (view.c) params.set("c", view.c);
  if (view.in) params.set("in", view.in);
  if (view.at) params.set("at", view.at);
  if (view.trace) params.set("trace", view.trace);
  if (view.trace && view.to) params.set("to", view.to);
  if (view.data) params.set("links", "data");
  if (view.review) params.set("review", "1");
  const text = params.toString();
  return text ? `#${text}` : "";
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function blockOf(source: Source): Block {
  const match = /:(\d+)(?:-\d+)?$/.exec(source.at);
  const text = source.source.endsWith("\n") ? source.source.slice(0, -1) : source.source;
  return { start: match ? Number(match[1]) : 1, lines: text.split("\n") };
}

function nameOf(root: string): string {
  return root.split(/[\\/]/).filter(Boolean).pop() ?? root;
}

type Place = { kind: "folder" | "file" | "outside"; group?: Group };

type Content = {
  model: Model | null;
  sections: Section[];
  facts: Map<string, { node: Node; reach: string[] }>;
  places: Map<string, Place>;
  tracing: boolean;
};

type MapData = { c: string; data: boolean; body: MapBody };
/** A route is in `explore` and has no `impact`. */
type TraceData = { c: string; q: string; to: string | null; data: boolean; explore: Answer; impact: Answer | null };

function emptyTrace(message: string): Content {
  return {
    model: null,
    sections: [{ heading: "Trace", rows: [], text: [message] }],
    facts: new Map(),
    places: new Map(),
    tracing: true,
  };
}

/** What the outline and the map show for the view. Null while its data is still on the way. */
function contentOf(view: View, map: MapData | null, traces: TraceData | null): Content | null {
  if (view.trace) {
    if (!traces || traces.c !== view.c || traces.q !== view.trace || traces.to !== view.to) return null;
    const key = `${view.c}|trace|${view.trace}|${view.to}|${traces.data}`;
    const { explore, impact } = traces;
    if (view.to && (explore.items.length === 0 || explore.items[0].ambiguous)) return { ...emptyTrace(""), sections: routeSections(explore) };
    if (explore.items.length === 0) return emptyTrace("No fact has this name or key.");
    if (explore.items.every((item) => item.ambiguous && item.from === undefined)) {
      return {
        model: null,
        sections: pickerSections(explore.items),
        facts: new Map(explore.items.map((node) => [node.key, { node, reach: reachLines(node) }])),
        places: new Map(),
        tracing: true,
      };
    }
    const trace: Trace = traceModel(explore, impact, key);
    const facts = new Map<string, { node: Node; reach: string[] }>();
    for (const row of trace.rows) {
      if (!row.item) continue;
      // ponytail: the address selects by key, so a key in two files opens the first one listed.
      const known = facts.get(row.key);
      if (!known) facts.set(row.key, { node: row.item, reach: reachLines(row.item) });
      else if (known.node.at === row.item.at) known.reach.push(...reachLines(row.item));
    }
    return { model: trace.model, sections: view.to ? routeSections(explore) : traceSections(trace, explore, impact), facts, places: new Map(), tracing: true };
  }
  // The map of the folder before is shown until the new one arrives, but never that of another checkout.
  if (!map || map.c !== view.c) return null;
  const body = map.body;
  const key = `${view.c}|in|${body.within}|${map.data}`;
  if (body.items) {
    return {
      model: fileModel(body, key),
      sections: fileSections(body),
      facts: new Map(body.items.map((node) => [node.key, { node, reach: [] }])),
      places: new Map<string, Place>(body.outside.map((id): [string, Place] => [id, { kind: "outside" }])),
      tracing: false,
    };
  }
  const groups = body.groups ?? [];
  return {
    model: folderModel(body, key),
    sections: folderSections(body),
    facts: new Map(),
    places: new Map<string, Place>([
      ...groups.map((group): [string, Place] => [group.id, { kind: group.kind, group }]),
      ...body.outside.map((id): [string, Place] => [id, { kind: "outside" }]),
    ]),
    tracing: false,
  };
}

export function App() {
  const [view, setView] = useState<View>(readView);
  const viewRef = useRef(view);
  const [status, setStatus] = useState<Status | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [failedOpen, setFailedOpen] = useState(false);
  const [notice, setNotice] = useState("");
  const [fitSignal, setFitSignal] = useState(0);
  const [focus, setFocus] = useState<{ key: string | null; tick: number }>({ key: null, tick: 0 });
  const [reloads, setReloads] = useState(0);
  const reloading = useRef(false);
  const climbing = useRef(false);
  const pollNow = useRef<() => void>(() => undefined);
  const searchRef = useRef<HTMLInputElement>(null);

  const navigate = useCallback((patch: Partial<View>, replace = false) => {
    const previous = viewRef.current;
    // A new trace, or none, ends the route. Choosing a fact or a folder leaves the knowledge view.
    const leaves = "in" in patch || "trace" in patch || "at" in patch;
    const next: View = {
      ...previous,
      ...("trace" in patch ? { to: null } : {}),
      ...(leaves && !("review" in patch) ? { review: false } : {}),
      ...patch,
    };
    const moved =
      next.c !== previous.c ||
      next.in !== previous.in ||
      next.trace !== previous.trace ||
      next.to !== previous.to ||
      next.data !== previous.data ||
      next.review !== previous.review;
    const url = `${location.pathname}${location.search}${hashOf(next)}`;
    if (replace || !moved) history.replaceState(null, "", url);
    else history.pushState(null, "", url);
    viewRef.current = next;
    setView(next);
    setNotice("");
    setFailedOpen(false);
  }, []);

  const focusOn = useCallback((key: string | null) => setFocus((previous) => ({ key, tick: previous.tick + 1 })), []);

  const reload = useCallback(() => {
    if (reloading.current) return;
    reloading.current = true;
    setReloads((count) => count + 1);
    setNotice(RELOADED);
  }, []);

  useEffect(() => {
    const onPop = () => {
      const next = readView();
      viewRef.current = next;
      setView(next);
      setFailedOpen(false);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  // Status: every second while something indexes, every five seconds otherwise, never while hidden.
  useEffect(() => {
    let alive = true;
    let timer = 0;
    const schedule = (ms: number) => {
      window.clearTimeout(timer);
      timer = window.setTimeout(tick, ms);
    };
    const tick = async () => {
      if (document.hidden) return;
      try {
        const next = await get<Status>("status", {});
        if (!alive) return;
        setStatus(next);
        setProblem(null);
        const indexing = next.checkouts.some((checkout) => checkout.index?.state === "indexing");
        schedule(indexing ? 1000 : 5000);
      } catch (error) {
        if (!alive) return;
        const signedOut = error instanceof ApiError && error.status === 401;
        setProblem(signedOut ? "signed-out" : errorText(error));
        schedule(5000);
      }
    };
    pollNow.current = () => {
      window.clearTimeout(timer);
      void tick();
    };
    const onVisible = () => {
      if (!document.hidden) pollNow.current();
    };
    document.addEventListener("visibilitychange", onVisible);
    void tick();
    return () => {
      alive = false;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  const checkouts = useMemo(() => status?.checkouts ?? [], [status]);
  const current: Checkout | undefined = checkouts.find((checkout) => checkout.id === view.c) ?? checkouts[0];
  const root = current?.root ?? "";
  const workspace = current?.workspace ?? "";
  const snapshot = current?.index?.snapshot ?? "";

  useEffect(() => {
    if (current && view.c !== current.id) navigate({ c: current.id }, true);
  }, [current, view.c, navigate]);

  useEffect(() => {
    document.title = view.in ? `${view.in} · Synapse` : "Synapse";
  }, [view.in]);

  // Records are read once per checkout and state of the code, and again after every write and when the
  // page is shown again. The shared files are read by the service on each read, so nothing is watched.
  // ponytail: every read returns all records of the checkout. Upgrade path: ask only for the records of the selected fact.
  const currentId = current?.id ?? null;
  const [knowledgeTick, setKnowledgeTick] = useState(0);
  const bump = useCallback(() => setKnowledgeTick((count) => count + 1), []);
  const [knowledge, setKnowledge] = useState<{ c: string; data: Knowledge } | null>(null);
  const [knowledgeError, setKnowledgeError] = useState<string | null>(null);
  const knowledgeButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (currentId === null) return;
    const controller = new AbortController();
    get<Knowledge>("knowledge", { path: root, workspace }, controller.signal)
      .then((data) => {
        if (controller.signal.aborted) return;
        setKnowledge({ c: currentId, data });
        setKnowledgeError(null);
      })
      .catch((error: unknown) => {
        if (!controller.signal.aborted) setKnowledgeError(errorText(error));
      });
    return () => controller.abort();
  }, [currentId, root, workspace, snapshot, knowledgeTick]);

  useEffect(() => {
    const onVisible = () => {
      if (!document.hidden) bump();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, [bump]);

  const data = useMemo(() => (knowledge && knowledge.c === currentId ? knowledge.data : null), [knowledge, currentId]);
  const records = data?.records ?? NONE;
  const incoming = data?.incoming ?? NONE;
  const invalid = data?.invalid ?? NONE;
  const toReview = incoming.length + invalid.length;

  const ctx: Ctx = {
    root,
    workspace,
    onChanged: bump,
    onNotice: setNotice,
    onGo: (file, key) => navigate({ in: file, trace: null, at: key }),
  };

  const mapKey = current && !view.trace ? JSON.stringify([current.id, root, workspace, view.in, view.data, snapshot, reloads]) : null;
  const [mapData, setMapData] = useState<MapData | null>(null);
  const [mapError, setMapError] = useState<string | null>(null);

  useEffect(() => {
    if (!current || mapKey === null) return;
    const controller = new AbortController();
    const within = view.in;
    const { data } = view;
    get<MapBody>("map", { path: root, workspace, within, links: data ? "data" : undefined }, controller.signal)
      .then((body) => {
        if (controller.signal.aborted) return;
        reloading.current = false;
        setMapError(null);
        setMapData({ c: current.id, data, body });
        if (body.within !== within) {
          // A folder that holds one folder is shown as the folder inside it. Going up keeps climbing.
          const climb = climbing.current && within !== "" && body.within.startsWith(`${within}/`);
          navigate({ in: climb ? parentOf(within) : body.within, review: viewRef.current.review }, true);
        } else {
          climbing.current = false;
        }
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        if (error instanceof ApiError && error.status === 404 && within !== "") {
          navigate({ in: "", at: null, review: viewRef.current.review }, true);
        } else if (error instanceof ApiError && (error.status === 409 || error.status === 410)) {
          if (reloading.current) setMapError(errorText(error));
          else reload();
        } else {
          setMapError(errorText(error));
        }
      });
    return () => controller.abort();
    // The key holds every input of the request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mapKey]);

  const traceKey = current && view.trace ? JSON.stringify([current.id, root, workspace, view.trace, view.to, view.data, snapshot, reloads]) : null;
  const [traceData, setTraceData] = useState<TraceData | null>(null);
  const [traceError, setTraceError] = useState<string | null>(null);

  useEffect(() => {
    if (!current || traceKey === null || !view.trace) return;
    const controller = new AbortController();
    // Depth 8 is the shortest that reaches the SAP table in the shipping fixture; the guide's 3 stops above it.
    const args = { path: root, workspace, q: view.trace, budget: 7500, depth: 8, links: view.data ? "data" : undefined };
    const { to } = view;
    const answers: Promise<[Answer, Answer | null]> = to
      ? get<Answer>("route", { ...args, depth: undefined, to }, controller.signal).then((route) => [route, null])
      : Promise.all([
          get<Answer>("explore", args, controller.signal),
          // Its lists of ends and files come first and are not shown here, so it gets room of its own.
          get<Answer>("impact", { ...args, budget: 12000 }, controller.signal),
        ]);
    answers
      .then(([explore, impact]) => {
        if (controller.signal.aborted) return;
        reloading.current = false;
        setTraceError(null);
        setTraceData({ c: current.id, q: args.q, to, data: view.data, explore, impact });
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        if (error instanceof ApiError && (error.status === 409 || error.status === 410)) {
          if (reloading.current) setTraceError(errorText(error));
          else reload();
        } else {
          setTraceError(errorText(error));
        }
      });
    return () => controller.abort();
    // The key holds every input of the request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [traceKey]);

  const fresh = useMemo(() => contentOf(view, mapData, traceData), [view, mapData, traceData]);
  // While a trace loads, the view it was opened from stays.
  const [kept, setKept] = useState<{ c: string | null; content: Content } | null>(null);
  useEffect(() => {
    if (fresh) setKept({ c: view.c, content: fresh });
  }, [fresh, view.c]);
  const content = fresh ?? (kept && kept.c === view.c ? kept.content : null);
  const settled = view.trace ? fresh !== null : mapData?.c === view.c && mapData.body.within === view.in;

  const selectedFact = view.at ? content?.facts.get(view.at) ?? null : null;
  const handle = selectedFact?.node.handle ?? null;
  const [source, setSource] = useState<{ handle: string; blocks: Block[]; more: string | null; error: string | null } | null>(null);

  // A handle is good for one state of the code. Loading the view again brings new ones, but only once
  // per state: until the index has caught up with an edit, new handles are refused as well.
  const refused = useRef("");
  const snapshotRef = useRef(snapshot);
  useEffect(() => {
    snapshotRef.current = snapshot;
  }, [snapshot]);
  const sourceProblem = useCallback((error: unknown): string => {
    if (!(error instanceof ApiError && (error.status === 409 || error.status === 410))) return errorText(error);
    const state = `${viewRef.current.c}|${viewRef.current.at}|${snapshotRef.current}`;
    if (refused.current !== state) {
      refused.current = state;
      reload();
    }
    return "The code changed and is not indexed yet.";
  }, [reload]);

  useEffect(() => {
    if (!handle) return;
    const controller = new AbortController();
    get<Source>("expand", { handle, budget: 2000 }, controller.signal)
      .then((found) => {
        if (controller.signal.aborted) return;
        reloading.current = false;
        setSource({ handle, blocks: [blockOf(found)], more: found.next ?? null, error: null });
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        setSource({ handle, blocks: [], more: null, error: sourceProblem(error) });
      });
    return () => controller.abort();
  }, [handle, sourceProblem]);

  const showMore = async () => {
    const more = source?.more;
    if (!more) return;
    // Another fact may be selected, or the button pressed twice, before the answer is here.
    const add = (change: (previous: NonNullable<typeof source>) => typeof source) =>
      setSource((previous) => (previous?.more === more ? change(previous) : previous));
    try {
      const found = await get<Source>("expand", { handle: more, budget: 2000 });
      add((previous) => ({ ...previous, blocks: [...previous.blocks, blockOf(found)], more: found.next ?? null }));
    } catch (error) {
      add((previous) => ({ ...previous, error: sourceProblem(error) }));
    }
  };

  // The gaps of the selected fact come from a shallow explore of it. Its records come from the knowledge.
  const factKey = selectedFact ? view.at : null;
  const [facts, setFacts] = useState<{ key: string; gaps: Gap[] } | null>(null);

  useEffect(() => {
    if (!factKey || !root) return;
    const controller = new AbortController();
    get<Answer>("explore", { path: root, workspace, q: factKey, budget: 2000, depth: 1 }, controller.signal)
      .then((answer) => {
        if (controller.signal.aborted) return;
        setFacts({ key: factKey, gaps: (answer.gaps ?? []).filter((gap) => gap.from === 0) });
      })
      .catch(() => undefined); // The panel shows the source without them.
    return () => controller.abort();
  }, [factKey, root, workspace, snapshot, reloads]);

  const detail: Detail | null = useMemo(() => {
    if (failedOpen && current?.index) {
      return { type: "failed", errors: current.index.errors, failed: current.index.failed };
    }
    if (!view.at || !content) return null;
    const fact = content.facts.get(view.at);
    if (fact) {
      const blocks = source && source.handle === fact.node.handle ? source : null;
      const info = facts && facts.key === view.at ? facts : null;
      return {
        type: "fact",
        key: view.at,
        node: fact.node,
        reach: fact.reach,
        blocks: blocks ? blocks.blocks : null,
        sourceError: blocks?.error ?? null,
        more: Boolean(blocks?.more),
        records: records.filter((record) => record.about.some((about) => about.key === view.at)),
        features: records.filter((record) => record.kind === "feature"),
        gaps: info?.gaps ?? [],
        tracing: content.tracing,
        subject: view.trace === view.at && !view.to,
      };
    }
    const place = content.places.get(view.at);
    if (place) return { type: "place", id: view.at, kind: place.kind, group: place.group };
    return null;
  }, [failedOpen, current, view.at, view.trace, view.to, content, source, facts, records]);

  const closeDetail = useCallback(() => {
    const previous = viewRef.current;
    if (!previous.at && !failedOpen) return;
    navigate({ at: null }, true);
    if (previous.at) focusOn(previous.at);
  }, [failedOpen, navigate, focusOn]);

  const openReview = useCallback(() => {
    navigate({ review: true, at: null });
    bump();
  }, [navigate, bump]);

  // Escape closes the view and gives the focus back to the button that opened it.
  const closeReview = useCallback(() => {
    navigate({ review: false });
    knowledgeButton.current?.focus();
  }, [navigate]);

  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (target && (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))) return;
      if (event.key === "/") {
        event.preventDefault();
        searchRef.current?.focus();
      } else if (event.key === "f") {
        setFitSignal((count) => count + 1);
      } else if (event.key === "Escape") {
        if (viewRef.current.review) closeReview();
        else closeDetail();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [closeDetail, closeReview]);

  const onSelectRow = (row: Row) => navigate({ at: row.key }, true);

  const onOpenRow = (row: Row) => {
    if (row.kind === "fact") {
      navigate({ trace: row.key, at: row.key });
      focusOn(row.key);
    } else {
      climbing.current = false;
      navigate({ in: row.key, at: null });
      focusOn(null);
    }
  };

  const onBack = () => {
    const previous = viewRef.current;
    if (previous.trace && previous.to) {
      navigate({ to: null, at: previous.trace });
      focusOn(previous.trace);
      return;
    }
    if (previous.trace) {
      navigate({ trace: null, at: previous.trace });
      focusOn(previous.trace);
      return;
    }
    if (previous.in === "") return;
    climbing.current = true;
    navigate({ in: parentOf(previous.in), at: null });
    focusOn(previous.in);
  };

  const onPick = (id: string, double: boolean) => {
    if (!content) return;
    if (content.places.has(id)) {
      const place = content.places.get(id);
      if (place?.kind === "outside" || double) {
        climbing.current = false;
        navigate({ in: id, at: null });
      } else {
        navigate({ at: id }, true);
      }
      return;
    }
    if (content.facts.has(id)) {
      if (double) navigate({ trace: id, at: id });
      else navigate({ at: id }, true);
    }
  };

  // Search
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ hits: Node[]; note: string } | null>(null);
  /** The fact a route starts from, while the search is asked for its end. */
  const [routeFrom, setRouteFrom] = useState<string | null>(null);
  const hits = (found?.hits ?? []).filter((hit) => routeFrom === null || hit.kind !== "file");
  const [active, setActive] = useState(0);

  useEffect(() => {
    const text = query.trim();
    if (!current || text === "") {
      setFound(null);
      return;
    }
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      get<Answer>("find", { path: root, workspace, q: text, budget: 2000 }, controller.signal)
        .then((answer) => {
          if (controller.signal.aborted) return;
          const count = answer.items.length;
          setFound({ hits: answer.items, note: count === 0 ? "No results" : `${count} ${count === 1 ? "result" : "results"}` });
          setActive(0);
        })
        .catch((error: unknown) => {
          if (!controller.signal.aborted) setFound({ hits: [], note: errorText(error) });
        });
    }, 200);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
    // The checkout and snapshot are part of the question.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, root, workspace, snapshot]);

  const choose = (hit: Node) => {
    setQuery("");
    setFound(null);
    const file = fileOf(hit.at);
    if (routeFrom !== null) {
      setRouteFrom(null);
      navigate({ trace: routeFrom, to: hit.key, at: null });
      focusOn(null);
    } else if (hit.kind === "file") {
      climbing.current = false;
      navigate({ in: file, at: null, trace: null });
      focusOn(null);
    } else {
      navigate({ in: file, at: hit.key, trace: null });
      focusOn(hit.key);
    }
  };

  const onSearchKey = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActive((index) => Math.max(0, Math.min(index + 1, hits.length - 1)));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActive((index) => Math.max(index - 1, 0));
    } else if (event.key === "Enter" && hits[active]) {
      event.preventDefault();
      choose(hits[active]);
    } else if (event.key === "Escape") {
      setQuery("");
      setFound(null);
      setRouteFrom(null);
    }
  };

  const loadError = view.trace ? traceError : mapError;
  const failedCount = current?.index?.failed ?? 0;
  const crumbParts = view.in ? view.in.split("/") : [];
  const crumbs = [
    { label: current ? nameOf(current.root) : "", path: "" },
    ...crumbParts.map((part, index) => ({ label: part, path: crumbParts.slice(0, index + 1).join("/") })),
  ];
  const registered = (checkout: Checkout) => {
    setAdding(false);
    setStatus((previous) => (previous ? { ...previous, checkouts: [...previous.checkouts.filter((c) => c.id !== checkout.id), { ...checkout, index: null }] } : previous));
    navigate({ c: checkout.id, in: "", at: null, trace: null });
    pollNow.current();
  };

  const signedOut = problem === "signed-out";
  const showRegister = !signedOut && status !== null && (checkouts.length === 0 || adding);

  const signedIn = !signedOut && status !== null && !showRegister && current;

  return (
    <div className="h-full">
      {signedOut && (
        <main className={CENTER}>
          <span className={WORDMARK}>Synapse</span>
          <p className="m-0">Signed out. Run <code className="rounded bg-tint px-1.5 py-0.5 font-mono text-[13px]">synapse login</code> and open the link it prints.</p>
        </main>
      )}
      {!signedOut && status === null && (
        <main className={CENTER}>
          <span className={WORDMARK}>Synapse</span>
          <p className="m-0 text-muted">{problem ?? "Loading."}</p>
        </main>
      )}
      {showRegister && (
        <main className={CENTER}>
          <span className={WORDMARK}>Synapse</span>
          {problem && <p className={NOTICE}>{problem}</p>}
          <Register first={checkouts.length === 0} onDone={registered} onCancel={checkouts.length > 0 ? () => setAdding(false) : undefined} />
        </main>
      )}
      {signedIn && (
        <div className={`${STAGE} ${detail ? STAGE_OPEN : STAGE_CLOSED}`}>
          <header className="grid gap-3 border-r border-rule px-4 pt-4 pb-3 [grid-area:head] max-tablet:border-r-0 max-tablet:border-b">
            <div className="flex min-h-8 items-center gap-2">
              <span className={`${WORDMARK} mr-auto`}>Synapse</span>
              {checkouts.length > 1 && (
                <select
                  aria-label="Checkout"
                  className="min-w-0 max-w-[160px] rounded-lg border border-rule bg-panel px-2 py-1.5 text-[13px] hover:border-ink"
                  value={current.id}
                  onChange={(event) => {
                    setRouteFrom(null);
                    navigate({ c: event.target.value, in: "", at: null, trace: null });
                  }}
                >
                  {checkouts.map((checkout) => (
                    <option key={checkout.id} value={checkout.id}>
                      {nameOf(checkout.root)} · {checkout.workspace}
                    </option>
                  ))}
                </select>
              )}
              <button type="button" className="grid size-8 shrink-0 place-items-center rounded-lg border border-rule hover:border-ink" aria-label="Add folder" title="Add folder" onClick={() => setAdding(true)}>
                <Icon name="plus" />
              </button>
            </div>
            <div className="relative min-w-0">
              <Icon name="search" className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted" />
              <input
                ref={searchRef}
                className="field pl-8.5"
                type="search"
                role="combobox"
                aria-label={routeFrom === null ? "Find a fact or path" : `Route from ${shortName(routeFrom)} to`}
                aria-autocomplete="list"
                aria-expanded={hits.length > 0}
                aria-controls="results"
                aria-activedescendant={hits.length > 0 ? `result-${active}` : undefined}
                placeholder={routeFrom === null ? "Find a fact or path" : "Where does it end?"}
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={onSearchKey}
              />
              {hits.length > 0 && (
                <ul className="absolute top-full left-0 z-[5] mt-1.5 max-h-[60vh] w-[420px] max-w-[calc(100vw-32px)] overflow-auto rounded-xl bg-panel p-1.5 shadow-[0_8px_32px_rgba(18,21,30,0.18)]" role="listbox" id="results" aria-label="Search results">
                  {hits.map((hit, index) => (
                    <li
                      key={hit.handle}
                      id={`result-${index}`}
                      className="row"
                      role="option"
                      aria-selected={index === active}
                      onMouseDown={(event) => {
                        event.preventDefault();
                        choose(hit);
                      }}
                    >
                      <span className="block font-medium">{shortName(hit.key)}</span>
                      <small>
                        {systemLabel(hit.key)}
                        {hit.kind} · {hit.at}
                      </small>
                    </li>
                  ))}
                </ul>
              )}
              {found && hits.length === 0 && <p className="absolute top-full right-0 left-0 z-[5] m-0 mt-1.5 rounded-xl bg-panel px-3 py-2.5 text-muted shadow-[0_8px_32px_rgba(18,21,30,0.18)]">{found.note}</p>}
            </div>
            <button ref={knowledgeButton} type="button" className="secondary w-full aria-pressed:border-ink aria-pressed:bg-tint" aria-pressed={view.review} onClick={() => (view.review ? closeReview() : openReview())}>
              Knowledge{toReview > 0 ? ` · ${toReview} to review` : ""}
            </button>
            {routeFrom !== null && (
              <div className={`${NOTICE} flex items-center justify-between gap-3`}>
                <span className="min-w-0 [overflow-wrap:anywhere]">Route from {shortName(routeFrom)}. Search for its end.</span>
                <button type="button" className="underline underline-offset-3" onClick={() => setRouteFrom(null)}>
                  Cancel
                </button>
              </div>
            )}
            {problem && <p className={NOTICE} role="alert">{problem}</p>}
            {knowledgeError && <p className={NOTICE} role="alert">{knowledgeError}</p>}
            {current.index?.state === "indexing" && (
              <div className={`${NOTICE} grid gap-1.5`}>
                <span>
                  Indexing {current.index.done} of {current.index.total} files
                </span>
                <progress className="h-1.5 w-full" value={current.index.done} max={Math.max(current.index.total, 1)} />
              </div>
            )}
            {current.index?.state === "failed" && <p className={NOTICE}>Indexing failed: {current.index.error}</p>}
            {!current.index && <p className={NOTICE}>Waiting for the first index pass.</p>}
            {failedCount > 0 && (
              <button type="button" className={`${NOTICE} text-left hover:underline underline-offset-3`} onClick={() => setFailedOpen(true)}>
                {failedCount} {failedCount === 1 ? "file" : "files"} failed
              </button>
            )}
          </header>
          <div className="min-h-0 min-w-0 overflow-auto border-r border-rule px-4 pt-1 pb-10 [grid-area:outline] max-tablet:border-t max-tablet:border-r-0 max-tablet:pt-3">
            <nav aria-label="Breadcrumb">
              <ol className="mb-4 flex flex-wrap gap-x-1 gap-y-0.5 px-2.5 text-[13px] text-muted">
                {crumbs.map((crumb, index) => {
                  const last = index === crumbs.length - 1 && !view.at;
                  return (
                    <li key={`${index}-${crumb.path}`} className={CRUMB}>
                      <a
                        className={CRUMB_LINK}
                        href={hashOf({ ...view, in: crumb.path, at: null, trace: null })}
                        aria-current={last ? "page" : undefined}
                        onClick={(event) => {
                          event.preventDefault();
                          climbing.current = false;
                          navigate({ in: crumb.path, at: null, trace: null });
                        }}
                      >
                        {crumb.label}
                      </a>
                    </li>
                  );
                })}
                {view.at && content?.facts.has(view.at) && (
                  <li className={CRUMB}>
                    <a className={CRUMB_LINK} href={hashOf(view)} aria-current="page" onClick={(event) => event.preventDefault()}>
                      {shortName(view.at)}
                    </a>
                  </li>
                )}
              </ol>
            </nav>
            {notice && <p className={`${NOTICE} mb-3`} role="status">{notice}</p>}
            {loadError && <p className="text-error" role="alert">{loadError}</p>}
            {!content && !loadError && <p className="text-muted">Loading the map.</p>}
            {content && (
              <Outline
                sections={content.sections}
                selected={view.at}
                settled={settled}
                focus={focus}
                onSelect={onSelectRow}
                onOpen={onOpenRow}
                onBack={onBack}
              />
            )}
          </div>
          {!view.review && (
            <div className="relative min-h-0 min-w-0 overflow-hidden [grid-area:map]">
              <MapView model={content?.model ?? null} selected={view.at} fitSignal={fitSignal} data={view.data} onData={(data) => navigate({ data })} onPick={onPick} />
            </div>
          )}
          {view.review &&
            (data ? (
              <KnowledgeView records={records} incoming={incoming} invalid={invalid} ctx={ctx} close={closeReview} />
            ) : (
              <p className="m-0 p-5 text-muted [grid-area:map]">{knowledgeError ?? "Loading knowledge."}</p>
            ))}
          {detail && (
            <aside className={DETAIL} aria-label="Details">
              <DetailPanel
                detail={detail}
                ctx={ctx}
                onClose={closeDetail}
                onOpen={() => {
                  if (detail.type === "place") {
                    climbing.current = false;
                    navigate({ in: detail.id, at: null });
                    focusOn(null);
                  }
                }}
                onTrace={(key) => navigate({ trace: key, at: key })}
                onRoute={(key) => {
                  setRouteFrom(key);
                  searchRef.current?.focus();
                }}
                onOpenFile={(file, key) => navigate({ in: file, trace: null, at: key })}
                onMore={() => void showMore()}
              />
            </aside>
          )}
        </div>
      )}
      <p className="sr-only" role="status">
        {found?.note}
      </p>
    </div>
  );
}

function Register({ first, onDone, onCancel }: { first: boolean; onDone(checkout: Checkout): void; onCancel?(): void }) {
  const [root, setRoot] = useState("");
  const [workspace, setWorkspace] = useState("main");
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setSending(true);
    setError(null);
    try {
      onDone(await register(root.trim(), workspace.trim() || "main"));
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setSending(false);
    }
  };

  return (
    <section className="w-full">
      <h2 className="mb-1 text-[22px]/[1.25] font-semibold tracking-[-0.02em]">Add a folder</h2>
      <p className="mt-0 mb-5 text-muted">
        {first && "No folder is registered yet. "}Synapse indexes a folder on this computer. It does not run the project.
      </p>
      <form className="grid gap-4" onSubmit={submit}>
        <label className="grid gap-1.5 text-[13px] font-medium">
          Folder
          <input
            className="field text-[14px] font-normal"
            value={root}
            onChange={(event) => setRoot(event.target.value)}
            placeholder="/path/to/project"
            autoComplete="off"
            spellCheck={false}
            required
            autoFocus
          />
        </label>
        <label className="grid gap-1.5 text-[13px] font-medium">
          Workspace
          <input className="field text-[14px] font-normal" value={workspace} onChange={(event) => setWorkspace(event.target.value)} autoComplete="off" spellCheck={false} />
        </label>
        {error && <p className="m-0 text-error" role="alert">{error}</p>}
        <div className="mt-1 flex flex-wrap items-center gap-2">
          <button type="submit" className="primary" disabled={sending}>
            Register
          </button>
          {onCancel && (
            <button type="button" className="secondary" onClick={onCancel}>
              Cancel
            </button>
          )}
        </div>
      </form>
    </section>
  );
}
