// The detail panel: the source of a fact with its real line numbers, the counts of a folder or file,
// or the list of files that failed to index.

import type { FileError, Gap, Group, KnowledgeRecord, Node } from "./api";
import { Icon } from "./icons";
import { fileOf, shortName } from "./layout";
import { FactRecords, type Ctx } from "./Review";

// Class lists that repeat in this file. Tailwind sees them as literal strings, so they stay whole.
const HEAD = "flex items-center justify-between gap-3";
const KIND = "text-[13px] text-muted";
const BODY = "px-5 pt-4 pb-10";
const H2 = "mt-2 mb-3 text-[20px]/[1.3] font-semibold tracking-[-0.015em] text-balance [overflow-wrap:anywhere]";
const H3 = "mt-7 mb-2 text-[14px] font-semibold";
const PATH = "path font-mono text-[12.5px]/[1.6] [overflow-wrap:anywhere]";
const NOTE = "my-1.5 text-[13px] text-muted [overflow-wrap:anywhere]";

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
      /** The records that cite this fact, and every feature, for the form that adds to one. */
      records: KnowledgeRecord[];
      features: KnowledgeRecord[];
      gaps: Gap[];
      tracing: boolean;
      /** The trace starts here. */
      subject: boolean;
    };

type Props = {
  detail: Detail;
  ctx: Ctx;
  onClose(): void;
  onOpen(): void;
  onTrace(key: string): void;
  onRoute(key: string): void;
  onOpenFile(file: string, key: string): void;
  onMore(): void;
};

export function CodeBlock({ block }: { block: Block }) {
  return (
    <div className="my-2 overflow-x-auto rounded-lg bg-tint">
      <ol className="code m-0 min-w-max list-decimal py-3 pr-3.5 pl-[4em] font-mono text-[12.5px]/[1.65]" start={block.start}>
        {block.lines.map((line, index) => (
          <li key={index} className="whitespace-pre marker:text-muted">{line === "" ? " " : line}</li>
        ))}
      </ol>
    </div>
  );
}

export function DetailPanel({ detail, ctx, onClose, onOpen, onTrace, onRoute, onOpenFile, onMore }: Props) {
  const close = (
    <button type="button" className="-mr-1.5 grid size-8 place-items-center rounded-lg text-muted hover:bg-tint hover:text-ink" aria-label="Close" title="Close (Esc)" onClick={onClose}>
      <Icon name="close" />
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
        <div className="my-3.5 flex flex-wrap items-center gap-2">
          <button type="button" className="primary" onClick={onOpen}>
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
            <p key={index} className="my-1 text-[13px] text-muted">{line}</p>
          ))}
        </div>
      )}
      <div className="my-3.5 flex flex-wrap items-center gap-2">
        {!detail.subject && (
        <button type="button" className="primary" onClick={() => onTrace(key)}>
          Trace
        </button>
        )}
        <button type="button" className="secondary" onClick={() => onRoute(key)}>
          Route to…
        </button>
        {detail.tracing && (
          <button type="button" className="secondary" onClick={() => onOpenFile(file, key)}>
            Show file
          </button>
        )}
      </div>
      <h3 className={H3}>Source</h3>
      {detail.blocks === null && detail.sourceError === null && <p className="text-muted">Loading the source.</p>}
      {detail.sourceError !== null && <p className="text-muted">{detail.sourceError}</p>}
      {detail.blocks?.map((block, index) => <CodeBlock key={index} block={block} />)}
      {detail.more && (
        <button type="button" className="secondary" onClick={onMore}>
          Show more
        </button>
      )}
      <h3 className={H3}>Notes and features</h3>
      <FactRecords key={key} fact={key} records={detail.records} features={detail.features} ctx={ctx} />
      {detail.gaps.length > 0 && (
        <>
          <h3 className={H3}>Gaps</h3>
          {detail.gaps.map((gap, index) => (
            <p key={index} className={NOTE}>
              {gap.at}: {gap.reason}
            </p>
          ))}
        </>
      )}
    </div>
  );
}
