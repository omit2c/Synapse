// The detail panel: the source of a fact with its real line numbers, the counts of a folder or file,
// or the list of files that failed to index.

import type { FileError, Gap, Group, Node, Note } from "./api";
import { fileOf, shortName } from "./layout";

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
    <div className="codebox">
      <ol className="code" start={block.start}>
        {block.lines.map((line, index) => (
          <li key={index}>{line === "" ? " " : line}</li>
        ))}
      </ol>
    </div>
  );
}

export function DetailPanel({ detail, onClose, onOpen, onTrace, onOpenFile, onMore }: Props) {
  const close = (
    <button type="button" className="close" onClick={onClose}>
      Close
    </button>
  );

  if (detail.type === "failed") {
    return (
      <div className="detail-body">
        <div className="detail-head">
          <span className="kind">Index</span>
          {close}
        </div>
        <h2>Files that failed</h2>
        <p className="muted">{detail.failed} files failed to index.</p>
        {detail.errors.length === 0 ? (
          <p className="muted">No file reasons are listed yet.</p>
        ) : (
          <ul className="failed">
            {detail.errors.map((error) => (
              <li key={error.path}>
                <span className="path">{error.path}</span>
                <span className="muted">{error.error}</span>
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
      <div className="detail-body">
        <div className="detail-head">
          <span className="kind">{label}</span>
          {close}
        </div>
        <h2>{detail.id}</h2>
        {group && (
          <dl className="counts">
            {group.kind === "folder" && (
              <>
                <dt>Files</dt>
                <dd>{group.files}</dd>
              </>
            )}
            <dt>Facts</dt>
            <dd>{group.facts}</dd>
            <dt>Gaps</dt>
            <dd>{group.gaps}</dd>
            <dt>Unresolved</dt>
            <dd>{group.unresolved}</dd>
          </dl>
        )}
        <div className="actions">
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
    <div className="detail-body">
      <div className="detail-head">
        <span className="kind">{node.kind}</span>
        {close}
      </div>
      <h2>{shortName(key)}</h2>
      <dl className="counts wide">
        <dt>Key</dt>
        <dd className="path">{key}</dd>
        <dt>Lines</dt>
        <dd className="path">{node.at}</dd>
      </dl>
      {detail.reach.length > 0 && (
        <div className="reach">
          {detail.reach.map((line, index) => (
            <p key={index}>{line}</p>
          ))}
        </div>
      )}
      <div className="actions">
        <button type="button" className="primary" onClick={() => onTrace(key)}>
          Trace
        </button>
        {detail.tracing && (
          <button type="button" onClick={() => onOpenFile(file, key)}>
            Show file
          </button>
        )}
      </div>
      <h3>Source</h3>
      {detail.blocks === null && detail.sourceError === null && <p className="muted">Loading the source.</p>}
      {detail.sourceError !== null && <p className="muted">{detail.sourceError}</p>}
      {detail.blocks?.map((block, index) => <CodeBlock key={index} block={block} />)}
      {detail.more && (
        <button type="button" onClick={onMore}>
          Show more
        </button>
      )}
      {detail.notes.length > 0 && (
        <>
          <h3>Notes</h3>
          {detail.notes.map((note, index) => (
            <p key={index} className="note">
              {note.stale ? "Stale. " : ""}
              {note.origin}: {note.body}
            </p>
          ))}
        </>
      )}
      {detail.gaps.length > 0 && (
        <>
          <h3>Gaps</h3>
          {detail.gaps.map((gap, index) => (
            <p key={index} className="note">
              {gap.at}: {gap.reason}
            </p>
          ))}
        </>
      )}
    </div>
  );
}
