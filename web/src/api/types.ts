// Every request / response shape from docs/API.md, section by section.
// All timestamps are milliseconds since the Unix epoch, UTC.

export type Ms = number;

// ---------------------------------------------------------------- §1 schema

export type FieldType = 'string' | 'number' | 'id' | 'bool' | 'text';
export type FieldRole = 'dimension' | 'measure' | 'id';

export interface SchemaField {
  name: string;
  type: FieldType;
  role: FieldRole;
  label: string;
}

export interface SchemaDataset {
  name: string;
  label: string;
  description: string;
  default_uniq: string | null;
  text_field: string | null;
  json_field: string | null;
  fields: SchemaField[];
}

export interface Schema {
  datasets: SchemaDataset[];
  aggs: string[];
  scope?: { project_field: string; source_field: string; project_alias: string; params: string[] };
}

export interface ValuesParams {
  dataset: string;
  field: string;
  q?: string;
  from?: Ms;
  to?: Ms;
  limit?: number;
}

export interface ValueCount {
  value: string | number | boolean | null;
  count: number;
}

export interface ValuesResponse {
  values: ValueCount[];
  ms: number;
}

// ----------------------------------------------------------------- §3 query

export type Agg =
  | 'count' | 'uniq' | 'sum' | 'avg' | 'min' | 'max'
  | 'p50' | 'p75' | 'p90' | 'p95' | 'p99' | 'rate'
  | (string & {});

export type QueryShape = 'timeseries' | 'scalar' | 'table';
export type Interval = 'auto' | number;
export type Order = 'desc' | 'asc';

export interface QuerySeries {
  key: string;
  dataset: string;
  agg: Agg;
  field?: string;
  filter?: string;
  label?: string;
  show?: boolean;
}

export interface QueryFormula {
  expr: string;
  label?: string;
}

export interface Query {
  id: string;
  shape: QueryShape;
  series: QuerySeries[];
  formulas?: QueryFormula[];
  filter?: string;
  group_by?: string[];
  limit?: number;
  order?: Order;
  compare?: 'previous';
  // per-query overrides of the batch window
  from?: Ms;
  to?: Ms;
  interval?: Interval;
}

export interface QueryBatchRequest {
  from: Ms;
  to: Ms;
  interval?: Interval;
  tz_offset_min?: number;
  queries: Query[];
}

export interface QueryMeta {
  ms: number;
  source: string;
  rows?: number;
}

export type GroupValue = string | number | boolean | null;

export interface SeriesResult {
  key: string;
  label: string;
  group: Record<string, GroupValue>;
  values: (number | null)[];
  total: number | null;
}

export interface TimeseriesResult {
  id: string;
  shape: 'timeseries';
  interval: number;
  times: Ms[];
  series: SeriesResult[];
  compare?: { times: Ms[]; series: SeriesResult[] };
  meta: QueryMeta;
  error?: undefined;
}

export interface ScalarValue {
  key: string;
  label: string;
  value: number | null;
  prev?: number | null;
}

export interface ScalarResult {
  id: string;
  shape: 'scalar';
  values: ScalarValue[];
  meta: QueryMeta;
  error?: undefined;
}

export interface TableColumn {
  name: string;
  label?: string;
  kind: 'group' | 'value';
}

export type Cell = string | number | boolean | null;

export interface TableResult {
  id: string;
  shape: 'table';
  columns: TableColumn[];
  rows: Cell[][];
  /** Same row order as `rows`, value columns only. */
  compare_rows?: (number | null)[][];
  meta: QueryMeta;
  error?: undefined;
}

export interface ErrorResult {
  id: string;
  error: string;
  shape?: undefined;
  meta?: undefined;
}

export type QueryResult = TimeseriesResult | ScalarResult | TableResult | ErrorResult;

export interface QueryBatchResponse {
  ms: number;
  results: QueryResult[];
}

// ------------------------------------------------------------ §4 rows, SQL

export interface RowsRequest {
  dataset: string;
  from: Ms;
  to: Ms;
  filter?: string;
  limit?: number;
  before?: string | null;
  columns?: string[] | null;
}

export interface RowsResponse {
  columns: string[];
  rows: unknown[][];
  next: string | null;
  ms: number;
}

export interface SqlRequest {
  sql: string;
  from?: Ms;
  to?: Ms;
  limit?: number;
}

export interface SqlColumn {
  name: string;
  type: string;
}

export interface SqlResponse {
  columns: SqlColumn[];
  rows: unknown[][];
  truncated: boolean;
  ms: number;
}

// ------------------------------------------------------ §5 product analyses

export type Actor = 'visitor' | 'user' | 'session';

export interface FunnelStepDef {
  label: string;
  filter: string;
}

/** The funnel body without its window — what a `funnel` widget stores in `query`. */
export interface FunnelSpec {
  steps: FunnelStepDef[];
  window_ms: number;
  actor: Actor;
  filter?: string;
  group_by?: string | null;
}

export interface FunnelRequest extends FunnelSpec {
  from: Ms;
  to: Ms;
}

export interface FunnelStepResult {
  label: string;
  count: number;
  conv_first: number;
  conv_prev: number;
  median_ms: number | null;
}

export interface FunnelGroup {
  group: string;
  counts: number[];
}

export interface FunnelResponse {
  steps: FunnelStepResult[];
  groups?: FunnelGroup[];
  ms: number;
}

export interface RetentionRequest {
  from: Ms;
  to: Ms;
  start_filter: string;
  return_filter: string;
  unit: 'day' | 'week';
  periods: number;
  actor: 'user' | 'visitor';
  filter: string;
  /** Minutes east of UTC: where cohort days start. Defaults to the server's home timezone. */
  tz_offset_min?: number;
}

export interface RetentionCohort {
  start: Ms;
  size: number;
  values: (number | null)[];
}

export interface RetentionResponse {
  unit: 'day' | 'week';
  cohorts: RetentionCohort[];
  ms: number;
}

export interface FlowRequest {
  from: Ms;
  to: Ms;
  anchor: string | null;
  direction: 'after' | 'before';
  depth: number;
  filter: string;
  limit: number;
  by: 'path' | 'name';
}

export interface FlowNode {
  id: string;
  step: number;
  label: string;
  count: number;
}

export interface FlowLink {
  source: string;
  target: string;
  count: number;
}

export interface FlowResponse {
  nodes: FlowNode[];
  links: FlowLink[];
  ms: number;
}

export interface SessionsParams {
  from: Ms;
  to: Ms;
  filter?: string;
  limit?: number;
  before?: string | null;
}

export interface Session {
  session_id: string;
  visitor_id: string;
  user_id: string | null;
  /** The project's slug. */
  site: string;
  /** The source's slug (the part of the project that sent it). */
  origin?: string;
  start: Ms;
  end: Ms;
  duration_ms: number;
  pageviews: number;
  events: number;
  bounce: number;
  entry_path: string;
  exit_path: string;
  source: string;
  channel: string;
  referrer_host?: string;
  country: string;
  region?: string;
  city: string;
  device: string;
  browser: string;
  os: string;
  platform: string;
}

export interface SessionsResponse {
  sessions: Session[];
  next: string | null;
  ms: number;
}

export interface SessionEvent {
  ts: Ms;
  name: string;
  path: string;
  value: number | null;
  duration_ms: number | null;
  props: Record<string, unknown>;
}

export interface SessionEventsResponse {
  events: SessionEvent[];
  ms: number;
}

// ------------------------------------------------------------------- traces

/** A request into a service: the start of a trace, or where it entered another service. */
export interface TraceEntry {
  ts: Ms;
  /** Microseconds past `ts`. */
  us: number;
  trace_id: string;
  span_id: string;
  parent_id: string;
  service: string;
  host: string;
  name: string;
  kind: string;
  entry: 'root' | 'service' | '';
  status: 'ok' | 'error';
  message: string;
  duration_ms: number;
  site: string;
}

export interface TraceSpan extends TraceEntry {
  origin: string;
  attrs: Record<string, unknown> | null;
}

export interface TracesParams {
  from: Ms;
  to: Ms;
  filter?: string;
  sort?: 'newest' | 'slowest';
  limit?: number;
  before?: string | null;
}

export interface TracesResponse {
  traces: TraceEntry[];
  next: string | null;
  ms: number;
}

export interface TraceDetail {
  trace_id: string;
  spans: TraceSpan[];
  logs: { ts: Ms; service: string; level: string; message: string; span_id: string | null }[];
  truncated: boolean;
  ms: number;
}

// ------------------------------------------------------------ §6 dashboards

export type WidgetType =
  | 'timeseries' | 'value' | 'toplist' | 'table' | 'pie'
  | 'geomap' | 'funnel' | 'note' | 'stream' | 'uptime';

export type Unit = '' | 'ms' | 'bytes' | '%' | 'short' | '/s';
export type SeriesStyle = 'line' | 'area' | 'bars';

export interface WidgetLayout {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** UI-owned display options. The server stores them as-is. */
export interface WidgetDisplay {
  style?: SeriesStyle;
  unit?: Unit;
  stacked?: boolean;
  decimals?: number | null;
  /** `value` widgets: draw the trend behind the number. */
  sparkline?: boolean;
  /** `value` widgets: a decrease is good (latency, error rate) — the change is coloured accordingly. */
  invert?: boolean;
  /** `timeseries` widgets: pin the ends of the y axis (0 and 100 for a percentage). Unset = fit the data. */
  y_min?: number | null;
  y_max?: number | null;
  /**
   * `table` widgets: per-column overrides of `unit` / `decimals`, keyed by the column's name in the
   * answer (the series key `a`, `b`… or `f0`, `f1`… for formulas).
   */
  columns?: Record<string, { unit?: Unit; decimals?: number | null }>;
  /** `note` widgets. */
  text?: string;
}

export interface StreamSpec {
  dataset: string;
  filter: string;
}

export type WidgetQuery = Query | FunnelSpec | StreamSpec;

export interface Widget {
  id: string;
  type: WidgetType;
  title: string;
  layout: WidgetLayout;
  query?: WidgetQuery;
  display?: WidgetDisplay;
}

export interface DashboardVariable {
  name: string;
  dataset: string;
  field: string;
  /** `*` = no restriction. */
  value: string;
}

export interface DashboardTime {
  range: string;
}

export interface Dashboard {
  id?: string;
  title: string;
  description?: string;
  tags?: string[];
  time?: DashboardTime;
  refresh_ms?: number;
  variables?: DashboardVariable[];
  widgets: Widget[];
  updated_at?: Ms;
  /** Set by the server: who made it, and who saved it last. Missing on built-in dashboards. */
  owner?: Stamp | null;
  created_by?: Stamp | null;
  created_at?: Ms | null;
  updated_by?: Stamp | null;
  /** Pinned to this project (UUID; a slug is accepted when saving). null / missing: the dashboard
   *  follows the project chosen in the top bar. */
  project?: string | null;
  /** With `project`: pinned to this source of it (UUID). */
  source?: string | null;
}

export interface Stamp {
  id: string;
  name: string;
}

export interface DashboardSummary {
  id: string;
  title: string;
  description: string;
  tags: string[];
  updated_at: Ms;
  widget_count: number;
  owner?: Stamp | null;
  updated_by?: Stamp | null;
  project?: string | null;
  source?: string | null;
}

export interface DashboardListResponse {
  dashboards: DashboardSummary[];
}

export interface OkResponse {
  ok: boolean;
}

// -------------------------------------------------------------- §7 monitors

export interface MonitorInput {
  name: string;
  url: string;
  interval_s: number;
  timeout_ms: number;
  expect_status: number;
  enabled: boolean;
  /** Who to tell when it goes down; null or missing = nobody. */
  notify?: MonitorNotify | null;
  /** The project its checks are filed under (UUID out; a slug is accepted in). null = none. */
  project?: string | null;
}

export interface MonitorNotify {
  channels: string[];
  /** Failed checks in a row before the alert fires. */
  after_failures: number;
  /** Repeat the notification this often while down (0 = once). */
  renotify_min: number;
}

export type MonitorStatus = 'up' | 'down' | 'unknown';

export interface Monitor extends MonitorInput {
  id: string;
  status: MonitorStatus;
  last_checked: Ms | null;
  last_latency_ms: number | null;
  last_error: string | null;
  uptime_24h: number | null;
  uptime_7d: number | null;
  uptime_30d: number | null;
  avg_latency_24h: number | null;
  /** 48 half-hour slots covering the last 24h; fraction of successful probes. */
  bars: (number | null)[];
}

export interface MonitorsResponse {
  monitors: Monitor[];
}

// ------------------------------------------------------------------ §8 live

export type LiveSub =
  | { ch: 'stats'; site: string | null }
  | { ch: 'tail'; dataset: string; filter: string };

export type LiveClientMessage =
  | { op: 'sub'; ch: 'stats'; site: string | null }
  | { op: 'sub'; ch: 'tail'; dataset: string; filter: string }
  | { op: 'unsub'; ch: 'stats' }
  | { op: 'unsub'; ch: 'tail'; dataset: string };

export interface LiveStats {
  ch: 'stats';
  t: Ms;
  eps: number;
  rps: number;
  lps: number;
  visitors: number;
  sessions: number;
  per_sec: number[];
  pages: { path: string; visitors: number }[];
  countries: { country: string; visitors: number }[];
  sources: { source: string; visitors: number }[];
  devices: { device: string; visitors: number }[];
  points: { lat: number; lng: number; city: string; country: string; n: number }[];
}

export type TailItem = { ts: Ms } & Record<string, unknown>;

export interface LiveTail {
  ch: 'tail';
  dataset: string;
  items: TailItem[];
}

export type LiveServerMessage = LiveStats | LiveTail;

// ---------------------------------------------------------------- §9 ingest

export interface IngestResponse {
  accepted: number;
}

// ------------------------------------------------------------------ §10 misc

export interface ClusterNode {
  id: string;
  addr: string;
  voter: boolean;
  leader: boolean;
  /** Only the leader knows these three. */
  behind: number | null;
  seen_ms: number | null;
  up: boolean | null;
}

/** docs/CLUSTER.md. Absent on a single server. */
export interface Cluster {
  state: 'leader' | 'taking over' | 'follower' | 'joining' | 'starting';
  leader?: string | null;
  term?: number;
  leading_for_s?: number | null;
  nodes?: ClusterNode[];
  expected: number;
  log_bytes?: number;
}

export interface Health {
  ok: boolean;
  version: string;
  /** Without a role the answer is only {ok, version, rebuilding}. */
  uptime_s?: number;
  rows?: Record<string, number>;
  db_bytes?: number;
  cluster?: Cluster | null;
}

export interface PerfSource {
  source: string;
  count: number;
  p50: number;
  p95: number;
}

export interface PerfSlow {
  at: Ms;
  ms: number;
  source: string;
  summary: string;
}

export interface PerfBucket {
  le: number;
  count: number;
}

export interface Perf {
  count: number;
  p50: number;
  p95: number;
  p99: number;
  under_10ms: number;
  by_source: PerfSource[];
  slow: PerfSlow[];
  hist: PerfBucket[];
}

export type Role = 'admin' | 'editor' | 'viewer';
export type KeyScope = 'ingest' | 'read' | 'admin';

/** Who the server says is asking. `kind`: a person's login, an API key, the deprecated shared
 *  password, or this computer (demo mode). */
export interface MeUser {
  id: string;
  kind: 'user' | 'shared' | 'local' | 'key';
  name: string;
  email: string;
  /** One role for the whole server; null for a key that can only send data. */
  role: Role | null;
  scope: KeyScope | null;
}

/** A project as setup and the picker need it. */
export interface ProjectRef {
  id: string;
  slug: string;
  name: string;
}

export interface SetupInfo {
  /** No admin exists yet. */
  available: boolean;
  needs_token: boolean;
  /** The database already holds data (a migrated one): offer these instead of a first project. */
  existing_projects: ProjectRef[];
  source_types: SourceType[];
  min_password: number;
}

export interface Me {
  auth_required: boolean;
  authenticated: boolean;
  /** `setup`: no admin yet, show the setup screen. `accounts`: people sign in.
   *  `demo`: open to this computer (serve --demo). */
  mode: 'accounts' | 'setup' | 'demo';
  demo: boolean;
  user: MeUser | null;
  setup: SetupInfo;
  shared_password: boolean;
  /** The lowest role that may use the SQL page. */
  sql_role: Role;
  min_password: number;
  version?: string;
}

// ---------------------------------------------------- accounts and access (docs/PROJECTS.md)

/** A person with a login. */
export interface User {
  id: string;
  email: string;
  name: string;
  role: Role;
  disabled: boolean;
  created_at: Ms;
  updated_at: Ms;
}

/** A login as the people list shows it. */
export interface Member extends User {
  sessions?: number;
  last_seen?: Ms | null;
}

export interface UsersResponse {
  users: Member[];
  shared_password: Role | null;
  min_password: number;
  roles?: Role[];
}

export interface SessionInfo {
  id: string;
  user_id: string;
  created_at: Ms;
  last_seen: Ms;
  expires_at: Ms;
  user_agent: string;
  ip: string;
  current: boolean;
  /** Only in the admin list. */
  email?: string;
  name?: string;
}

export interface AccountResponse {
  user: User;
  sessions: SessionInfo[];
  session_days: number;
}

export interface ApiKey {
  id: string;
  name: string;
  scope: KeyScope;
  /** The project's slug (both spellings), when the key decides one. */
  project?: string | null;
  site: string | null;
  /** The UUID of the source the key belongs to; null for keys made under Settings → API keys. */
  source?: string | null;
  prefix: string;
  created_at: Ms | null;
  created_by: string;
  last_used: Ms | null;
  revoked_at: Ms | null;
  /** Comes from the FEATHERSTAT_INGEST_TOKEN setting; cannot be revoked here. */
  builtin: boolean;
  /** Present once, in the answer to creating the key. */
  token?: string;
}

export interface KeysResponse {
  keys: ApiKey[];
  /** True only in demo mode: data can be sent without a key. */
  ingest_open: boolean;
}

export interface AuditEntry {
  id: string;
  ts: Ms;
  actor: string;
  kind: 'user' | 'key' | 'shared' | 'local' | 'cli' | 'anonymous';
  action: string;
  target: string;
  ip: string;
  detail: Record<string, unknown> | null;
}

export interface AuditResponse {
  entries: AuditEntry[];
  next: string | null;
  retention_days: number;
}

export type InvitationStatus = 'pending' | 'accepted' | 'revoked' | 'expired';

export interface Invitation {
  id: string;
  email: string | null;
  role: Role;
  created_by: string;
  created_at: Ms;
  expires_at: Ms;
  accepted_at: Ms | null;
  accepted_by: string | null;
  revoked_at: Ms | null;
  status: InvitationStatus;
  /** Only in the answer to creating it. */
  token?: string;
  path?: string;
  url?: string;
  emailed?: boolean;
}

export interface InvitationsResponse {
  invitations: Invitation[];
  smtp: boolean;
  default_days: number;
}

/** `GET /api/invitations/accept?token=`: what an invitation link offers. */
export interface InviteInfo {
  valid: boolean;
  role: Role;
  email: string | null;
  account_exists: boolean;
  signed_in_as: string | null;
  min_password: number;
}

// ------------------------------------------------ projects and sources (docs/PROJECTS.md)

export type SourceType = 'website' | 'mobile_app' | 'backend_service' | 'database' | 'other';

/** One part of a project that sends data. A listed source never contains a key. */
export interface Source {
  id: string;
  project_id: string;
  /** The project's slug. */
  project: string;
  slug: string;
  name: string;
  type: SourceType;
  domains: string[];
  created_at: Ms;
  updated_at: Ms;
  removed_at: Ms | null;
  active_keys: number;
  key_prefixes: string[];
  /** When one of its keys was last used; null = never (since the server started counting). */
  last_used: Ms | null;
  /** How to connect it, with `{KEY}` where the key goes. */
  snippet_template: string;
}

export interface Project extends ProjectRef {
  created_at: Ms;
  updated_at: Ms;
  removed_at: Ms | null;
  sources: Source[];
}

export interface ProjectsResponse {
  projects: Project[];
  source_types: SourceType[];
  public_url: string | null;
  url_placeholder: string;
  key_placeholder: string;
}

export interface SourceInput {
  name: string;
  slug?: string;
  type: SourceType;
  domains?: string[];
}

/** A key that was just made: `token` and `snippet` exist in this one answer only. */
export interface NewKey extends ApiKey {
  token: string;
  snippet: string;
  revoked?: string[];
}

export interface SourceCreated {
  source: Source;
  key: ApiKey & { token: string };
  snippet: string;
}

export interface SourceKeysResponse {
  source: Source;
  keys: ApiKey[];
  snippet_template: string;
}

export interface SetupResponse {
  ok: boolean;
  user: User;
  project: Omit<Project, 'sources'> | null;
  source?: Source;
  key?: ApiKey & { token: string };
  snippet?: string;
}

export interface BackupResult {
  ok: boolean;
  file: string;
  bytes: number;
  ms: number;
  method?: string;
}

export interface ApiErrorBody {
  error: string;
}

// ------------------------------------------------------------------ §11 alerts

export type AlertOp = 'above' | 'above_or_equal' | 'below' | 'below_or_equal' | 'equals' | 'not_equals';
export type AlertNoData = 'ok' | 'alert' | 'keep';
export type AlertSeverity = 'critical' | 'warning' | 'info';
export type AlertState = 'ok' | 'pending' | 'firing' | 'no_data' | 'unknown' | 'paused';

export interface AlertCondition {
  op: AlertOp;
  threshold: number;
  warning?: number | null;
}

/** The part of a §3 Query a rule keeps. */
export interface AlertQuery {
  series: QuerySeries[];
  formulas?: QueryFormula[];
  filter?: string;
  group_by?: string[];
}

export interface AlertRuleInput {
  name: string;
  query: AlertQuery;
  condition: AlertCondition;
  window_s: number;
  interval_s: number;
  for_s: number;
  no_data: AlertNoData;
  severity: AlertSeverity;
  channels: string[];
  enabled: boolean;
  renotify_min: number;
  message: string;
  /** The rule watches this project only (UUID out; a slug is accepted in). null = all projects. */
  project?: string | null;
  /** With `project`: this source of it only. */
  source?: string | null;
}

export interface AlertStatus {
  state: AlertState;
  /** "warning" when only the warning line is crossed, otherwise the rule's severity. */
  level?: string | null;
  value?: number | null;
  group?: Record<string, string>;
  since?: Ms | null;
  muted: boolean;
  groups: number;
  firing: number;
  pending: number;
  last_eval?: Ms | null;
  eval_ms?: number;
  error?: string | null;
}

export interface AlertGroupState {
  rule_id: string;
  rule_name: string;
  severity: AlertSeverity;
  group_key: string;
  group: Record<string, string>;
  state: 'ok' | 'pending' | 'firing' | 'no_data';
  level: string | null;
  value: number | null;
  since: Ms;
  started_at: Ms | null;
  notified: boolean;
  muted?: boolean;
  monitor_id?: string | null;
}

export interface AlertRule extends AlertRuleInput {
  id: string;
  muted_until: Ms | null;
  /** Set on the rule behind an uptime monitor's "Notify" setting. */
  monitor_id: string | null;
  created_at: Ms;
  updated_at: Ms;
  status: AlertStatus;
  /** Only on GET /api/alerts/{id} and on answers to writes. */
  groups?: AlertGroupState[];
}

export interface AlertsResponse {
  alerts: AlertRule[];
}

export interface AlertStatesResponse {
  states: AlertGroupState[];
}

export interface AlertSummary {
  firing: number;
  pending: number;
  rules_firing: number;
  rules: number;
  muted: number;
  heartbeat: { configured: boolean; url?: string; healthy?: boolean; last_ok?: Ms | null; last_error?: string | null };
}

export interface AlertHistoryItem {
  id: string;
  ts: Ms;
  kind: 'transition' | 'notification';
  rule_id: string;
  rule_name: string;
  group: Record<string, string>;
  group_key: string;
  value?: number | null;
  // transitions
  from?: string;
  to?: string;
  level?: string | null;
  threshold?: number;
  // notifications
  event?: 'firing' | 'resolved' | 'reminder' | 'test';
  channel_id?: string;
  channel_name?: string;
  channel_type?: ChannelType;
  ok?: boolean;
  error?: string | null;
  attempts?: number;
}

export interface AlertHistoryResponse {
  history: AlertHistoryItem[];
  next: string | null;
}

export interface AlertPreviewSeries {
  group_key: string;
  group: Record<string, string>;
  values: (number | null)[];
  /** How many times it would have gone to firing. */
  fired: number;
  /** Spans past the threshold. */
  firing: [Ms, Ms][];
  /** Spans firing at the warning level only. */
  warning: [Ms, Ms][];
  pending: [Ms, Ms][];
}

export interface AlertPreview {
  from: Ms;
  to: Ms;
  step_ms: number;
  times: Ms[];
  series: AlertPreviewSeries[];
  groups: number;
  groups_fired: number;
  notifications: number;
  condition: AlertCondition;
  window_s: number;
  for_s: number;
  ms: number;
}

export type ChannelType = 'webhook' | 'slack' | 'email';

export interface ChannelInput {
  name: string;
  type: ChannelType;
  enabled?: boolean;
  /** webhook, slack. Comes back masked; send the masked value to keep the stored one. */
  url?: string;
  /** webhook: extra request headers (values come back masked). */
  headers?: Record<string, string>;
  /** email */
  to?: string[];
}

export interface Channel extends ChannelInput {
  id: string;
  enabled: boolean;
  created_at: Ms;
  updated_at: Ms;
  last_delivery: { at: Ms; ok: boolean; error: string | null; event: string; rule_name: string } | null;
}

export interface ChannelsResponse {
  channels: Channel[];
  /** False until FEATHERSTAT_SMTP_URL and FEATHERSTAT_SMTP_FROM are set on the server. */
  smtp_configured: boolean;
}

export interface ChannelTestResult {
  ok: boolean;
  error: string | null;
  ms: number;
}

// ------------------------- §13 sites, settings, scrubbing, privacy, retention

export interface BeaconCounters {
  accepted: number;
  duplicate: number;
  rate_limited: number;
  rejected: number;
  /** Dropped beacons by the reason of §9: `bot`, `origin_not_allowed`, `opt_out`, `quota`, … */
  by_reason: Record<string, number>;
}

export interface SiteInput {
  id?: string;
  name?: string;
  /** Allowlist of page hosts; `*.example.com` = the domain and every subdomain. Empty = any page. */
  domains: string[];
  daily_quota: number | null;
  /** true / false override the server-wide setting for this site; null follows it. */
  honor_gpc: boolean | null;
  honor_dnt: boolean | null;
  beacon_rate: number | null;
  beacon_burst: number | null;
}

export interface Site extends SiteInput {
  id: string;
  name: string;
  created_at: Ms;
  updated_at: Ms;
  /** null until the quota has been consulted since the server started. */
  events_today: number | null;
  counters: BeaconCounters;
}

export interface SitesResponse {
  sites: Site[];
  known_sites_only: boolean;
}

export interface ScrubRule {
  name: string;
  pattern: string;
  replacement: string | null;
}

export interface IngestSettings {
  beacon_ip_rate: number;
  beacon_ip_burst: number;
  beacon_site_rate: number;
  beacon_site_burst: number;
  api_ip_rate: number;
  api_ip_burst: number;
  max_rows_per_s: number;
  breaker_window_s: number;
  breaker_cooldown_s: number;
  known_sites_only: boolean;
  filter_bots: boolean;
  filter_referrer_spam: boolean;
  filter_datacenter: boolean;
  blocked_referrers: string[];
  honor_gpc: boolean;
  honor_dnt: boolean;
  max_event_age_days: number;
  idempotency_window_s: number;
  otlp_dedupe_window_s: number;
  trace_sample_pct: number;
}

export interface ScrubSettings {
  enabled: boolean;
  email: boolean;
  jwt: boolean;
  token: boolean;
  secret: boolean;
  card: boolean;
  ip: boolean;
  hash_user_id: boolean;
  deny_keys: string[];
  url_params: string[];
  rules: ScrubRule[];
}

export interface PrivacySettings {
  user_attr_keys: string[];
}

export type RetentionKey = 'default_days' | 'events' | 'sessions' | 'requests' | 'logs' | 'metrics' | 'checks' | 'spans';
export type RetentionSettings = Record<RetentionKey, number | null>;

export interface ServerSettings {
  ingest: IngestSettings;
  scrub: ScrubSettings;
  privacy: PrivacySettings;
  retention: RetentionSettings;
}

export type SettingsSectionName = keyof ServerSettings;

/** A partial document for PUT: only the keys given change; null = back to the default. */
export type SettingsPatch = { [S in SettingsSectionName]?: { [K in keyof ServerSettings[S]]?: ServerSettings[S][K] | null } };

export interface SettingsResponse {
  /** What is in effect. */
  settings: ServerSettings;
  /** Only what was set through this API. */
  saved: { [S in SettingsSectionName]?: Partial<ServerSettings[S]> };
  /** Built-ins with this server's flags and environment applied. */
  defaults: ServerSettings;
}

export interface IngestApiCounters {
  requests: number;
  accepted_rows: number;
  rejected_rows: number;
  duplicate_rows: number;
  duplicate_requests: number;
  rate_limited: number;
  circuit_breaker: number;
  unavailable: number;
}

export interface IngestStats {
  /** When the server started: every counter here counts from then. */
  since: Ms;
  beacons: { total: BeaconCounters; sites: Record<string, BeaconCounters> };
  api: Record<string, Partial<IngestApiCounters>>;
  breaker: { state: 'closed' | 'open' | 'disabled'; max_rows_per_s: number; open_until: Ms | null; trips: number; last_trip_at: Ms | null; refused_requests: number; refused_rows: number };
  scrubbed: Record<string, number>;
  limiter_keys: Record<string, number>;
  idempotency_keys: number;
}

export interface ScrubTestRequest {
  text?: string;
  json?: unknown;
  /** Partial scrub settings to try instead of the saved ones. */
  scrub?: Partial<ScrubSettings>;
}

export interface ScrubTestResponse {
  text?: string | null;
  json?: unknown;
}

export interface PrivacySubjectRequest {
  user_id?: string;
  visitor_id?: string;
}

export type PrivacyCounts = Record<'events' | 'sessions' | 'logs', number>;

export interface EraseResponse {
  ok: boolean;
  dry_run: boolean;
  subject: { id_hash: string; matched_user_ids: number };
  deleted: PrivacyCounts | null;
  would_delete?: PrivacyCounts;
  rollups?: { closed_days_rebuilt: number; today_rebuilt: boolean };
  journal?: { rotated: boolean; segments_before: number; segments_after: number; note?: string };
  remains?: {
    aggregates?: string;
    backups?: { dir?: string | null; files?: number; oldest_at?: Ms | null; keep?: number; every_s?: number | null; note?: string };
    elsewhere?: string;
    new_data?: string;
  };
  ms: number;
}

export interface Erasure {
  ts: Ms;
  actor: string;
  id_hash: string;
  kind: string;
  detail: { deleted?: Partial<PrivacyCounts>; matched_user_ids?: number; visitor?: boolean } | null;
}

export interface RetentionDataset {
  dataset: string;
  /** null = kept for ever. */
  days: number | null;
  rows: number;
  oldest_ts: Ms | null;
  newest_ts: Ms | null;
}

export interface RetentionRun {
  at: Ms;
  datasets: Record<string, { days: number | null; cutoff: Ms | null; deleted: number }>;
  db_bytes_before?: number;
  db_bytes_after?: number;
}

export interface RetentionResponse13 {
  datasets: RetentionDataset[];
  settings: RetentionSettings;
  last_run: RetentionRun | null;
  db_bytes: number;
  note: string;
}
