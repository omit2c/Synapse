// The knowledge view, and the record parts that the detail panel uses too: a record with its facts,
// Edit, Forget and Still true, and the small form for notes and features. Every string the service
// returns is project text and is rendered as text.

import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import { ApiError, post, type KnowledgeRecord } from "./api";
import { fileOf, shortName } from "./layout";

/** What the parts need from the page. */
export type Ctx = {
  root: string;
  workspace: string;
  /** A write went through, or was refused because the record changed: the records are read again. */
  onChanged(): void;
  onNotice(text: string): void;
  /** Goes to a file and selects a fact in it. */
  onGo(file: string, key: string | null): void;
};

export type Target = { kind: "note"; fact: string } | { kind: "feature"; fact: string; features: KnowledgeRecord[] } | { kind: "edit"; record: KnowledgeRecord };

// Class lists that repeat in this file.
const HEAD = "flex items-center justify-between gap-3";
const H2 = "mt-2 mb-3 text-[20px]/[1.3] font-semibold tracking-[-0.015em] [overflow-wrap:anywhere]";
const H3 = "mt-7 mb-2 text-[14px] font-semibold";
const LABEL = "grid gap-1.5 text-[13px] font-medium";
const FIELD = "field text-[14px] font-normal";
const MUTED = "m-0 text-[13px] text-muted";
const TEXT = "m-0 max-w-[75ch] whitespace-pre-wrap [overflow-wrap:anywhere]";
const PATH = "m-0 font-mono text-[12.5px]/[1.6] [overflow-wrap:anywhere]";
const ACTIONS = "flex flex-wrap items-center gap-2";
const FORM = "mt-3 grid gap-3 rounded-lg bg-tint p-3.5";
const LINK = "m-0 text-left text-[13px] underline underline-offset-3 hover:text-ink";

const WORDS_NEW: Record<string, string> = {
  new: "New from the project",
  update: "Changed in the project",
  older: "Older version from this branch",
  conflict: "Changed on both sides",
};

// The state of a local record against its file, in words, where the heading above it does not say it.
const WORDS_SHARED: Record<string, string> = {
  missing: "Its file is gone",
  changed: "Changed here, not exported yet",
  invalid: "Its file cannot be read",
};

// Records in these states are listed under "Not shared yet"; those in the others under "Shared".
const NOT_SHARED = ["private", "missing", "changed"];
const WAITING = ["update", "older", "conflict"];

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function save(body: Record<string, unknown>) {
  return post<{ id: string; revision: string }>("knowledge/save", body);
}

/** Moves the focus into a form or a question when it opens, and back to what opened it when it closes. */
function useFocusIn<T extends HTMLElement>() {
  const area = useRef<T>(null);
  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null;
    const first = area.current?.querySelector<HTMLElement>("[data-first]") ?? area.current?.querySelector<HTMLElement>("input, textarea, select, button");
    first?.focus();
    // A save takes a moment. Whoever moved on meanwhile keeps their place.
    return () => {
      if (document.activeElement === document.body) opener?.focus();
    };
  }, []);
  return area;
}

/** The facts a feature keeps when one more is added. A fact that is gone cannot be sent. */
function keptFacts(record: KnowledgeRecord): string[] {
  const facts: string[] = [];
  for (const about of record.about) {
    if (about.missing) continue;
    const ref = about.key ?? about.at;
    if (ref) facts.push(ref);
  }
  return facts;
}

/** A form for a note, a feature, or the text of a record that exists. Save and Cancel close it. */
export function RecordForm({ target, ctx, close }: { target: Target; ctx: Ctx; close(): void }) {
  const edit = target.kind === "edit" ? target.record : null;
  const [text, setText] = useState(edit?.body ?? "");
  const [title, setTitle] = useState(edit?.title ?? "");
  const [pick, setPick] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The text was typed against this revision. The records may be read again meanwhile, and only a
  // refusal, which the person sees, moves it on.
  const [revision, setRevision] = useState(edit?.revision ?? null);
  const area = useFocusIn<HTMLFormElement>();
  // Each field has its own label element, so a label reads as its own name and not as the value inside it.
  const id = useId();

  const chosen = target.kind === "feature" && pick !== "" ? target.features.find((feature) => feature.id === pick) : undefined;
  const noteKind = edit ? edit.kind === "note" : target.kind === "note";
  const showTitle = edit ? edit.kind === "feature" : target.kind === "feature" && pick === "";
  // Adding a fact to an existing feature takes no text.
  const showText = edit !== null || target.kind === "note" || pick === "";
  const label = edit ? (noteKind ? "Edit note" : "Edit feature") : target.kind === "note" ? "Add note" : "Add to feature";

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    const place = { path: ctx.root, workspace: ctx.workspace };
    try {
      if (target.kind === "edit") {
        const record = target.record;
        await save({ ...place, id: record.id, revision: revision ?? record.revision, ...(record.kind === "feature" ? { title } : {}), body: text });
      } else if (target.kind === "note") {
        await save({ ...place, kind: "note", body: text, about: [target.fact], by: "web" });
      } else if (chosen) {
        await save({ ...place, id: chosen.id, revision: chosen.revision, about: [...keptFacts(chosen), target.fact] });
      } else {
        await save({ ...place, kind: "feature", title, body: text, about: [target.fact], by: "web" });
      }
      ctx.onChanged();
      close();
    } catch (failure) {
      setError(errorText(failure));
      if (failure instanceof ApiError && failure.status === 409) {
        setRevision(null);
        ctx.onChanged();
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <form ref={area} className={FORM} aria-label={label} onSubmit={submit}>
      {target.kind === "feature" && !edit && (
        <div className={LABEL}>
          <label htmlFor={`${id}-feature`}>Feature</label>
          <select id={`${id}-feature`} className={FIELD} value={pick} onChange={(event) => setPick(event.target.value)} disabled={busy}>
            {target.features.map((feature) => (
              <option key={feature.id} value={feature.id}>
                {feature.title}
              </option>
            ))}
            <option value="">New feature</option>
          </select>
        </div>
      )}
      {chosen?.stale && (
        <p className={MUTED}>
          {chosen.about.some((about) => about.missing) ? "A fact of this feature is gone and will be left out. " : ""}Adding also confirms its other facts as they are now.
        </p>
      )}
      {showTitle && (
        <div className={LABEL}>
          <label htmlFor={`${id}-title`}>Title</label>
          <input id={`${id}-title`} className={FIELD} value={title} onChange={(event) => setTitle(event.target.value)} autoComplete="off" required disabled={busy} />
        </div>
      )}
      {showText && (
        <div className={LABEL}>
          <label htmlFor={`${id}-text`}>{noteKind ? "Note" : "Text (optional)"}</label>
          <textarea id={`${id}-text`} className={`${FIELD} min-h-24 resize-y`} rows={4} value={text} onChange={(event) => setText(event.target.value)} required={noteKind} disabled={busy} />
        </div>
      )}
      {error && <p className="m-0 text-error" role="alert">{error}</p>}
      <div className={ACTIONS}>
        <button type="submit" className="primary" disabled={busy}>
          Save
        </button>
        <button type="button" className="secondary" onClick={close}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** A question in place, with its action and Cancel. Focus goes to the action, or to Cancel when nothing brings back what the action removes. */
function Ask({ action, final = false, busy, onYes, onNo, children }: { action: string; final?: boolean; busy: boolean; onYes(): void; onNo(): void; children: ReactNode }) {
  const area = useFocusIn<HTMLDivElement>();
  return (
    <div ref={area} className={FORM}>
      {children}
      <div className={ACTIONS}>
        <button type="button" className="primary" disabled={busy} onClick={onYes}>
          {action}
        </button>
        <button type="button" className="secondary" data-first={final || undefined} onClick={onNo}>
          Cancel
        </button>
      </div>
    </div>
  );
}

/**
 * A record: its text, author, facts, what is stale and why, and its buttons. `select` puts a check box
 * before the title or text. `fact` is the one whose panel this is, so a record on it alone does not name it.
 */
export function RecordItem({ record, ctx, label, fact, select }: { record: KnowledgeRecord; ctx: Ctx; label?: string; fact?: string; select?: { checked: boolean; onChange(): void } }) {
  const [editing, setEditing] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const feature = record.kind === "feature";
  const name = feature ? <h4 className="m-0 text-[14px] font-semibold [overflow-wrap:anywhere]">{record.title}</h4> : <span className={`${TEXT} block`}>{record.body}</span>;
  const alone = record.about.length === 1 && record.about[0].key === fact;
  const changed = record.about.some((about) => about.changed);
  const gone = record.about.some((about) => about.missing);
  const place = { path: ctx.root, workspace: ctx.workspace };

  // Confirms a record the person checked: only id and revision are sent, so the cites are kept and taken again.
  const stillTrue = async () => {
    setBusy(true);
    setError(null);
    try {
      await save({ ...place, id: record.id, revision: record.revision });
      ctx.onChanged();
    } catch (failure) {
      setError(errorText(failure));
      if (failure instanceof ApiError && failure.status === 409) ctx.onChanged();
    } finally {
      setBusy(false);
    }
  };

  const forget = async () => {
    setBusy(true);
    setError(null);
    try {
      const answer = await post<{ forgot: string; shared?: boolean }>("knowledge/forget", { ...place, id: record.id });
      ctx.onNotice(answer.shared ? `Forgotten. Its file .synapse/knowledge/${record.id}.json is still there. Delete it too.` : "Forgotten.");
      ctx.onChanged();
    } catch (failure) {
      setError(errorText(failure));
      setBusy(false);
    }
  };

  return (
    <article className="grid gap-2 border-b border-rule py-3">
      {label && <p className={MUTED}>{label}</p>}
      <Author record={record} />
      {select ? (
        <label className="flex items-start gap-2">
          <input type="checkbox" className="mt-1" checked={select.checked} onChange={select.onChange} />
          <span className="min-w-0">{name}</span>
        </label>
      ) : (
        name
      )}
      {feature && record.body && <p className={TEXT}>{record.body}</p>}
      {!alone && (
        <ul className="m-0 grid list-none gap-1.5 p-0">
          {record.about.map((about, index) => {
            const name = about.key ? shortName(about.key) : (about.at ?? "");
            return (
              <li key={index} className="grid gap-0.5 text-[13px]">
                <span>
                  {about.at && !about.missing ? (
                    <button type="button" className={LINK} onClick={() => ctx.onGo(fileOf(about.at ?? ""), about.key ?? null)}>
                      {name}
                    </button>
                  ) : (
                    name
                  )}
                  {about.changed && <span className="text-muted"> · changed</span>}
                  {about.missing && <span className="text-muted"> · missing</span>}
                </span>
                {about.key && about.at && <span className={PATH}>{about.at}</span>}
              </li>
            );
          })}
        </ul>
      )}
      {record.stale && (
        <div>
          {changed && <p className={MUTED}>A file it cites changed.</p>}
          {gone && <p className={MUTED}>A fact it cites is gone.</p>}
        </div>
      )}
      {record.blocked && <p className="m-0">Cannot be shared: {record.blocked}</p>}
      <div className={ACTIONS}>
        {record.stale && record.about.some((about) => !about.missing) && (
          <button type="button" className="secondary" disabled={busy} onClick={() => void stillTrue()}>
            Still true
          </button>
        )}
        <button type="button" className="secondary" onClick={() => setEditing(true)}>
          Edit
        </button>
        <button type="button" className="secondary" onClick={() => setForgetting(true)}>
          Forget
        </button>
      </div>
      {editing && <RecordForm target={{ kind: "edit", record }} ctx={ctx} close={() => setEditing(false)} />}
      {forgetting && (
        <Ask action="Yes, forget" final busy={busy} onYes={() => void forget()} onNo={() => setForgetting(false)}>
          <p className="m-0">{feature ? "Forget this feature?" : "Forget this note?"} This cannot be undone.</p>
        </Ask>
      )}
      {error && <p className="m-0 text-error" role="alert">{error}</p>}
    </article>
  );
}

function Author({ record }: { record: KnowledgeRecord }) {
  return (
    <p className={MUTED}>
      {record.kind === "feature" ? "Feature" : "Note"} · written by {record.by}
    </p>
  );
}

/** The records of one fact, in the detail panel, with the two ways to add one. */
export function FactRecords({ fact, records, features, ctx }: { fact: string; records: KnowledgeRecord[]; features: KnowledgeRecord[]; ctx: Ctx }) {
  const [adding, setAdding] = useState<"note" | "feature" | null>(null);
  // A record that was forgotten takes the focus with it.
  const add = useRef<HTMLButtonElement>(null);
  const count = useRef(records.length);
  useEffect(() => {
    if (records.length < count.current && document.activeElement === document.body) add.current?.focus({ preventScroll: true });
    count.current = records.length;
  }, [records.length]);
  return (
    <div>
      {records.length === 0 && <p className={MUTED}>Nothing written about this fact yet.</p>}
      {records.map((record) => (
        <RecordItem key={record.id} record={record} ctx={ctx} fact={fact} />
      ))}
      <div className={`${ACTIONS} mt-3`}>
        <button ref={add} type="button" className="secondary" onClick={() => setAdding("note")}>
          Add note
        </button>
        <button type="button" className="secondary" onClick={() => setAdding("feature")}>
          Add to feature
        </button>
      </div>
      {adding === "note" && <RecordForm target={{ kind: "note", fact }} ctx={ctx} close={() => setAdding(null)} />}
      {adding === "feature" && <RecordForm target={{ kind: "feature", fact, features }} ctx={ctx} close={() => setAdding(null)} />}
    </div>
  );
}

/** A shared record that waits for review: its text and facts, and the choice between the two versions. */
function Version({ record }: { record: KnowledgeRecord }) {
  return (
    <div className="grid min-w-0 gap-2">
      <Author record={record} />
      {record.kind === "feature" && <h4 className="m-0 text-[14px] font-semibold [overflow-wrap:anywhere]">{record.title}</h4>}
      {record.body && <p className={TEXT}>{record.body}</p>}
      <ul className="m-0 grid list-none gap-0.5 p-0 text-[13px]">
        {record.about.map((about, index) => (
          <li key={index} className={PATH}>
            {about.at ?? about.key}
            {about.changed && " · changed"}
            {about.missing && " · missing"}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** A record that waits for review. Its local version stands beside it when both exist. */
function Incoming({ item, local, ctx }: { item: KnowledgeRecord; local?: KnowledgeRecord; ctx: Ctx }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const state = item.state ?? "new";

  const take = async (route: "knowledge/import" | "knowledge/keep") => {
    setBusy(true);
    setError(null);
    try {
      await post(route, { path: ctx.root, workspace: ctx.workspace, records: [{ id: item.id, revision: item.revision }] });
      ctx.onChanged();
    } catch (failure) {
      setError(errorText(failure));
      if (failure instanceof ApiError && failure.status === 409) ctx.onChanged();
    } finally {
      setBusy(false);
    }
  };

  return (
    <article className="grid gap-3 border-b border-rule py-3">
      <p className="m-0 font-medium">{WORDS_NEW[state]}</p>
      {state === "new" ? (
        <Version record={item} />
      ) : (
        <div className="grid gap-4 tablet:grid-cols-2">
          <section className="grid min-w-0 content-start gap-2" aria-label="Yours">
            <h4 className="m-0 text-[13px] font-medium">Yours</h4>
            {local && <Version record={local} />}
          </section>
          <section className="grid min-w-0 content-start gap-2" aria-label="From the project">
            <h4 className="m-0 text-[13px] font-medium">From the project</h4>
            <Version record={item} />
          </section>
        </div>
      )}
      <div className={ACTIONS}>
        {state === "new" ? (
          <button type="button" className="primary" disabled={busy} onClick={() => void take("knowledge/import")}>
            Import
          </button>
        ) : (
          <>
            <button type="button" className="primary" disabled={busy} onClick={() => void take("knowledge/import")}>
              Use theirs
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => void take("knowledge/keep")}>
              Keep mine
            </button>
          </>
        )}
      </div>
      {error && <p className="m-0 text-error" role="alert">{error}</p>}
    </article>
  );
}

/** The records that are not shared yet, with check boxes, and the one export. */
function NotShared({ records, ctx, onWritten }: { records: KnowledgeRecord[]; ctx: Ctx; onWritten(): void }) {
  const [picked, setPicked] = useState<string[]>([]);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const chosen = records.filter((record) => !record.blocked && picked.includes(record.id));

  const toggle = (id: string) => setPicked((previous) => (previous.includes(id) ? previous.filter((item) => item !== id) : [...previous, id]));

  const write = async () => {
    setBusy(true);
    setError(null);
    try {
      await post("knowledge/export", {
        path: ctx.root,
        workspace: ctx.workspace,
        records: chosen.map((record) => ({ id: record.id, revision: record.revision })),
      });
      setPicked([]);
      setAsking(false);
      onWritten();
      ctx.onChanged();
    } catch (failure) {
      setError(errorText(failure));
      setAsking(false);
      if (failure instanceof ApiError && failure.status === 409) ctx.onChanged();
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {records.map((record) => (
        <RecordItem
          key={record.id}
          record={record}
          ctx={ctx}
          label={WORDS_SHARED[record.shared ?? ""]}
          select={record.blocked ? undefined : { checked: picked.includes(record.id), onChange: () => toggle(record.id) }}
        />
      ))}
      <div className={`${ACTIONS} mt-3`}>
        <button type="button" className="primary" disabled={chosen.length === 0 || busy} onClick={() => setAsking(true)}>
          Export
        </button>
      </div>
      {asking && (
        <Ask action="Write files" busy={busy} onYes={() => void write()} onNo={() => setAsking(false)}>
          <p className="m-0">These files will be written:</p>
          <ul className="m-0 grid list-none gap-1 p-0">
            {chosen.map((record) => (
              <li key={record.id} className={PATH}>
                {`.synapse/knowledge/${record.id}.json`}
              </li>
            ))}
          </ul>
        </Ask>
      )}
      {error && <p className="m-0 text-error" role="alert">{error}</p>}
    </>
  );
}

export type Invalid = { file: string; reason: string };

/** The knowledge view: what waits for review, what is not shared yet, and what is shared. */
export function KnowledgeView({
  records,
  incoming,
  invalid,
  ctx,
  close,
}: {
  records: KnowledgeRecord[];
  incoming: KnowledgeRecord[];
  invalid: Invalid[];
  ctx: Ctx;
  close(): void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);
  // A record that was imported, written or forgotten leaves its list and takes the focus with it.
  useEffect(() => {
    if (document.activeElement === document.body) heading.current?.focus({ preventScroll: true });
  }, [records, incoming]);
  const notShared = records.filter((record) => NOT_SHARED.includes(record.shared ?? "private"));
  const shared = records.filter((record) => !NOT_SHARED.includes(record.shared ?? "private") && !WAITING.includes(record.shared ?? ""));
  const reviewing = incoming.length + invalid.length > 0;
  // Kept here, not in the list: a written record leaves "Not shared yet" and its list goes with it.
  const [written, setWritten] = useState(false);

  return (
    <section className="min-h-0 min-w-0 overflow-auto bg-panel px-5 pt-4 pb-10 [grid-area:map]" aria-labelledby="knowledge-title">
      <div className={HEAD}>
        <h2 id="knowledge-title" ref={heading} tabIndex={-1} className={`${H2} outline-none`}>
          Knowledge
        </h2>
        <button type="button" className="secondary" onClick={close}>
          Close
        </button>
      </div>
      {written && (
        <p className="m-0 mt-3 text-muted" role="status">
          Written to .synapse/knowledge. Commit them yourself.
        </p>
      )}
      {records.length === 0 && !reviewing && <p className="text-muted">Nothing written yet. Select a fact on the map and add a note.</p>}
      {reviewing && (
        <section aria-labelledby="to-review">
          <h3 id="to-review" className={H3}>
            To review
          </h3>
          {incoming.map((item) => (
            <Incoming key={item.id} item={item} local={records.find((record) => record.id === item.id)} ctx={ctx} />
          ))}
          {invalid.length > 0 && (
            <ul className="m-0 grid list-none gap-2 p-0 pt-3">
              {invalid.map((item) => (
                <li key={item.file} className="grid gap-0.5">
                  <span className={PATH}>{item.file}</span>
                  <span className="text-muted">{item.reason}</span>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
      {notShared.length > 0 && (
        <section aria-labelledby="not-shared">
          <h3 id="not-shared" className={H3}>
            Not shared yet
          </h3>
          <NotShared records={notShared} ctx={ctx} onWritten={() => setWritten(true)} />
        </section>
      )}
      {shared.length > 0 && (
        <section aria-labelledby="shared">
          <h3 id="shared" className={H3}>
            Shared
          </h3>
          {shared.map((record) => (
            <RecordItem key={record.id} record={record} ctx={ctx} label={WORDS_SHARED[record.shared ?? ""]} />
          ))}
        </section>
      )}
    </section>
  );
}
