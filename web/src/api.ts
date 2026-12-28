// The local service's answers, and the two requests the page makes. Every string here is project
// data: it is rendered as text, never as HTML.

export type FileError = { path: string; error: string };

export type Index = {
  state: "indexing" | "ready" | "failed";
  done: number;
  total: number;
  error: string | null;
  snapshot: string;
  files: number;
  stale: number;
  failed: number;
  gaps: number;
  errors: FileError[];
};

export type Checkout = {
  id: string;
  project_id: number;
  root: string;
  workspace: string;
  index?: Index | null;
};

export type Status = { version: string; checkouts: Checkout[] };

export type Group = {
  id: string;
  kind: "folder" | "file";
  files: number;
  facts: number;
  gaps: number;
  unresolved: number;
};

export type Link = { from: number; to: number; count: number; possible?: boolean; data?: boolean };

export type Item = { key: string; kind: string; at: string; handle: string };

/** `/api/map`: a folder (`groups`) or a file (`items`), with the places outside it. */
export type MapBody = {
  snapshot: string;
  within: string;
  state?: string;
  groups?: Group[];
  items?: Item[];
  outside: string[];
  links: Link[];
  omitted: { groups?: number; items?: number; empty?: number };
};

export type Node = Item & {
  from?: number;
  via?: string;
  seen?: string;
  ambiguous?: boolean;
  stale?: boolean;
};

export type Unresolved = { from: number; via: string; to: string; seen: string };
export type Gap = { from: number; at: string; reason: string };
export type Note = { from: number; body: string; origin: string; stale?: boolean };

/** `/api/explore`, `/api/impact`, `/api/route` and `/api/find`. */
export type Answer = {
  snapshot: string;
  items: Node[];
  unresolved?: Unresolved[];
  gaps?: Gap[];
  notes?: Note[];
  omitted: { items: number; unresolved?: number; gaps?: number; notes?: number };
  limited?: boolean;
  state?: string;
  hint?: string;
};

export type Source = { snapshot: string; at: string; source: string; next?: string };

/** One fact a record cites. `changed` and `missing` are said in words by the page. */
export type About = { at?: string; key?: string; handle?: string; changed?: boolean; missing?: boolean };

/** A record. `shared` is its state against its file; `state` is set on the records that wait for review. */
export type KnowledgeRecord = {
  id: string;
  kind: "note" | "feature";
  title?: string;
  body: string;
  by: string;
  saved_at: number;
  revision: string;
  stale?: boolean;
  about: About[];
  shared?: string;
  blocked?: string;
  state?: "new" | "update" | "older" | "conflict";
};

/** `GET /api/knowledge`. `incoming` and `invalid` are left out when empty. */
export type Knowledge = {
  snapshot: string;
  records: KnowledgeRecord[];
  incoming?: KnowledgeRecord[];
  invalid?: { file: string; reason: string }[];
};

export class ApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function failure(response: Response): Promise<ApiError> {
  // 401 is plain text and means signed out; every other error is {"error": "..."}.
  if (response.status === 401) return new ApiError(401, "signed out");
  let message = `The service answered ${response.status}.`;
  try {
    const body = (await response.json()) as { error?: unknown };
    if (typeof body.error === "string") message = body.error;
  } catch {
    // Not JSON: keep the status message.
  }
  return new ApiError(response.status, message);
}

type Query = Record<string, string | number | undefined>;

export async function get<T>(route: string, query: Query, signal?: AbortSignal): Promise<T> {
  const params = new URLSearchParams();
  for (const [name, value] of Object.entries(query)) {
    if (value !== undefined) params.set(name, String(value));
  }
  const response = await fetch(`/api/${route}?${params}`, { signal });
  if (!response.ok) throw await failure(response);
  return (await response.json()) as T;
}

export async function post<T>(route: string, body: unknown): Promise<T> {
  const response = await fetch(`/api/${route}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw await failure(response);
  return (await response.json()) as T;
}

export function register(root: string, workspace: string): Promise<Checkout> {
  return post<Checkout>("checkouts", { root, workspace });
}
