// The detail panel: the source of a fact with its real line numbers, the counts of a folder or file,
// or the list of files that failed to index.

import type { FileError, Gap, Group, Node, Note } from "./api";
import { fileOf, shortName } from "./layout";

// Class lists that repeat in this file. Tailwind sees them as literal strings, so they stay whole.
export const PRIMARY =
  "rounded-md bg-accent px-3.5 py-[7px] font-semibold text-[#1a1208] hover:text-[#1a1208] hover:brightness-[1.06]";
const HEAD = "flex items-center justify-between gap-3";
const KIND = "text-[12px] uppercase tracking-[0.04em] text-muted";
const BODY = "px-[22px] pt-[18px] pb-10";
const H2 = "mt-[18px] mb-1.5 font-serif text-[24px]/[1.2] [overflow-wrap:anywhere]";
const H3 = "mt-5 mb-1.5 text-[13px] font-semibold uppercase tracking-[0.04em] text-muted";
const PATH = "path font-mono text-[12.5px]/[1.5] [overflow-wrap:anywhere]";

export type Block = { start: number; lines: string[] };

export type Detail =
  | { type: "failed"; errors: FileError[]; failed: number }
  | { type: "place"; id: string; kind: "folder" | "file" | "outside"; group?: Group }
  | {
      type: "fact";
      key: string;
      node: Node;
      reach: string[];
      blocks: Block[] | null;
      sourceError: string | null;
      more: boolean;
      notes: Note[];
      gaps: Gap[];
      tracing: boolean;
      /** The trace starts here. */
      subject: boolean;
    };

type Props = {
  detail: Detail;
  onClose(): void;
  onOpen(): void;
  onTrace(key: string): void;
  onOpenFile(file: string, key: string): void;
  onMore(): void;
};

export function CodeBlock({ block }: { block: Block }) {
  return (
    <div className="my-2 overflow-x-auto border-y border-rule bg-code">
      <ol className="code m-0 min-w-max list-decimal py-2.5 pr-3.5 pl-[4em] font-mono text-[12.5px]/[1.6] text-code-ink" start={block.start}>
        {block.lines.map((line, index) => (
          <li key={index} className="whitespace-pre marker:text-dim">{line === "" ? " " : line}</li>
        ))}
      </ol>
    </div>
  );
}

export function DetailPanel({ detail, onClose, onOpen, onTrace, onOpenFile, onMore }: Props) {
  const close = (
    <button type="button" className="px-2 py-1 text-[13px] text-accent-ink" onClick={onClose}>
      Close
    </button>
  );

  if (detail.type === "failed") {
    return (
      <div className={BODY}>
        <div className={HEAD}>
          <span className={KIND}>Index</span>
          {close}
        </div>
        <h2 className={H2}>Files that failed</h2>
        <p className="text-muted">{detail.failed} files failed to index.</p>
        {detail.errors.length === 0 ? (
          <p className="text-muted">No file reasons are listed yet.</p>
        ) : (
          <ul className="my-3">
            {detail.errors.map((error) => (
              <li key={error.path} className="grid gap-0.5 border-b border-rule py-2 [overflow-wrap:anywhere]">
                <span className={PATH}>{error.path}</span>
                <span className="text-muted">{error.error}</span>
              </li>
            ))}
          </ul>
        )}
      </div>
    );
  }

  if (detail.type === "place") {
    const group = detail.group;
    const label = detail.kind === "folder" ? "Folder" : detail.kind === "file" ? "File" : "Outside this view";
    return (
      <div className={BODY}>
        <div className={HEAD}>
          <span className={KIND}>{label}</span>
          {close}
        </div>
        <h2 className={H2}>{detail.id}</h2>
        {group && (
          <dl className="my-3 grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-[14px]">
            {group.kind === "folder" && (
              <>
                <dt className="text-muted">Files</dt>
                <dd>{group.files}</dd>
              </>
            )}
            <dt className="text-muted">Facts</dt>
            <dd>{group.facts}</dd>
            <dt className="text-muted">Gaps</dt>
            <dd>{group.gaps}</dd>
            <dt className="text-muted">Unresolved</dt>
            <dd>{group.unresolved}</dd>
          </dl>
        )}
        <div className="my-3.5 flex flex-wrap items-center gap-x-3.5 gap-y-2">
          <button type="button" className={PRIMARY} onClick={onOpen}>
            {detail.kind === "folder" ? "Open folder" : detail.kind === "file" ? "Open file" : "Open"}
          </button>
        </div>
      </div>
    );
  }

  const { node, key } = detail;
  const file = fileOf(node.at);
  return (
    <div className={BODY}>
      <div className={HEAD}>
        <span className={KIND}>{node.kind}</span>
        {close}
      </div>
      <h2 className={H2}>{shortName(key)}</h2>
      <dl className="my-3 grid grid-cols-[max-content_minmax(0,1fr)] gap-x-4 gap-y-1 text-[14px]">
        <dt className="text-muted">Key</dt>
        <dd className={PATH}>{key}</dd>
        <dt className="text-muted">Lines</dt>
        <dd className={PATH}>{node.at}</dd>
      </dl>
      {detail.reach.length > 0 && (
        <div>
          {detail.reach.map((line, index) => (
            <p key={index} className="my-1 text-[13px] text-accent-ink">{line}</p>
          ))}
        </div>
      )}
      <div className="my-3.5 flex flex-wrap items-center gap-x-3.5 gap-y-2">
        {!detail.subject && (
        <button type="button" className={PRIMARY} onClick={() => onTrace(key)}>
          Trace
        </button>
        )}
        {detail.tracing && (
          <button type="button" onClick={() => onOpenFile(file, key)}>
            Show file
          </button>
        )}
      </div>
      <h3 className={H3}>Source</h3>
      {detail.blocks === null && detail.sourceError === null && <p className="text-muted">Loading the source.</p>}
      {detail.sourceError !== null && <p className="text-muted">{detail.sourceError}</p>}
      {detail.blocks?.map((block, index) => <CodeBlock key={index} block={block} />)}
      {detail.more && (
        <button type="button" onClick={onMore}>
          Show more
        </button>
      )}
      {detail.notes.length > 0 && (
        <>
          <h3 className={H3}>Notes</h3>
          {detail.notes.map((note, index) => (
            <p key={index} className="mx-0.5 my-1.5 text-[13px] text-muted">
              {note.stale ? "Stale. " : ""}
              {note.origin}: {note.body}
            </p>
          ))}
        </>
      )}
      {detail.gaps.length > 0 && (
        <>
          <h3 className={H3}>Gaps</h3>
          {detail.gaps.map((gap, index) => (
            <p key={index} className="mx-0.5 my-1.5 text-[13px] text-muted">
              {gap.at}: {gap.reason}
            </p>
          ))}
        </>
      )}
    </div>
  );
}
