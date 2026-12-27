// The map: one cell per entry, fibres for the links. Three.js draws it on demand; without WebGL the
// same layout is drawn as SVG. Labels are HTML over either, placed by layout.ts. Loaded lazily, so
// the outline does not wait for Three.js.

import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent, type WheelEvent } from "react";
import * as THREE from "three";
import { Canvas, useFrame, useThree } from "@react-three/fiber";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { hash, placeLabels, random, type Bounds, type Cell, type Model, type Placed, type Spot } from "./layout";

const PALE = "#bdd1d6";
const FIBRE = "#9fc0c9";
const WARM = "#ffa452";
const GROUND = "#07090a";
/** The bright body of a cell, as a part of its radius. */
const SOMA = 0.13;
const GLIDE_MS = 250;

// Class lists that repeat in this file.
const MAP = "absolute inset-0 bg-[radial-gradient(ellipse_at_46%_44%,#1b262a_0%,var(--color-ground)_62%)]";
const MAP_NOTE = "absolute top-3 left-4 text-[13px] text-muted";
const TOOL = "rounded-md border border-rule bg-[rgba(16,19,19,0.88)] px-2.5 py-[5px] text-[13px]";
const LABEL = "label absolute px-1.5 py-px whitespace-nowrap rounded bg-[rgba(7,9,10,0.74)] font-medium text-[13px]/[18px] text-ink";
const LABEL_STRONG = "label absolute px-1.5 py-px whitespace-nowrap rounded bg-[rgba(7,9,10,0.74)] font-medium text-[13px]/[18px] text-accent-ink";

export type Api = { zoom(factor: number): void; fit(): void };
type Frame = { w: number; h: number; points: [number, number, number][] };

type Props = {
  model: Model | null;
  selected: string | null;
  fitSignal: number;
  onPick(id: string, double: boolean): void;
};

function hasWebGL(): boolean {
  try {
    return document.createElement("canvas").getContext("webgl2") !== null;
  } catch {
    return false;
  }
}

let labelContext: CanvasRenderingContext2D | null | undefined;

function measure(text: string): number {
  if (labelContext === undefined) labelContext = document.createElement("canvas").getContext("2d");
  if (!labelContext) return text.length * 7.5;
  labelContext.font = "500 13px system-ui, sans-serif";
  return labelContext.measureText(text).width;
}

let glow: THREE.CanvasTexture | null = null;

/** A soft white disc, tinted per cell. Drawn once. */
function glowTexture(): THREE.CanvasTexture {
  if (!glow) {
    const canvas = document.createElement("canvas");
    canvas.width = 128;
    canvas.height = 128;
    const context = canvas.getContext("2d");
    if (context) {
      const gradient = context.createRadialGradient(64, 64, 0, 64, 64, 64);
      gradient.addColorStop(0, "rgba(255,255,255,0.9)");
      gradient.addColorStop(0.2, "rgba(255,255,255,0.32)");
      gradient.addColorStop(0.5, "rgba(255,255,255,0.08)");
      gradient.addColorStop(1, "rgba(255,255,255,0)");
      context.fillStyle = gradient;
      context.fillRect(0, 0, 128, 128);
    }
    glow = new THREE.CanvasTexture(canvas);
  }
  return glow;
}

/** How bright an arm is, from the outermost branch to the first. */
const FADE = [0.16, 0.32, 0.6];

/** Arms of a cell, seeded from its id. Each one bends, branches and gets fainter towards its ends. */
function armGeometry(cell: Cell, tint: THREE.Color): THREE.BufferGeometry {
  const points: number[] = [];
  const colors: number[] = [];
  const next = random(hash(`${cell.id}|arms`));
  const noise = () => next() + next() - 1;
  const grow = (from: THREE.Vector3, heading: number, tilt: number, length: number, depth: number) => {
    const bend = noise() * 0.1;
    let a = from;
    for (let step = 0; step < 7; step++) {
      heading += bend + noise() * 0.2;
      tilt += noise() * 0.13;
      const b = new THREE.Vector3(Math.cos(heading) * Math.cos(tilt), Math.sin(heading) * Math.cos(tilt), Math.sin(tilt))
        .multiplyScalar(length / 7)
        .add(a);
      points.push(a.x, a.y, a.z, b.x, b.y, b.z);
      for (const at of [step, step + 1]) {
        const light = FADE[depth] * (1 - (0.4 * at) / 7);
        colors.push(tint.r * light, tint.g * light, tint.b * light);
      }
      if (depth > 0 && step === 3) grow(b, heading + noise() * 1.3, tilt, length * 0.5, depth - 1);
      a = b;
    }
    if (depth === 0) return;
    grow(a, heading + noise() * 0.6, tilt, length * 0.7, depth - 1);
    grow(a, heading + noise() * 1.5, tilt, length * 0.5, depth - 1);
  };
  for (let i = 0; i < cell.arms; i++) {
    const heading = ((i + noise() * 0.35) / cell.arms) * Math.PI * 2;
    grow(new THREE.Vector3(), heading, noise() * 0.6, cell.radius * (0.9 + next() * 0.9), 2);
  }
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.Float32BufferAttribute(points, 3));
  geometry.setAttribute("color", new THREE.Float32BufferAttribute(colors, 3));
  return geometry;
}

type Built = { group: THREE.Group; hits: THREE.Object3D[] };

/** Everything the map draws for one model and selection. Built from scratch, disposed on change. */
function buildScene(model: Model, selected: string | null): Built {
  const group = new THREE.Group();
  const hits: THREE.Object3D[] = [];
  const cells = model.cells;
  // A trace of circular code shows one fact twice, so more than one cell can be the selected one.
  const hot = new Set(cells.flatMap((cell, index) => (cell.id === selected ? [index] : [])));
  const near = new Set<number>();
  for (const edge of model.edges) {
    if (hot.has(edge.from)) near.add(edge.to);
    if (hot.has(edge.to)) near.add(edge.from);
  }
  const alphaOf = (index: number) => (hot.size === 0 || hot.has(index) || near.has(index) ? 1 : 0.38);

  // Light adds up where links cross, so many links are drawn fainter, and once each.
  const dense = model.edges.length > 80;
  const faint = Math.min(0.85, 6 / Math.sqrt(model.edges.length)) * (hot.size > 0 ? 0.5 : 1);
  model.edges.forEach((edge) => {
    const a = cells[edge.from];
    const b = cells[edge.to];
    const lit = hot.has(edge.from) || hot.has(edge.to);
    const from = new THREE.Vector3(...a.pos);
    const to = new THREE.Vector3(...b.pos);
    const length = from.distanceTo(to);
    if (length < 1e-6) return;
    const unit = to.clone().sub(from).normalize();
    const start = from.clone().addScaledVector(unit, a.radius * SOMA);
    const end = to.clone().addScaledVector(unit, -b.radius * 0.4 - 0.1);
    const side = new THREE.Vector3(-unit.y, unit.x, 0);
    // One fibre per doubling of the count, up to six. Dashed when the target is not certain.
    const count = dense ? 1 : Math.min(6, 1 + Math.floor(Math.log2(Math.max(1, edge.count))));
    const tail = lit ? new THREE.Color("#7a4a2a") : new THREE.Color("#2f6172");
    const head = lit ? new THREE.Color("#ffb171") : new THREE.Color("#8fdcf5");
    for (let k = 0; k < count; k++) {
      const next = random(hash(`${a.id}>${b.id}#${k}`));
      const bend = ((next() * 2 - 1) * 0.3 + (k - (count - 1) / 2) * 0.22) * length;
      const control = start.clone().add(end).multiplyScalar(0.5).addScaledVector(side, bend * 0.5);
      const points = new THREE.QuadraticBezierCurve3(start, control, end).getPoints(28);
      const geometry = new THREE.BufferGeometry().setFromPoints(points);
      const colors = new Float32Array(points.length * 3);
      points.forEach((_, i) => {
        const c = tail.clone().lerp(head, i / (points.length - 1));
        colors.set([c.r, c.g, c.b], i * 3);
      });
      geometry.setAttribute("color", new THREE.BufferAttribute(colors, 3));
      const opacity = lit ? 1 : faint;
      const material = edge.possible
        ? new THREE.LineDashedMaterial({ vertexColors: true, dashSize: 0.22, gapSize: 0.16, transparent: true, opacity, depthWrite: false, blending: THREE.AdditiveBlending })
        : new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity, depthWrite: false, blending: THREE.AdditiveBlending });
      const line = new THREE.Line(geometry, material);
      if (edge.possible) line.computeLineDistances();
      group.add(line);
    }
    // The arrowhead marks the used end, the place the arrow points at.
    const arrow = new THREE.Mesh(
      new THREE.ConeGeometry(0.07, 0.24, 10),
      new THREE.MeshBasicMaterial({ color: lit ? WARM : "#8fdcf5", transparent: true, opacity: lit ? 1 : Math.min(1, faint * 1.5) }),
    );
    arrow.position.copy(end.clone().addScaledVector(unit, -0.13));
    arrow.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), unit);
    group.add(arrow);
  });

  cells.forEach((cell, index) => {
    const isHot = hot.has(index);
    const alpha = alphaOf(index) * (cell.kind === "outside" ? 0.55 : 1);
    const color = isHot ? WARM : PALE;
    const position = new THREE.Vector3(...cell.pos);
    if (cell.kind === "stop") {
      const ring = new THREE.Mesh(
        new THREE.RingGeometry(cell.radius * 0.62, cell.radius * 0.8, 28),
        new THREE.MeshBasicMaterial({ color: PALE, transparent: true, opacity: 0.75 * alpha, side: THREE.DoubleSide, depthWrite: false }),
      );
      ring.position.copy(position);
      group.add(ring);
      return;
    }
    // A wide soft halo, and a hot core inside it, as in the study.
    const halo = new THREE.Sprite(
      new THREE.SpriteMaterial({
        map: glowTexture(),
        color,
        transparent: true,
        opacity: (isHot ? 0.5 : 0.24) * alpha,
        depthWrite: false,
        blending: THREE.AdditiveBlending,
      }),
    );
    halo.position.copy(position);
    halo.scale.setScalar(cell.radius * (isHot ? 5 : 4));
    group.add(halo);
    const core = new THREE.Sprite(
      new THREE.SpriteMaterial({
        map: glowTexture(),
        color: isHot ? WARM : "#f4fbff",
        transparent: true,
        opacity: 0.95 * alpha,
        depthWrite: false,
        blending: THREE.AdditiveBlending,
      }),
    );
    core.position.copy(position);
    core.scale.setScalar(cell.radius * 1.3);
    group.add(core);
    const soma = new THREE.Mesh(
      new THREE.SphereGeometry(cell.radius * SOMA, 16, 12),
      new THREE.MeshBasicMaterial({ color: isHot ? WARM : "#ffffff", transparent: true, opacity: alpha, depthWrite: false }),
    );
    soma.position.copy(position);
    group.add(soma);
    const arms = new THREE.LineSegments(
      armGeometry(cell, new THREE.Color(color)),
      new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity: alpha, depthWrite: false, blending: THREE.AdditiveBlending }),
    );
    arms.position.copy(position);
    group.add(arms);
    // An invisible sphere that catches the pointer.
    const hit = new THREE.Mesh(
      new THREE.SphereGeometry(cell.radius * 1.15, 10, 8),
      new THREE.MeshBasicMaterial({ transparent: true, opacity: 0, depthWrite: false }),
    );
    hit.position.copy(position);
    hit.userData.id = cell.id;
    group.add(hit);
    hits.push(hit);
  });
  return { group, hits };
}

function disposeGroup(group: THREE.Object3D) {
  group.traverse((object) => {
    const item = object as THREE.Mesh;
    item.geometry?.dispose();
    const material = item.material;
    if (Array.isArray(material)) material.forEach((entry) => entry.dispose());
    else material?.dispose();
  });
}

type Tween = { from: THREE.Vector3; fromTarget: THREE.Vector3; to: THREE.Vector3; toTarget: THREE.Vector3; start: number; ms: number };

/** Where the camera stands to see the whole model, looking straight at its middle. */
function frameFor(bounds: Bounds, aspect: number, fov: number) {
  const cx = (bounds.minX + bounds.maxX) / 2;
  const cy = (bounds.minY + bounds.maxY) / 2;
  const halfH = (bounds.maxY - bounds.minY) / 2;
  const halfW = (bounds.maxX - bounds.minX) / 2;
  const t = Math.tan(fov / 2);
  const distance = Math.max(halfH / t, halfW / (t * aspect)) * 1.08 + 1;
  return {
    position: new THREE.Vector3(cx, cy, distance),
    target: new THREE.Vector3(cx, cy, 0),
    distance,
  };
}

function reducedMotion(): boolean {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

type SceneProps = {
  model: Model;
  selected: string | null;
  apiRef: { current: Api | null };
  onHover(id: string | null): void;
  onPick(id: string): void;
  onFrame(frame: Frame): void;
  onLost(): void;
};

function Scene({ model, selected, apiRef, onHover, onPick, onFrame, onLost }: SceneProps) {
  const { camera, gl, size, invalidate } = useThree();
  const orbit = useRef<OrbitControls | null>(null);
  const hits = useRef<THREE.Object3D[]>([]);
  const fitted = useRef<string | null>(null);
  const fitWanted = useRef(true);
  const tween = useRef<Tween | null>(null);
  const built = useMemo(() => buildScene(model, selected), [model, selected]);

  useEffect(() => {
    hits.current = built.hits;
    invalidate();
    return () => disposeGroup(built.group);
  }, [built, invalidate]);

  useEffect(() => {
    const controls = new OrbitControls(camera, gl.domElement);
    controls.enablePan = false;
    // Clamped so the map cannot flip over.
    controls.minPolarAngle = 0.45;
    controls.maxPolarAngle = 2.7;
    controls.addEventListener("change", () => invalidate());
    orbit.current = controls;
    gl.setClearColor(GROUND, 0);
    const lost = (event: Event) => {
      event.preventDefault();
      onLost();
    };
    gl.domElement.addEventListener("webglcontextlost", lost);
    return () => {
      gl.domElement.removeEventListener("webglcontextlost", lost);
      controls.dispose();
      orbit.current = null;
    };
  }, [camera, gl, invalidate, onLost]);

  useEffect(() => {
    apiRef.current = {
      zoom: (factor) => {
        const controls = orbit.current;
        if (!controls) return;
        const offset = camera.position.clone().sub(controls.target);
        const distance = THREE.MathUtils.clamp(offset.length() / factor, controls.minDistance, controls.maxDistance);
        camera.position.copy(controls.target).add(offset.setLength(distance));
        controls.update();
        invalidate();
      },
      fit: () => {
        fitWanted.current = true;
        invalidate();
      },
    };
    return () => {
      apiRef.current = null;
    };
  }, [apiRef, camera, invalidate]);

  useEffect(() => {
    const element = gl.domElement;
    const raycaster = new THREE.Raycaster();
    const pointer = new THREE.Vector2();
    let start: { x: number; y: number } | null = null;
    const pick = (event: globalThis.PointerEvent): string | null => {
      const box = element.getBoundingClientRect();
      pointer.set(((event.clientX - box.left) / box.width) * 2 - 1, -((event.clientY - box.top) / box.height) * 2 + 1);
      raycaster.setFromCamera(pointer, camera);
      const hit = raycaster.intersectObjects(hits.current, false)[0];
      return hit ? (hit.object.userData.id as string) : null;
    };
    const move = (event: globalThis.PointerEvent) => {
      if (event.buttons) return;
      const id = pick(event);
      element.style.cursor = id ? "pointer" : "grab";
      onHover(id);
    };
    const down = (event: globalThis.PointerEvent) => {
      start = { x: event.clientX, y: event.clientY };
    };
    // A press that moved is an orbit, not a click.
    const up = (event: globalThis.PointerEvent) => {
      const began = start;
      start = null;
      if (!began || Math.hypot(event.clientX - began.x, event.clientY - began.y) > 5) return;
      const id = pick(event);
      if (id) onPick(id);
    };
    const leave = () => onHover(null);
    element.addEventListener("pointermove", move);
    element.addEventListener("pointerdown", down);
    element.addEventListener("pointerup", up);
    element.addEventListener("pointerleave", leave);
    return () => {
      element.removeEventListener("pointermove", move);
      element.removeEventListener("pointerdown", down);
      element.removeEventListener("pointerup", up);
      element.removeEventListener("pointerleave", leave);
      element.style.cursor = "";
    };
  }, [camera, gl, onHover, onPick]);

  useFrame(() => {
    const controls = orbit.current;
    if (!controls) return;
    const fov = THREE.MathUtils.degToRad((camera as THREE.PerspectiveCamera).fov);
    const pending = fitWanted.current || fitted.current !== model.view;
    if (pending && (size.width === 0 || size.height === 0)) invalidate(); // a size is still to come
    if (size.width > 0 && size.height > 0 && model.cells.length > 0 && pending) {
      fitWanted.current = false;
      fitted.current = model.view;
      const target = frameFor(model.bounds, size.width / size.height, fov);
      controls.minDistance = target.distance * 0.3;
      controls.maxDistance = target.distance * 2.5;
      tween.current = reducedMotion()
        ? null
        : { from: camera.position.clone(), fromTarget: controls.target.clone(), to: target.position, toTarget: target.target, start: performance.now(), ms: GLIDE_MS };
      if (!tween.current) {
        camera.position.copy(target.position);
        controls.target.copy(target.target);
        controls.update();
      }
    }
    const running = tween.current;
    if (running) {
      const k = Math.min(1, (performance.now() - running.start) / running.ms);
      const eased = 1 - Math.pow(1 - k, 3);
      camera.position.lerpVectors(running.from, running.to, eased);
      controls.target.lerpVectors(running.fromTarget, running.toTarget, eased);
      controls.update();
      if (k < 1) invalidate();
      else tween.current = null;
    }
    camera.updateMatrixWorld();
    const points = model.cells.map((cell): [number, number, number] => {
      const world = new THREE.Vector3(...cell.pos);
      const screen = world.clone().project(camera);
      const depth = -world.clone().applyMatrix4(camera.matrixWorldInverse).z;
      const pixels = (cell.radius * SOMA * size.height) / (2 * Math.tan(fov / 2) * Math.max(depth, 0.1));
      return [((screen.x + 1) / 2) * size.width, ((1 - screen.y) / 2) * size.height, pixels];
    });
    onFrame({ w: size.width, h: size.height, points });
  });

  return <primitive object={built.group} />;
}

type FlatProps = {
  model: Model;
  selected: string | null;
  apiRef: { current: Api | null };
  onHover(id: string | null): void;
  onPick(id: string): void;
  onFrame(frame: Frame): void;
};

/** The same layout as SVG, for browsers without WebGL 2. Drag pans, wheel and buttons zoom. */
function Flat({ model, selected, apiRef, onHover, onPick, onFrame }: FlatProps) {
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [view, setView] = useState({ zoom: 1, x: 0, y: 0 });
  const drag = useRef<{ x: number; y: number; vx: number; vy: number; moved: boolean } | null>(null);

  useEffect(() => {
    const element = box.current;
    if (!element) return;
    const measureBox = () => setSize({ w: element.clientWidth, h: element.clientHeight });
    measureBox();
    const observer = new ResizeObserver(measureBox);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    apiRef.current = {
      zoom: (factor) => setView((v) => ({ ...v, zoom: Math.max(0.35, Math.min(4, v.zoom * factor)) })),
      fit: () => setView({ zoom: 1, x: 0, y: 0 }),
    };
    return () => {
      apiRef.current = null;
    };
  }, [apiRef]);

  useEffect(() => {
    setView({ zoom: 1, x: 0, y: 0 });
  }, [model.view]);

  const { w, h } = size;
  const b = model.bounds;
  const cx = (b.minX + b.maxX) / 2;
  const cy = (b.minY + b.maxY) / 2;
  const scale = Math.max(0.01, Math.min((w - 96) / Math.max(b.maxX - b.minX, 2), (h - 96) / Math.max(b.maxY - b.minY, 2))) * view.zoom;
  const points = model.cells.map((cell): [number, number, number] => [
    w / 2 + (cell.pos[0] - cx) * scale + view.x,
    h / 2 - (cell.pos[1] - cy) * scale + view.y,
    Math.max(3, cell.radius * scale),
  ]);

  useEffect(() => {
    if (w > 0 && h > 0) onFrame({ w, h, points });
    // The points follow from these; the callback must not run on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [model, view, w, h]);

  const idAt = (event: PointerEvent<SVGSVGElement>): string | null =>
    (event.target as Element).closest?.("[data-id]")?.getAttribute("data-id") ?? null;

  const onDown = (event: PointerEvent<SVGSVGElement>) => {
    drag.current = { x: event.clientX, y: event.clientY, vx: view.x, vy: view.y, moved: false };
  };
  const onMove = (event: PointerEvent<SVGSVGElement>) => {
    const current = drag.current;
    if (!current) {
      onHover(idAt(event));
      return;
    }
    const dx = event.clientX - current.x;
    const dy = event.clientY - current.y;
    if (!current.moved && Math.hypot(dx, dy) <= 5) return;
    current.moved = true;
    setView((v) => ({ ...v, x: current.vx + dx, y: current.vy + dy }));
  };
  const onUp = (event: PointerEvent<SVGSVGElement>) => {
    const current = drag.current;
    drag.current = null;
    if (current && !current.moved) {
      const id = idAt(event);
      if (id) onPick(id);
    }
  };
  const onWheel = (event: WheelEvent<SVGSVGElement>) => {
    apiRef.current?.zoom(event.deltaY < 0 ? 1.1 : 1 / 1.1);
  };

  return (
    <div className="absolute inset-0" ref={box}>
      {w > 0 && (
        <svg
          className="block cursor-grab touch-none"
          width={w}
          height={h}
          aria-hidden="true"
          focusable="false"
          onPointerDown={onDown}
          onPointerMove={onMove}
          onPointerUp={onUp}
          onPointerLeave={() => onHover(null)}
          onWheel={onWheel}
        >
          <defs>
            <marker id="synapse-arrow" markerWidth="8" markerHeight="8" refX="6" refY="4" orient="auto">
              <path d="M0,0 L8,4 L0,8 z" fill={FIBRE} />
            </marker>
          </defs>
          {model.edges.map((edge, index) => {
            const a = points[edge.from];
            const c = points[edge.to];
            const dx = c[0] - a[0];
            const dy = c[1] - a[1];
            const length = Math.hypot(dx, dy) || 1;
            const ux = dx / length;
            const uy = dy / length;
            const lit = model.cells[edge.from].id === selected || model.cells[edge.to].id === selected;
            return (
              <line
                key={index}
                x1={a[0] + ux * a[2]}
                y1={a[1] + uy * a[2]}
                x2={c[0] - ux * (c[2] + 3)}
                y2={c[1] - uy * (c[2] + 3)}
                stroke={lit ? WARM : FIBRE}
                strokeOpacity={lit ? 0.95 : 0.55}
                strokeWidth={lit ? 1.6 : 1}
                strokeDasharray={edge.possible ? "4 4" : undefined}
                markerEnd="url(#synapse-arrow)"
              />
            );
          })}
          {model.cells.map((cell, index) => {
            const [x, y, r] = points[index];
            if (cell.kind === "stop") {
              return <circle key={cell.id + index} cx={x} cy={y} r={r} fill="none" stroke={PALE} strokeWidth={1.2} />;
            }
            const hot = cell.id === selected;
            return (
              <g key={cell.id + index}>
                <circle cx={x} cy={y} r={r * 2.2} fill={hot ? WARM : PALE} opacity={hot ? 0.18 : 0.08} pointerEvents="none" />
                <circle
                  data-id={cell.id}
                  cx={x}
                  cy={y}
                  r={r}
                  fill={hot ? WARM : PALE}
                  opacity={cell.kind === "outside" ? 0.5 : 1}
                  style={{ cursor: "pointer" }}
                />
              </g>
            );
          })}
        </svg>
      )}
    </div>
  );
}

function rankOf(cell: Cell, selected: string | null, hover: string | null): number {
  if (cell.id === selected) return 3;
  if (cell.id === hover) return 2;
  if (cell.hub) return 1.5;
  if (cell.kind === "outside") return -1;
  return Math.min(1, Math.log2(1 + cell.facts) / 6);
}

export default function MapView({ model, selected, fitSignal, onPick }: Props) {
  const apiRef = useRef<Api | null>(null);
  const [flatOnly] = useState(() => !hasWebGL());
  const [lost, setLost] = useState(false);
  const [hover, setHover] = useState<string | null>(null);
  const [frame, setFrame] = useState<Frame | null>(null);
  const pickRef = useRef(onPick);
  const last = useRef<{ id: string; time: number } | null>(null);
  useEffect(() => {
    pickRef.current = onPick;
  });
  const pick = useCallback((id: string) => {
    const now = performance.now();
    const double = last.current !== null && last.current.id === id && now - last.current.time < 400;
    last.current = double ? null : { id, time: now };
    pickRef.current(id, double);
  }, []);
  const hoverCallback = useCallback((id: string | null) => setHover(id), []);
  const lostCallback = useCallback(() => setLost(true), []);
  const frameCallback = useCallback((next: Frame) => setFrame(next), []);
  const useFlat = flatOnly || lost;

  useEffect(() => {
    if (fitSignal > 0) apiRef.current?.fit();
  }, [fitSignal]);

  // The canvas is memoised so that a new frame of labels does not re-render the scene.
  const stage = useMemo(
    () =>
      model && !useFlat ? (
        <Canvas
          frameloop="demand"
          dpr={[1, 2]}
          camera={{ fov: 35, near: 0.5, far: 800, position: [0, 0, 40] }}
          gl={{ antialias: true, alpha: true }}
        >
          <Scene
            model={model}
            selected={selected}
            apiRef={apiRef}
            onHover={hoverCallback}
            onPick={pick}
            onFrame={frameCallback}
            onLost={lostCallback}
          />
        </Canvas>
      ) : null,
    [model, selected, useFlat, hoverCallback, pick, frameCallback, lostCallback],
  );

  const placed = useMemo<Placed[]>(() => {
    if (!model || !frame || frame.points.length !== model.cells.length) return [];
    const spots: Spot[] = model.cells.map((cell, index) => ({
      id: `${index}`,
      text: cell.label,
      x: frame.points[index][0],
      y: frame.points[index][1],
      r: frame.points[index][2],
      rank: rankOf(cell, selected, hover),
    }));
    return placeLabels(spots, frame.w, frame.h, measure);
  }, [model, frame, selected, hover]);

  if (!model || model.cells.length === 0) {
    return <div className={MAP}><p className={MAP_NOTE}>Nothing to draw here.</p></div>;
  }

  return (
    <div className={MAP}>
      {useFlat ? (
        <Flat
          model={model}
          selected={selected}
          apiRef={apiRef}
          onHover={hoverCallback}
          onPick={pick}
          onFrame={frameCallback}
        />
      ) : (
        <div className="absolute inset-0 [&>div]:!size-full [&_canvas]:!size-full">{stage}</div>
      )}
      <div className="pointer-events-none absolute inset-0 overflow-hidden" aria-hidden="true">
        {placed.map((label) => (
          <span key={label.id} className={label.rank >= 2 ? LABEL_STRONG : LABEL} style={{ left: label.left, top: label.top }}>
            {label.text}
          </span>
        ))}
      </div>
      {useFlat && <p className={MAP_NOTE}>3D view is not available in this browser.</p>}
      <div className="absolute bottom-3.5 left-3.5 flex gap-1.5">
        <button type="button" className={TOOL} onClick={() => apiRef.current?.zoom(1.25)}>
          Zoom in
        </button>
        <button type="button" className={TOOL} onClick={() => apiRef.current?.zoom(0.8)}>
          Zoom out
        </button>
        <button type="button" className={TOOL} onClick={() => apiRef.current?.fit()}>
          Fit
        </button>
      </div>
    </div>
  );
}
