// The map: the line plan of layout.ts as SVG lines under HTML stations. It repeats the outline for the
// eye and the pointer, so it is hidden from screen readers; its buttons are not.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent } from "react";
import { Icon } from "./icons";
import { FIT_MIN, pathOf, STATION_HEIGHT, type Line, type Model, type Point, type Station } from "./layout";

type View = { k: number; x: number; y: number };

type Props = {
  model: Model | null;
  selected: string | null;
  fitSignal: number;
  /** Only links that move data are shown. */
  data: boolean;
  onData(data: boolean): void;
  onPick(id: string, double: boolean): void;
};

const MIN = 0.3;
const MAX = 2;
const edgeOf = (w: number) => (w < 480 ? 16 : 40);
/** Room for the buttons and the key. */
const FOOT = 64;

const TOOL = "grid size-9 place-items-center rounded-lg border border-rule bg-panel text-ink hover:border-ink";

const clamp = (value: number, low: number, high: number) => Math.max(low, Math.min(high, value));

function fitted(model: Model, w: number, h: number): View {
  const EDGE = edgeOf(w);
  const k = clamp(Math.min((w - 2 * EDGE) / model.width, (h - EDGE - FOOT) / model.height), FIT_MIN, 1.15);
  // Centred when it fits, else from its beginning.
  const x = Math.max(EDGE, (w - model.width * k) / 2);
  const y = Math.max(EDGE, EDGE + (h - EDGE - FOOT - model.height * k) / 2);
  return { k, x, y };
}

function zoomed(view: View, factor: number, [px, py]: Point): View {
  const k = clamp(view.k * factor, MIN, MAX);
  return { k, x: px - ((px - view.x) * k) / view.k, y: py - ((py - view.y) * k) / view.k };
}

/** The smallest move that brings a station into view. */
function revealed(view: View, station: Station, w: number, h: number): View {
  const shift = (from: number, to: number, end: number) => (from < 16 ? 16 - from : to > end ? Math.max(16 - from, end - to) : 0);
  const left = view.x + station.x * view.k;
  const top = view.y + station.y * view.k;
  const dx = shift(left, left + station.w * view.k, w - 16);
  const dy = shift(top, top + STATION_HEIGHT * view.k, h - FOOT);
  return dx || dy ? { ...view, x: view.x + dx, y: view.y + dy } : view;
}

/** The lines to light: the way from the subject of a trace to the station, or all lines at it. */
function litLines(model: Model, id: string | null): Set<number> {
  const lit = new Set<number>();
  if (id === null) return lit;
  model.stations.forEach((station, at) => {
    if (station.id !== id) return;
    if (station.parent < 0) {
      model.lines.forEach((line, index) => (line.from === at || line.to === at) && lit.add(index));
      return;
    }
    for (let child = at; model.stations[child].parent >= 0; child = model.stations[child].parent) {
      const { parent } = model.stations[child];
      lit.add(model.lines.findIndex((line) => (line.from === child && line.to === parent) || (line.to === child && line.from === parent)));
    }
  });
  return lit;
}

/** Room for the arrowhead, which ends a line that moves data instead of lying on it. */
const HEAD = 9;

function trimmed(points: Point[]): Point[] {
  const [before, [x, y]] = points.slice(-2);
  return [...points.slice(0, -1), [x + (before[0] < x ? -HEAD : HEAD), y]];
}

const weightOf = (line: Line) => Math.min(3, 1.25 + 0.3 * Math.log2(line.count));

function Plan({ model, selected, hover, all }: { model: Model; selected: string | null; hover: string | null; all: boolean }) {
  const lit = useMemo(() => litLines(model, hover ?? selected), [model, hover, selected]);
  const ends = new Set([...lit].flatMap((index) => [model.lines[index].from, model.lines[index].to]));
  const paths = useMemo(() => model.lines.map((line) => pathOf(line.data ? trimmed(line.points) : line.points)), [model]);
  const rest = all && model.lines.some((line) => !line.main) ? "many" : "rest";
  // Dashed lines first, so that a confirmed line covers a possible one where they share a track. Lit ones last.
  const order = model.lines
    .map((_, index) => index)
    .filter((index) => all || model.lines[index].main || lit.has(index))
    .sort((a, b) => Number(lit.has(a)) - Number(lit.has(b)) || Number(model.lines[b].possible) - Number(model.lines[a].possible) || Number(model.lines[a].data) - Number(model.lines[b].data));
  return (
    <>
      <svg className="absolute top-0 left-0 overflow-visible" width={model.width} height={model.height} focusable="false">
        <defs>
          {["rest", "many", "quiet", "lit"].map((tone) => (
            <marker key={tone} id={`arrow-${tone}`} viewBox="0 0 8 8" markerWidth="9" markerHeight="9" refX="8" refY="4" orient="auto" markerUnits="userSpaceOnUse">
              <path className={`head-${tone}`} d="M0 0 8 4 0 8z" />
            </marker>
          ))}
          {["rest", "many", "quiet", "lit"].map((tone) => (
            <marker key={tone} id={`end-${tone}`} viewBox="0 0 8 8" markerWidth="9" markerHeight="9" refX="0" refY="4" orient="auto" markerUnits="userSpaceOnUse">
              <path className={`head-${tone}`} d="M0 0 8 4 0 8z" />
            </marker>
          ))}
        </defs>
        {order.map((index) => {
          const line = model.lines[index];
          const tone = lit.has(index) ? "lit" : lit.size > 0 ? "quiet" : rest;
          const width = weightOf(line) + (tone === "lit" ? 0.75 : 0);
          return (
            <g key={index} fill="none">
              <path
                className={`line-${tone}`}
                d={paths[index]}
                strokeWidth={line.data ? 2 * width + 2 : width}
                strokeDasharray={line.possible ? "5 5" : undefined}
                markerEnd={line.data ? undefined : `url(#arrow-${tone})`}
              />
              {line.data && <path data-moves="" d={paths[index]} stroke="var(--color-ground)" strokeWidth="2" markerEnd={`url(#end-${tone})`} />}
              <path data-line={index} d={paths[index]} stroke="transparent" strokeWidth="14" pointerEvents="stroke" />
            </g>
          );
        })}
        {order.map((index) => {
          // The ring where a line leaves its station.
          const [[x, y], [next]] = model.lines[index].points;
          return <circle key={index} className={`line-${lit.has(index) ? "lit" : lit.size > 0 ? "quiet" : rest}`} cx={x + (next < x ? -4 : 4)} cy={y} r="3" fill="var(--color-panel)" strokeWidth="1.5" />;
        })}
      </svg>
      {model.stations.map((station, index) => (
        <div
          key={index}
          className="station"
          data-id={station.kind === "stop" ? undefined : station.id}
          data-kind={station.kind}
          data-chosen={station.id === selected || undefined}
          data-lit={ends.has(index) || undefined}
          title={station.kind === "stop" ? station.meta : station.id}
          style={{ left: station.x, top: station.y, width: station.w, height: STATION_HEIGHT }}
        >
          <Icon name={station.kind} />
          <span className="min-w-0">
            <span className="label">{station.label}</span>
            <span className="meta">{station.meta}</span>
          </span>
        </div>
      ))}
      {model.loose && (
        <p className="loose" style={{ left: model.loose[0], top: model.loose[1] }}>
          Without links in this view
        </p>
      )}
    </>
  );
}

type Tip = { x: number; y: number; lines: string[] };

export default function MapView({ model, selected, fitSignal, data, onData, onPick }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [view, setView] = useState<View>({ k: 1, x: 0, y: 0 });
  /** Moves the buttons and the page make glide; the pointer moves the map directly. */
  const [glide, setGlide] = useState(false);
  const [hover, setHover] = useState<string | null>(null);
  const [tip, setTip] = useState<Tip | null>(null);
  const [all, setAll] = useState(false);
  const [dragging, setDragging] = useState(false);
  const pointers = useRef(new Map<number, Point>());
  const moved = useRef(false);
  const last = useRef<{ id: string; time: number } | null>(null);
  const framed = useRef<string | null>(null);
  /** The reader moved the map, so it is no longer framed again when its space changes. */
  const touched = useRef(false);
  const drawn = model !== null && model.stations.length > 0;

  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const measure = () => setSize({ w: element.clientWidth, h: element.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const fit = useCallback(() => {
    if (!model || size.w === 0) return;
    touched.current = false;
    setGlide(true);
    setView(fitted(model, size.w, size.h));
  }, [model, size]);

  // A place stays framed until the reader moves the map. After that it only moves to keep the selected
  // station in sight, as when the details open beside it.
  useLayoutEffect(() => {
    if (!model || !drawn || size.w === 0) return;
    const station = model.stations.find(({ id }) => id === selected);
    const fresh = framed.current !== model.view;
    framed.current = model.view;
    setGlide(!fresh);
    if (fresh) {
      touched.current = false;
      setAll(false);
      setHover(null);
      setTip(null);
    }
    setView((now) => {
      const start = !touched.current ? fitted(model, size.w, size.h) : now;
      return station ? revealed(start, station, size.w, size.h) : start;
    });
  }, [model, drawn, selected, size]);

  const wanted = useRef(fitSignal);
  useEffect(() => {
    if (wanted.current === fitSignal) return;
    wanted.current = fitSignal;
    fit();
  }, [fitSignal, fit]);

  const at = (event: { clientX: number; clientY: number }): Point => {
    const area = box.current!.getBoundingClientRect();
    return [event.clientX - area.left, event.clientY - area.top];
  };

  // React listens passively, so the page would zoom along with the map.
  useEffect(() => {
    const element = box.current;
    if (!element) return;
    const onWheel = (event: globalThis.WheelEvent) => {
      event.preventDefault();
      const step = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      touched.current = true;
      setGlide(false);
      setTip(null);
      setView((now) => zoomed(now, Math.exp(-clamp(step, -120, 120) * (event.ctrlKey ? 0.01 : 0.002)), at(event)));
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, []);

  const idAt = (event: PointerEvent): string | null =>
    document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>("[data-id]")?.dataset.id ?? null;

  const explain = (event: PointerEvent) => {
    const id = idAt(event);
    setHover(id);
    const found = id
      ? []
      : document
          .elementsFromPoint(event.clientX, event.clientY)
          .map((element) => element.getAttribute("data-line"))
          .filter((index) => index !== null)
          .map((index) => model?.lines[Number(index)]?.why ?? "");
    const [x, y] = at(event);
    setTip(found.length > 0 ? { x, y, lines: found.length > 5 ? [...found.slice(0, 4), `and ${found.length - 4} more`] : found } : null);
  };

  const onDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    if (pointers.current.size === 0) moved.current = false;
    pointers.current.set(event.pointerId, at(event));
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const onMove = (event: PointerEvent<HTMLDivElement>) => {
    const before = pointers.current.get(event.pointerId);
    if (!before) {
      explain(event);
      return;
    }
    const now = at(event);
    if (!moved.current && Math.hypot(now[0] - before[0], now[1] - before[1]) <= 5) return;
    moved.current = true;
    touched.current = true;
    setDragging(true);
    setGlide(false);
    setTip(null);
    pointers.current.set(event.pointerId, now);
    const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1];
    if (!other) {
      setView((v) => ({ ...v, x: v.x + now[0] - before[0], y: v.y + now[1] - before[1] }));
      return;
    }
    // Two fingers: the point between them stays under them, the distance zooms.
    const apart = (p: Point) => Math.max(1, Math.hypot(p[0] - other[0], p[1] - other[1]));
    const middle: Point = [(now[0] + other[0]) / 2, (now[1] + other[1]) / 2];
    const shift: Point = [(now[0] - before[0]) / 2, (now[1] - before[1]) / 2];
    setView((v) => zoomed({ ...v, x: v.x + shift[0], y: v.y + shift[1] }, apart(now) / apart(before), middle));
  };

  const onUp = (event: PointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(event.pointerId)) return;
    setDragging(false);
    if (moved.current || event.type === "pointercancel") return;
    const id = idAt(event);
    if (!id) return;
    const now = performance.now();
    const double = last.current !== null && last.current.id === id && now - last.current.time < 400;
    last.current = double ? null : { id, time: now };
    onPick(id, double);
  };

  const zoom = (factor: number) => {
    touched.current = true;
    setGlide(true);
    setView((now) => zoomed(now, factor, [size.w / 2, size.h / 2]));
  };

  const plan = useMemo(() => (model ? <Plan model={model} selected={selected} hover={hover} all={all} /> : null), [model, selected, hover, all]);
  const crowded = model?.lines.some((line) => !line.main);
  const possible = model?.lines.some((line) => line.possible);
  const plain = model?.lines.some((line) => !line.data);
  const moving = model?.lines.some((line) => line.data);

  return (
    <div
      ref={box}
      className={`map absolute inset-0 touch-none overflow-hidden select-none ${dragging ? "cursor-grabbing" : "cursor-grab"}`}
      style={{ backgroundSize: `${24 * view.k}px ${24 * view.k}px`, backgroundPosition: `${view.x}px ${view.y}px` }}
      onPointerDown={onDown}
      onPointerMove={onMove}
      onPointerUp={onUp}
      onPointerCancel={onUp}
      onPointerLeave={() => {
        setHover(null);
        setTip(null);
      }}
    >
      {drawn ? (
        <div
          className={`absolute top-0 left-0 origin-top-left ${glide ? "motion-safe:transition-transform motion-safe:duration-250 motion-safe:ease-out" : ""}`}
          style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.k})`, ["--k" as string]: view.k }}
          data-small={view.k < 0.75 || undefined}
          aria-hidden="true"
        >
          {plan}
        </div>
      ) : (
        <p className="absolute top-4 left-5 m-0 text-muted">Nothing to draw here.</p>
      )}
      {tip && (
        <div
          className="pointer-events-none absolute z-[2] max-w-[320px] rounded-lg bg-ink px-2.5 py-1.5 text-[13px]/[1.45] text-panel [overflow-wrap:anywhere]"
          style={{ left: clamp(tip.x + 14, 8, Math.max(8, size.w - 332)), top: tip.y > size.h - 120 ? undefined : tip.y + 14, bottom: tip.y > size.h - 120 ? size.h - tip.y + 14 : undefined }}
          aria-hidden="true"
        >
          {tip.lines.map((line, index) => (
            <span className="block" key={index}>
              {line}
            </span>
          ))}
        </div>
      )}
      {((drawn && model.lines.length > 0) || data) && (
        <div className="pointer-events-none absolute right-40 bottom-4 left-5 flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-muted">
          {plain && (
            <span className="flex items-center gap-2">
              <Sample /> uses
            </span>
          )}
          {moving && (
            <span className="flex items-center gap-2">
              <Sample data /> moves data
            </span>
          )}
          {possible && (
            <span className="flex items-center gap-2">
              <Sample dashed /> possibly uses
            </span>
          )}
          <span className="max-desk:hidden">Heavier means more links</span>
          {(data || (moving && plain)) && (
            <button type="button" className="secondary pointer-events-auto text-[12px]" onPointerDown={(event) => event.stopPropagation()} onClick={() => onData(!data)}>
              {data ? "Show all links" : "Data only"}
            </button>
          )}
          {crowded && (
            <button type="button" className="secondary pointer-events-auto text-[12px]" onPointerDown={(event) => event.stopPropagation()} onClick={() => setAll(!all)}>
              {all ? "Show main lines" : `Show all ${model?.lines.length} lines`}
            </button>
          )}
        </div>
      )}
      <div className="absolute right-4 bottom-4 flex cursor-default gap-1.5" onPointerDown={(event) => event.stopPropagation()}>
        <button type="button" className={TOOL} aria-label="Zoom in" title="Zoom in" onClick={() => zoom(1.25)}>
          <Icon name="plus" />
        </button>
        <button type="button" className={TOOL} aria-label="Zoom out" title="Zoom out" onClick={() => zoom(0.8)}>
          <Icon name="minus" />
        </button>
        <button type="button" className={TOOL} aria-label="Fit" title="Fit (f)" onClick={fit}>
          <Icon name="fit" />
        </button>
      </div>
    </div>
  );
}

function Sample({ dashed = false, data = false }: { dashed?: boolean; data?: boolean }) {
  return (
    <svg width="28" height="8" aria-hidden="true" fill="none" className="line-rest">
      <path d="M0 4h21" strokeWidth={data ? 5 : 1.5} strokeDasharray={dashed ? "5 5" : undefined} />
      {data && <path d="M0 4h21" stroke="var(--color-ground)" strokeWidth="2" />}
      <path d="M20 0 28 4 20 8z" className="head-rest" />
    </svg>
  );
}
