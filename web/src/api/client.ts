// One function per endpoint in docs/API.md. Nothing here knows about React.
import type {
  AlertHistoryResponse, AlertPreview, AlertRule, AlertRuleInput, AlertsResponse, AlertStatesResponse, AlertSummary,
  Channel, ChannelInput, ChannelsResponse, ChannelTestResult,
  Dashboard, DashboardListResponse, FlowRequest, FlowResponse, FunnelRequest, FunnelResponse,
  AccountResponse, ApiKey, AuditResponse, KeyScope, KeysResponse, Role, SessionInfo, User, UsersResponse,
  Invitation, InvitationsResponse, InviteInfo, NewKey, Project, ProjectsResponse, SetupInfo, SetupResponse,
  Source, SourceCreated, SourceInput, SourceKeysResponse, SourceType,
  Health, Me, Monitor, MonitorInput, MonitorsResponse, OkResponse, Perf, QueryBatchRequest,
  QueryBatchResponse, RetentionRequest, RetentionResponse, RowsRequest, RowsResponse, Schema,
  SessionEventsResponse, SessionsParams, TraceDetail, TracesParams, TracesResponse, SessionsResponse, SqlRequest, SqlResponse,
  ValuesParams, ValuesResponse,
  EraseResponse, Erasure, IngestStats, PrivacySubjectRequest, RetentionResponse13, RetentionRun, ScrubTestRequest, ScrubTestResponse,
  SettingsPatch, SettingsResponse, Site, SiteInput, SitesResponse,
} from './types';

export class ApiError extends Error {
  status: number;
  /** The server's machine-readable reason, when it gives one: `forbidden`, `csrf`, `locked`, … */
  code: string | null;
  constructor(message: string, status: number, code: string | null = null) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

/** Listeners are told about every completed request (the shell shows connectivity). */
type NetListener = (ok: boolean, status: number) => void;
const netListeners = new Set<NetListener>();
export function onNetwork(fn: NetListener): () => void {
  netListeners.add(fn);
  return () => netListeners.delete(fn);
}
function emit(ok: boolean, status: number) {
  netListeners.forEach((fn) => fn(ok, status));
}

// The project (and source) the reading routes are limited to: `?project=&source=` on the URL
// (docs/PROJECTS.md, "Scope"). Set by the scope store (store/scope.ts) — the choice in the top
// bar, or the pin of the dashboard on screen. Slugs; null = all.
export interface RequestScope {
  project: string | null;
  source: string | null;
}
let scope: RequestScope = { project: null, source: null };
export const setRequestScope = (s: RequestScope): void => {
  scope = { project: s.project || null, source: s.project ? s.source || null : null };
};
export const getRequestScope = (): RequestScope => scope;

/** Every route that reads data and takes the scope. This is the one place that adds it. */
const SCOPED = new Set([
  'GET /api/values', 'POST /api/query', 'POST /api/rows', 'POST /api/sql',
  'POST /api/funnel', 'POST /api/retention', 'POST /api/flow', 'GET /api/sessions',
  'POST /api/insights/explain', 'POST /api/insights/impact', 'GET /api/insights/findings',
  'GET /api/dashboards', 'GET /api/monitors', 'GET /api/alerts', 'GET /api/live',
]);

/** `path` with the current scope on its query string, when the route takes one. */
export function withScope(method: string, path: string): string {
  if (!scope.project) return path;
  const q = path.indexOf('?');
  if (!SCOPED.has(`${method} ${q < 0 ? path : path.slice(0, q)}`)) return path;
  const add = `project=${encodeURIComponent(scope.project)}${scope.source ? `&source=${encodeURIComponent(scope.source)}` : ''}`;
  return `${path}${q < 0 ? '?' : '&'}${add}`;
}

/** The headers of a request: the CSRF marker on anything that changes state. */
export function requestHeaders(method: string, json: boolean): Record<string, string> | undefined {
  const h: Record<string, string> = {};
  if (method !== 'GET') h['X-Featherstat-CSRF'] = '1';
  if (json) h['Content-Type'] = 'application/json';
  return Object.keys(h).length ? h : undefined;
}

type Params = Record<string, string | number | boolean | null | undefined>;

function qs(params?: Params): string {
  if (!params) return '';
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null || v === '') continue;
    sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? `?${s}` : '';
}

async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  let res: Response;
  try {
    res = await fetch(withScope(method, path), {
      method,
      signal,
      credentials: 'same-origin',
      // The server refuses state-changing requests from a browser without the CSRF header: a page
      // on another site cannot send it (docs/API.md §12).
      headers: requestHeaders(method, body !== undefined),
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    emit(false, 0);
    throw new ApiError('Cannot reach the Featherstat server', 0);
  }
  const text = await res.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!res.ok) {
    // A dev proxy with no upstream answers 5xx with a non-JSON body.
    emit(res.status < 500, res.status);
    const msg =
      data && typeof data === 'object' && 'error' in data && typeof (data as { error: unknown }).error === 'string'
        ? (data as { error: string }).error
        : res.status >= 502 && res.status <= 504
          ? 'Cannot reach the Featherstat server'
          : `${res.status} ${res.statusText || 'request failed'}`;
    const code = data && typeof data === 'object' && 'code' in data && typeof (data as { code: unknown }).code === 'string' ? (data as { code: string }).code : null;
    throw new ApiError(msg, res.status, code);
  }
  if (data === null) {
    // An /api/ path answered with the dashboard's own HTML is a route this server does not have:
    // an older server behind a newer dashboard. The server is reachable; it needs a restart.
    if (path.startsWith('/api/') && /^\s*<!doctype html/i.test(text)) {
      emit(true, res.status);
      throw new ApiError('This server does not support this yet. If Featherstat was just updated, restart the server to finish the update.', 404);
    }
    emit(false, res.status);
    throw new ApiError('The server sent a response that is not JSON', res.status);
  }
  emit(true, res.status);
  return data as T;
}

const get = <T>(path: string, params?: Params, signal?: AbortSignal) => request<T>('GET', path + qs(params), undefined, signal);
const post = <T>(path: string, body: unknown, signal?: AbortSignal) => request<T>('POST', path, body, signal);
const enc = encodeURIComponent;

// §1
export const getSchema = (signal?: AbortSignal) => get<Schema>('/api/schema', undefined, signal);
export const getValues = (p: ValuesParams, signal?: AbortSignal) =>
  get<ValuesResponse>('/api/values', { ...p }, signal);

// §3
export const postQuery = (body: QueryBatchRequest, signal?: AbortSignal) =>
  post<QueryBatchResponse>('/api/query', body, signal);

// §4
export const postRows = (body: RowsRequest, signal?: AbortSignal) => post<RowsResponse>('/api/rows', body, signal);
export const postSql = (body: SqlRequest, signal?: AbortSignal) => post<SqlResponse>('/api/sql', body, signal);

// §5
export const postFunnel = (body: FunnelRequest, signal?: AbortSignal) => post<FunnelResponse>('/api/funnel', body, signal);
export const postRetention = (body: RetentionRequest, signal?: AbortSignal) =>
  post<RetentionResponse>('/api/retention', body, signal);
export const postFlow = (body: FlowRequest, signal?: AbortSignal) => post<FlowResponse>('/api/flow', body, signal);
export const getSessions = (p: SessionsParams, signal?: AbortSignal) =>
  get<SessionsResponse>('/api/sessions', { ...p }, signal);
export const getSessionEvents = (sessionId: string, signal?: AbortSignal) =>
  get<SessionEventsResponse>(`/api/sessions/${enc(sessionId)}/events`, undefined, signal);

// Traces
export const getTraces = (p: TracesParams, signal?: AbortSignal) => get<TracesResponse>('/api/traces', { ...p }, signal);
export const getTrace = (id: string, at: number | null, signal?: AbortSignal) => get<TraceDetail>(`/api/traces/${enc(id)}`, { at }, signal);

// §6
export const listDashboards = (signal?: AbortSignal) => get<DashboardListResponse>('/api/dashboards', undefined, signal);
export const getDashboard = (id: string, signal?: AbortSignal) => get<Dashboard>(`/api/dashboards/${enc(id)}`, undefined, signal);
export const createDashboard = (doc: Dashboard) => post<Dashboard>('/api/dashboards', doc);
export const updateDashboard = (id: string, doc: Dashboard) => request<Dashboard>('PUT', `/api/dashboards/${enc(id)}`, doc);
export const deleteDashboard = (id: string) => request<OkResponse>('DELETE', `/api/dashboards/${enc(id)}`);

// §7
export const listMonitors = (signal?: AbortSignal) => get<MonitorsResponse>('/api/monitors', undefined, signal);
export const createMonitor = (m: MonitorInput) => post<Monitor>('/api/monitors', m);
export const updateMonitor = (id: string, m: MonitorInput) => request<Monitor>('PUT', `/api/monitors/${enc(id)}`, m);
export const deleteMonitor = (id: string) => request<OkResponse>('DELETE', `/api/monitors/${enc(id)}`);

// §11
export const listAlerts = (signal?: AbortSignal) => get<AlertsResponse>('/api/alerts', undefined, signal);
export const getAlert = (id: string, signal?: AbortSignal) => get<AlertRule>(`/api/alerts/${enc(id)}`, undefined, signal);
export const createAlert = (r: AlertRuleInput) => post<AlertRule>('/api/alerts', r);
export const updateAlert = (id: string, r: Partial<AlertRuleInput>) => request<AlertRule>('PUT', `/api/alerts/${enc(id)}`, r);
export const deleteAlert = (id: string) => request<OkResponse>('DELETE', `/api/alerts/${enc(id)}`);
/** `minutes` omitted = until unmuted. */
export const muteAlert = (id: string, minutes?: number) => post<AlertRule>(`/api/alerts/${enc(id)}/mute`, minutes ? { minutes } : {});
export const unmuteAlert = (id: string) => post<AlertRule>(`/api/alerts/${enc(id)}/unmute`, {});
export const previewAlert = (rule: Partial<AlertRuleInput>, from: number, to: number, signal?: AbortSignal) =>
  post<AlertPreview>('/api/alerts/preview', { rule, from, to }, signal);
export const getAlertStates = (signal?: AbortSignal) => get<AlertStatesResponse>('/api/alerts/state', undefined, signal);
export const getAlertSummary = (signal?: AbortSignal) => get<AlertSummary>('/api/alerts/summary', undefined, signal);
export const getAlertHistory = (p: { rule?: string; kind?: string; limit?: number; before?: string | null }, signal?: AbortSignal) =>
  get<AlertHistoryResponse>('/api/alerts/history', { ...p }, signal);
export const listChannels = (signal?: AbortSignal) => get<ChannelsResponse>('/api/channels', undefined, signal);
export const createChannel = (c: ChannelInput) => post<Channel>('/api/channels', c);
export const updateChannel = (id: string, c: Partial<ChannelInput>) => request<Channel>('PUT', `/api/channels/${enc(id)}`, c);
export const deleteChannel = (id: string) => request<OkResponse>('DELETE', `/api/channels/${enc(id)}`);
export const testChannel = (id: string) => post<ChannelTestResult>(`/api/channels/${enc(id)}/test`, {});

// §10
export const getHealth = (signal?: AbortSignal) => get<Health>('/api/health', undefined, signal);
export const getPerf = (signal?: AbortSignal) => get<Perf>('/api/perf', undefined, signal);
export const getMe = (signal?: AbortSignal) => get<Me>('/api/me', undefined, signal);

// §12 — accounts and access
/** `email` empty = the shared password (deprecated). */
export const login = (email: string, password: string) =>
  post<OkResponse & { user: User | null; role: Role }>('/api/login', email ? { email, password } : { password });
export const logout = () => post<OkResponse>('/api/logout', {});
export const getSetup = (signal?: AbortSignal) => get<SetupInfo>('/api/setup', undefined, signal);
export const postSetup = (b: {
  email: string;
  name: string;
  password: string;
  token?: string;
  project?: { name: string; slug?: string };
  source?: SourceInput;
}) => post<SetupResponse>('/api/setup', b);
export const getAccount = (signal?: AbortSignal) => get<AccountResponse>('/api/account', undefined, signal);
export const updateAccount = (name: string) => request<{ user: User }>('PUT', '/api/account', { name });
export const changePassword = (current: string, next: string) => post<OkResponse>('/api/account/password', { current, new: next });
export const revokeMySession = (id: string) => request<OkResponse>('DELETE', `/api/account/sessions/${enc(id)}`);
export const signOutEverywhere = () => post<OkResponse>('/api/account/sign-out-everywhere', {});
export const listUsers = (signal?: AbortSignal) => get<UsersResponse>('/api/users', undefined, signal);
export const createUser = (b: { email: string; name: string; role: Role; password: string }) => post<User>('/api/users', b);
export const updateUser = (id: string, b: { name?: string; email?: string; role?: Role; password?: string; disabled?: boolean }) => request<User>('PUT', `/api/users/${enc(id)}`, b);
export const deleteUser = (id: string) => request<OkResponse>('DELETE', `/api/users/${enc(id)}`);
export const signOutUser = (id: string) => request<OkResponse & { signed_out: number }>('DELETE', `/api/users/${enc(id)}/sessions`);
export const listAllSessions = (signal?: AbortSignal) => get<{ sessions: SessionInfo[] }>('/api/auth/sessions', undefined, signal);
export const revokeSession = (id: string) => request<OkResponse>('DELETE', `/api/auth/sessions/${enc(id)}`);
export const listKeys = (signal?: AbortSignal) => get<KeysResponse>('/api/keys', undefined, signal);
export const createKey = (b: { name: string; scope: KeyScope; project?: string }) => post<ApiKey>('/api/keys', b);
export const revokeKey = (id: string) => request<ApiKey>('DELETE', `/api/keys/${enc(id)}`);
export const getAudit = (p: { action?: string; actor?: string; q?: string; limit?: number; before?: string | null }, signal?: AbortSignal) =>
  get<AuditResponse>('/api/audit', { ...p }, signal);

// Invitations (docs/PROJECTS.md)
export const listInvitations = (signal?: AbortSignal) => get<InvitationsResponse>('/api/invitations', undefined, signal);
export const createInvitation = (b: { email?: string; role: Role; expires_days?: number }) => post<Invitation>('/api/invitations', b);
export const revokeInvitation = (id: string) => request<OkResponse>('DELETE', `/api/invitations/${enc(id)}`);
export const getInvite = (token: string, signal?: AbortSignal) => get<InviteInfo>('/api/invitations/accept', { token }, signal);
export const acceptInvite = (b: { token: string; name?: string; email?: string; password: string }) =>
  post<{ ok: boolean; user: User }>('/api/invitations/accept', b);

// Projects and sources (docs/PROJECTS.md). `id` of a project is its UUID or slug; of a source its UUID.
export const listProjects = (removed: boolean = false, signal?: AbortSignal) => get<ProjectsResponse>('/api/projects', removed ? { removed: 1 } : undefined, signal);
export const createProject = (b: { name: string; slug?: string }) => post<Project>('/api/projects', b);
export const renameProject = (id: string, name: string) => request<Project>('PUT', `/api/projects/${enc(id)}`, { name });
export const removeProject = (id: string) => request<Project>('DELETE', `/api/projects/${enc(id)}`);
export const restoreProject = (id: string) => post<Project>(`/api/projects/${enc(id)}/restore`, {});
export const createSource = (project: string, b: SourceInput) => post<SourceCreated>(`/api/projects/${enc(project)}/sources`, b);
export const getSource = (id: string, signal?: AbortSignal) => get<Source>(`/api/sources/${enc(id)}`, undefined, signal);
export const updateSource = (id: string, b: { name?: string; type?: SourceType; domains?: string[] }) => request<Source>('PUT', `/api/sources/${enc(id)}`, b);
export const removeSource = (id: string) => request<Source>('DELETE', `/api/sources/${enc(id)}`);
export const restoreSource = (id: string) => post<Source>(`/api/sources/${enc(id)}/restore`, {});
export const listSourceKeys = (id: string, signal?: AbortSignal) => get<SourceKeysResponse>(`/api/sources/${enc(id)}/keys`, undefined, signal);
export const createSourceKey = (id: string, name?: string) => post<NewKey>(`/api/sources/${enc(id)}/keys`, name ? { name } : {});
export const revokeSourceKey = (id: string, key: string) => request<ApiKey>('DELETE', `/api/sources/${enc(id)}/keys/${enc(key)}`);
export const rotateSourceKey = (id: string) => post<NewKey>(`/api/sources/${enc(id)}/rotate-key`, {});

// §13 — sites, settings, scrubbing, privacy requests, retention (admin)
export const listSites = (signal?: AbortSignal) => get<SitesResponse>('/api/admin/sites', undefined, signal);
export const createSite = (s: SiteInput & { id: string }) => post<Site>('/api/admin/sites', s);
/** Replaces the site's settings: send all of them. */
export const updateSite = (id: string, s: SiteInput) => request<Site>('PUT', `/api/admin/sites/${enc(id)}`, s);
export const deleteSite = (id: string) => request<OkResponse>('DELETE', `/api/admin/sites/${enc(id)}`);
export const getSettings = (signal?: AbortSignal) => get<SettingsResponse>('/api/admin/settings', undefined, signal);
export const putSettings = (patch: SettingsPatch) => request<SettingsResponse>('PUT', '/api/admin/settings', patch);
export const getIngestStats = (signal?: AbortSignal) => get<IngestStats>('/api/admin/ingest-stats', undefined, signal);
export const testScrub = (body: ScrubTestRequest, signal?: AbortSignal) => post<ScrubTestResponse>('/api/admin/scrub/test', body, signal);
export const eraseSubject = (body: PrivacySubjectRequest & { dry_run?: boolean }, signal?: AbortSignal) =>
  post<EraseResponse>('/api/admin/privacy/erase', body, signal);
export const listErasures = (signal?: AbortSignal) => get<{ erasures: Erasure[] }>('/api/admin/privacy/erasures', undefined, signal);
export const getRetentionStatus = (signal?: AbortSignal) => get<RetentionResponse13>('/api/admin/retention', undefined, signal);
export const runRetention = () => post<RetentionRun>('/api/admin/retention/run', {});

/** Everything stored about one person, as the text of a file to save. NDJSON is not one JSON
 *  document, so this reads the body as text instead of going through `request`. */
export async function exportSubject(body: PrivacySubjectRequest & { format: 'json' | 'ndjson' }): Promise<{ text: string; type: string }> {
  let res: Response;
  try {
    res = await fetch('/api/admin/privacy/export', {
      method: 'POST',
      credentials: 'same-origin',
      headers: requestHeaders('POST', true),
      body: JSON.stringify(body),
    });
  } catch {
    emit(false, 0);
    throw new ApiError('Cannot reach the Featherstat server', 0);
  }
  const text = await res.text();
  emit(res.status < 500, res.status);
  if (!res.ok) {
    let msg = `${res.status} ${res.statusText || 'request failed'}`;
    try {
      const d = JSON.parse(text) as { error?: unknown };
      if (typeof d.error === 'string') msg = d.error;
    } catch {
      /* not JSON */
    }
    throw new ApiError(msg, res.status);
  }
  if (/^\s*<!doctype html/i.test(text)) throw new ApiError('This server does not support this yet. If Featherstat was just updated, restart the server to finish the update.', 404);
  return { text, type: res.headers.get('content-type') ?? 'application/json' };
}

/** Minutes east of UTC for the browser's zone — sent as `tz_offset_min`. */
export const tzOffsetMin = (): number => -new Date().getTimezoneOffset();

// §14 Insights (types in ./insights)
import type * as Ins from './insights';
export const postExplain = (body: Ins.ExplainRequest, signal?: AbortSignal) => post<Ins.ExplainResponse>('/api/insights/explain', body, signal);
export const postImpact = (body: Ins.ImpactRequest, signal?: AbortSignal) => post<Ins.ImpactResponse>('/api/insights/impact', body, signal);
export const getInsightExamples = (signal?: AbortSignal) => get<Ins.InsightExamples>('/api/insights/examples', undefined, signal);
export const listFindings = (p: { status?: string; severity?: string; limit?: number }, signal?: AbortSignal) => get<Ins.FindingsResponse>('/api/insights/findings', { ...p }, signal);
export const dismissFinding = (id: string) => post<Ins.Finding>(`/api/insights/findings/${enc(id)}/dismiss`, {});
export const getFindingAlert = (id: string) => get<Ins.FindingAlert>(`/api/insights/findings/${enc(id)}/alert`);
export const getInsightSettings = (signal?: AbortSignal) => get<Ins.InsightSettingsResponse>('/api/insights/settings', undefined, signal);
export const putInsightSettings = (patch: Partial<Ins.InsightSettings>) => request<Ins.InsightSettingsResponse>('PUT', '/api/insights/settings', patch);
export const scanInsights = () => post<{ watched: number; queries: number; ms: number }>('/api/insights/scan', {});
