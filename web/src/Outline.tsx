// The outline is the text form of the map: the same entries, links and trace, as a list that works
// with the keyboard. Its rows are built from the answers by the functions below.

import { useEffect, useRef, type KeyboardEvent } from "react";
import type { Answer, Link, MapBody, Node } from "./api";
import { pathLabel, shortName, type Trace } from "./layout";

export type Row = {
  key: string;
  kind: "folder" | "file" | "outside" | "fact" | "stop";
  title: string;
  meta?: string;
  lines?: string[];
  depth?: number;
  disabled?: boolean;
};

export type Section = { heading: string; rows: Row[]; text?: string[] };

function plural(count: number, one: string, many = `${one}s`): string {
  return `${count} ${count === 1 ? one : many}`;
}

function linkLines(links: Link[], index: number, name: (index: number) => string): string[] {
  return links
    .filter((link) => link.from === index || link.to === index)
    .map((link) => {
      const outgoing = link.from === index;
      const other = name(outgoing ? link.to : link.from);
      const verb = outgoing ? "uses" : "used by";
      return `${link.possible ? "possibly " : ""}${verb} ${other}, ${plural(link.count, "link")}${link.data ? ", moves data" : ""}`;
    });
}

export function folderSections(body: MapBody): Section[] {
  const groups = body.groups ?? [];
  const name = (index: number) =>
    index < groups.length ? pathLabel(groups[index].id, body.within) : body.outside[index - groups.length];
  const inside: Row[] = groups.map((group, index) => {
    const parts = group.kind === "folder" ? [plural(group.files, "file")] : [];
    parts.push(plural(group.facts, "fact"));
    if (group.gaps > 0) parts.push(plural(group.gaps, "gap"));
    if (group.unresolved > 0) parts.push(`${group.unresolved} unresolved`);
    return {
      key: group.id,
      kind: group.kind,
      title: pathLabel(group.id, body.within),
      meta: `${group.kind} · ${parts.join(" · ")}`,
      lines: linkLines(body.links, index, name),
    };
  });
  const outside: Row[] = body.outside.map((id, k) => ({
    key: id,
    kind: "outside",
    title: id,
    meta: "outside this view",
    lines: linkLines(body.links, groups.length + k, name),
  }));
  const text: string[] = [];
  if ((body.omitted.groups ?? 0) > 0) text.push(`${plural(body.omitted.groups ?? 0, "folder or file", "folders or files")} not shown.`);
  if ((body.omitted.empty ?? 0) > 0) {
    text.push(`${plural(body.omitted.empty ?? 0, "file")} with nothing to show ${body.omitted.empty === 1 ? "is" : "are"} not listed.`);
  }
  return [
    { heading: "Folders and files", rows: inside, text },
    { heading: "Outside", rows: outside },
  ];
}

export function fileSections(body: MapBody): Section[] {
  const items = body.items ?? [];
  const name = (index: number) =>
    index < items.length ? shortName(items[index].key) : body.outside[index - items.length];
  const facts: Row[] = items.map((item, index) => ({
    key: item.key,
    kind: "fact",
    title: shortName(item.key),
    meta: `${item.kind} · ${item.at}`,
    lines: linkLines(body.links, index, name),
  }));
  const outside: Row[] = body.outside.map((id, k) => ({
    key: id,
    kind: "outside",
    title: id,
    meta: "outside this file",
    lines: linkLines(body.links, items.length + k, name),
  }));
  const text: string[] = [];
  if ((body.omitted.items ?? 0) > 0) text.push(`${plural(body.omitted.items ?? 0, "fact")} not shown.`);
  return [
    { heading: "Facts", rows: facts, text },
    { heading: "Outside", rows: outside },
  ];
}

export function reachLines(node: Node): string[] {
  const lines: string[] = [];
  if (node.via) lines.push(`${node.via}${node.seen ? `, seen in ${node.seen}` : ""}`);
  if (node.ambiguous) lines.push("possible: the name fits several facts");
  if (node.stale) lines.push("stale: the lines changed");
  return lines;
}

export function traceSections(trace: Trace, uses: Answer | null, impact: Answer | null): Section[] {
  const subject = trace.rows[0];
  const row = (index: number): Row => {
    const found = trace.rows[index];
    if (found.stop) {
      return {
        key: found.key,
        kind: "stop",
        title: "stops here",
        meta: `to ${found.stop.to}`,
        lines: [`${found.stop.via}, seen in ${found.stop.seen}`],
        depth: found.depth,
        disabled: true,
      };
    }
    const item = found.item as Node;
    return {
      key: found.key,
      kind: "fact",
      title: shortName(found.key),
      meta: `${item.kind} · ${item.at}`,
      lines: reachLines(item),
      depth: found.depth,
    };
  };
  const indexes = (side: "uses" | "usedBy") =>
    trace.rows.map((_, index) => index).filter((index) => trace.rows[index].side === side);
  const omitted = (answer: Answer | null) =>
    answer && answer.omitted.items > 0 ? [`${plural(answer.omitted.items, "item")} not shown.`] : [];
  const limited = (answer: Answer | null) =>
    answer?.limited ? ["The walk reached a limit, so some items are not shown."] : [];
  const gaps = trace.gaps.map((gap) => `${gap.at}: ${gap.reason}`);
  const sections: Section[] = [
    {
      heading: "Subject",
      rows: [
        {
          key: subject.key,
          kind: "fact",
          title: shortName(subject.key),
          meta: subject.item ? `${subject.item.kind} · ${subject.item.at}` : undefined,
        },
      ],
    },
  ];
  const usesRows = indexes("uses").map(row);
  const usedByRows = indexes("usedBy").map(row);
  sections.push({
    heading: "Uses",
    rows: usesRows,
    text: usesRows.length === 0 ? ["Nothing found."] : [...omitted(uses), ...limited(uses)],
  });
  sections.push({
    heading: "Used by",
    rows: usedByRows,
    text: usedByRows.length === 0 ? ["Nothing found."] : [...omitted(impact), ...limited(impact)],
  });
  if (gaps.length > 0) sections.push({ heading: "Gaps", rows: [], text: gaps });
  return sections;
}

/** A route from its first station to its last. Every row after the first says which link leads to it. */
export function routeSections(route: Answer): Section[] {
  const text = [(route.hint ?? "").replaceAll("`", "")];
  if (route.omitted.items > 0) text.push(`${plural(route.omitted.items, "item")} not shown.`);
  return [
    { heading: "Route", rows: [], text },
    {
      heading: "Stations",
      rows: route.items.map((item) => ({
        key: item.key,
        kind: "fact",
        title: shortName(item.key),
        meta: `${item.kind} · ${item.at}`,
        lines: reachLines(item),
      })),
    },
  ];
}

export function pickerSections(items: Node[]): Section[] {
  return [
    {
      heading: "Several facts have this name",
      rows: items.map((item) => ({
        key: item.key,
        kind: "fact",
        title: shortName(item.key),
        meta: `${item.kind} · ${item.at}`,
      })),
      text: ["Choose one to trace it."],
    },
  ];
}

/** A row with many links lists the first few until it is selected. */
function shownLines({ lines = [] }: Row, selected: boolean): string[] {
  return selected || lines.length <= 5 ? lines : [...lines.slice(0, 4), `and ${lines.length - 4} more`];
}

type Props = {
  sections: Section[];
  selected: string | null;
  /** The rows are those of the current view, not of the one before it. */
  settled: boolean;
  focus: { key: string | null; tick: number };
  onSelect(row: Row): void;
  onOpen(row: Row): void;
  onBack(): void;
};

function options(list: HTMLElement | null): HTMLElement[] {
  if (!list) return [];
  return [...list.querySelectorAll<HTMLElement>('[role="option"]:not([aria-disabled="true"])')];
}

export function Outline({ sections, selected, settled, focus, onSelect, onOpen, onBack }: Props) {
  const list = useRef<HTMLDivElement>(null);
  const rows = sections.flatMap((section) => section.rows);
  const enabled = rows.filter((row) => !row.disabled);
  const tabStop = selected !== null && enabled.some((row) => row.key === selected) ? selected : enabled[0]?.key;

  // Moves focus when the page asks for it: after going up, entering a folder, choosing a search
  // result or closing the details. The rows of a new view arrive later, so the request waits for them.
  const done = useRef(focus.tick);
  useEffect(() => {
    if (!settled || done.current === focus.tick) return;
    done.current = focus.tick;
    const all = options(list.current);
    (all.find((el) => el.dataset.key === (focus.key ?? selected)) ?? all[0])?.focus();
  }, [settled, focus, selected]);

  // An entry chosen on the map is shown in the list as well.
  useEffect(() => {
    options(list.current).find((el) => el.dataset.key === selected)?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const rowOf = (el: HTMLElement) => enabled.find((row) => row.key === el.dataset.key);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const items = options(list.current);
    const current = (event.target as HTMLElement).closest<HTMLElement>('[role="option"]');
    const index = current ? items.indexOf(current) : -1;
    const move = (next: number) => {
      const el = items[Math.max(0, Math.min(items.length - 1, next))];
      const row = el && rowOf(el);
      if (!el || !row) return;
      event.preventDefault();
      el.focus();
      onSelect(row);
    };
    switch (event.key) {
      case "ArrowDown":
        move(index < 0 ? 0 : index + 1);
        break;
      case "ArrowUp":
        move(index < 0 ? 0 : index - 1);
        break;
      case "Home":
        move(0);
        break;
      case "End":
        move(items.length - 1);
        break;
      case "Enter":
        if (current) {
          const row = rowOf(current);
          if (row) {
            event.preventDefault();
            onOpen(row);
          }
        }
        break;
      case "Backspace":
      case "ArrowLeft":
        event.preventDefault();
        onBack();
        break;
    }
  };

  return (
    <div ref={list} onKeyDown={onKeyDown}>
      {sections.map((section) =>
        section.rows.length === 0 && !section.text?.length ? null : (
          <section key={section.heading} className="mb-6">
            <h2 className="mb-1 px-2.5 text-[13px]/[1.4] font-medium text-muted">{section.heading}</h2>
            {section.rows.length > 0 && (
              <ul role="listbox" aria-label={section.heading}>
                {section.rows.map((row, index) => (
                  <li
                    key={index}
                    className="row"
                    role="option"
                    data-key={row.key}
                    aria-selected={row.key === selected}
                    aria-disabled={row.disabled ? "true" : undefined}
                    tabIndex={!row.disabled && row.key === tabStop ? 0 : -1}
                    style={row.depth ? { paddingLeft: 10 + Math.min(row.depth, 6) * 14 } : undefined}
                    onClick={() => !row.disabled && onSelect(row)}
                    onDoubleClick={() => !row.disabled && onOpen(row)}
                  >
                    <span className="block font-medium">{row.title}</span>
                    {row.meta && <small>{row.meta}</small>}
                    {shownLines(row, row.key === selected).map((line, at) => (
                      <small key={at}>{line}</small>
                    ))}
                  </li>
                ))}
              </ul>
            )}
            {section.text?.map((line, index) => (
              <p className="mx-2.5 my-1.5 text-[13px] text-muted [overflow-wrap:anywhere]" key={index}>
                {line}
              </p>
            ))}
          </section>
        ),
      )}
    </div>
  );
}
