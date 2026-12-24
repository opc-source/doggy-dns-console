export interface SeriesPoint {
  ts: number
  queries: number
  failures: number
}

export interface Overview {
  windowMinutes: number
  instancesOnline: number
  instancesTotal: number
  queries: number
  failures: number
  successRate: number | null
  p95LatencyMs: number | null
  series: SeriesPoint[]
}

export interface FailureGroup {
  key: string
  traceId: string | null
  query: string
  qtype: string
  instance: string | null
  authority: string | null
  responseCode: string
  error: string | null
  count: number
  firstSeen: number
  lastSeen: number
  durationMs: number | null
}

export interface LogRecord {
  ts: number
  severity: string
  message: string
  traceId: string | null
  spanId: string | null
  fields: Record<string, unknown>
}

export interface SpanRecord {
  spanId: string
  name: string
  durationMs: number | null
  status: string
  attributes: Record<string, unknown>
}

export interface Instance {
  id: string
  host: string
  version: string | null
  online: boolean
  lastSeen: number
  mcpReachable: boolean
}

export interface PluginInfo {
  order: number
  kind: string
  enabled: boolean
  details: Record<string, unknown>
}

export interface LogLevelState {
  stdout: string | null
  otlp: string | null
}

export type FlushStrategy = 'clear' | 'refresh'

/** One answer record a refresh re-resolution produced (RDATA in text form). */
export interface AnswerRecord {
  /** Record owner, FQDN-normalized. */
  name: string
  recordType: string
  ttl: number
  data: string
}

export interface RefreshedName {
  name: string
  recordType: string
  /** `NOERROR`, `NODATA`, `NXDOMAIN`, `SERVFAIL`, or another RFC mnemonic. */
  status: string
  answers: number
  records: AnswerRecord[]
}

/** What one `flush_cache` call did, per layer; mirrors `CacheFlushResult`. */
export interface CacheFlushResult {
  strategy: FlushStrategy
  recordTypes: string[]
  /** The view a refresh resolved through; `null` for `clear` and `all`. */
  view: string | null
  /** `null` when the XDP layer did not run (disabled, or a refresh). */
  xdp: { entriesRemoved: number } | null
  resolvers: string[]
  refreshed: RefreshedName[]
}

export type AclDefault = 'allow' | 'deny'
export type AclAction = 'refuse' | 'drop'

/** The whole policy `set_acl` replaces in one step; deny wins over allow. */
export interface AclPolicy {
  enabled: boolean
  default: AclDefault
  allow: string[]
  deny: string[]
  action: AclAction
}

/** The policy in force plus the counters it has produced since startup. */
export interface AclState {
  policy: AclPolicy
  denied: number
  dropped: number
}

/** The whole `[rrl]` policy `set_rrl` replaces in one step; 0 rates are unlimited. */
export interface RrlPolicy {
  enabled: boolean
  positive_per_second: number
  nodata_per_second: number
  nxdomain_per_second: number
  referral_per_second: number
  errors_per_second: number
  all_per_second: number
  bytes_per_second: number
  window_secs: number
  slip: number
  ipv4_prefix_len: number
  ipv6_prefix_len: number
  log_only: boolean
  exempt_clients: string[]
  max_table_size: number
}

/** The RRL policy in force plus the process-lifetime counters. */
export interface RrlState {
  policy: RrlPolicy
  candidates: number
  exempt: number
  /** Every over-limit verdict, `log_only` included. */
  overLimit: number
  dropped: number
  truncated: number
  logged: number
}

export interface ReloadStatus {
  source: string
  loadedFrom: string
  generation: number
  lastResult: string | null
  lastRemoteSuccess: number | null
  lastApplied: number | null
  inProgress: boolean
  persisted: boolean
  kernelPending: boolean
  overrides: string[]
  lastError: string | null
}

export interface PlannedChange {
  plugin: string
  kind: string
  action: string
  fields: string[]
  cache: string
}

export interface ReloadOutcome {
  result: string
  dryRun: boolean
  generation: number
  changes: PlannedChange[]
  restartRequired: string[]
  message: string | null
}

export type ExplainDecision = 'allow' | 'deny'
export type ExplainAclAction = 'refuse' | 'drop'
export type ExplainCacheState = 'hit' | 'stale' | 'miss'

export interface ExplainSqlCache {
  state: ExplainCacheState
  remainingTtlSecs: number | null
}

export interface ExplainSqlResult {
  status: string
  aa: number
  ra: number
}

export interface ExplainSql {
  mode: string | null
  cache: ExplainSqlCache | null
  soaSerial: number | null
  result: ExplainSqlResult | null
}

export interface ExplainRoute {
  plugin: string
  kind: string
  matchedZone: string | null
  authoritative: boolean | null
  sql: ExplainSql | null
  cacheInspectable: boolean | null
  reason: string | null
}

export interface ExplainResolution {
  status: string
  aa: number
  ra: number
  answeredBy: string | null
  answers: number
}

/** One `explain_query` outcome; mirrors `ExplainResult`. */
export interface ExplainResult {
  query: { name: string; recordType: string; clientIp: string }
  view: string
  acl: { decision: ExplainDecision; action: ExplainAclAction | null }
  xdp: { enabled: boolean }
  route: ExplainRoute | null
  resolution: ExplainResolution | null
  reason: string | null
}

export interface RuntimeStatus {
  signals: Record<string, unknown>
  logs?: LogLevelState | null
  acl?: AclState | null
  rrl?: RrlState | null
}

export interface InstanceDetail {
  instance: Instance
  pid: number | null
  status: string | null
  uptimeSeconds: number | null
  startedAt: string | null
  listenAddr: string | null
  protocols: string[]
  plugins: PluginInfo[]
  configToml: string | null
  redactedKeys: string[]
  /** Runtime override names reported by `get_config.overrides`. */
  configOverrides: string[]
  runtime: RuntimeStatus | null
  /** `get_reload_status` payload; `null` when the tool is unavailable. */
  reload: ReloadStatus | null
  /** Whether this console process holds the control-plane credential and may
   * issue runtime controls; mirrors `ConsoleService::control_enabled`. */
  controlEnabled: boolean
  /** Failure rows for this host inside the requested bracket; `null` means the
   * telemetry source could not count them — the drawer renders an em dash
   * rather than a fabricated zero (mirrors `Option<u64>` in `src/domain.rs`). */
  failureCount: number | null
}

export interface Connections {
  openobserve: { ok: boolean; latencyMs: number }
  openobserveMcp: { ok: boolean; latencyMs: number }
  mcp: { reachable: number; total: number }
  model: { configured: boolean }
}

export interface SessionSummary {
  id: string
  appName: string
  userId: string
  lastUpdateTime: number
  events: SessionEvent[]
  state: Record<string, unknown>
}

export interface SessionEventPart {
  text?: string
  thinking?: string
  /** A function-call part is untagged: it carries the call fields directly. */
  name?: string
  args?: unknown
  id?: string
  functionResponse?: { name: string; response: unknown }
}

export interface SessionEvent {
  id?: string
  author?: string
  content?: {
    role?: string
    parts?: SessionEventPart[]
  }
}

export type MatchQuality = 'exact' | 'host_ip' | 'host' | 'none'
export type MissingEvidence =
  | 'instance_unreachable'
  | 'instance_not_found'
  | 'spans_unavailable'
  | 'metrics_unavailable'
  | 'logs_truncated'

/**
 * The subset of `FailureQuery` the drawer sends: the absolute bracket plus the
 * echoes. It deliberately omits `windowMinutes`/`limit` — the bracket owns the
 * range, so the server never resolves a window for an investigation.
 */
export interface InvestigationFilter {
  from: number
  to: number
  domain: string | null
  responseCode: string | null
  instance: string | null
}

/**
 * Filter echo inside an evidence bundle.
 *
 * Deliberately range-free: the fingerprint is computed over the trace's own
 * evidence, so widening the bracket reuses the stored analysis by design.
 * Mirrors `EvidenceFilter` in `src/evidence/model.rs`.
 */
export interface EvidenceFilter {
  domain: string | null
  responseCode: string | null
  instance: string | null
}

export interface EvidenceBundle {
  traceId: string
  filter: EvidenceFilter
  generatedAt: number
  fingerprint: string
  group: FailureGroup
  instance: EvidenceInstance | null
  logs: EvidenceLogs
  spans: EvidenceSpans
  metrics: EvidenceMetrics | null
  missing: MissingEvidence[]
}

export interface EvidenceLogs {
  items: EvidenceLog[]
  total: number
  truncated: boolean
  omitted: number
}

export interface EvidenceLog {
  id: string
  ts: number
  severity: string
  message: string
  spanId: string | null
  query: string | null
  qtype: string | null
  responseCode: string | null
  error: string | null
}

export interface EvidenceSpans {
  items: EvidenceSpan[]
  total: number
  truncated: boolean
}

export interface EvidenceSpan {
  id: string
  spanId: string
  name: string
  durationMs: number | null
  status: string
}

export interface EvidenceInstance {
  matchQuality: MatchQuality
  identity: InstanceIdentity
  reachable: boolean
  status: string | null
  pid: number | null
  uptimeSeconds: number | null
  listenAddr: string | null
  plugins: EvidencePlugin[]
  config: EvidenceConfig | null
  runtime: Record<string, unknown> | null
  missing: MissingEvidence[]
}

export interface InstanceIdentity {
  serviceInstanceId?: string
  host?: string
  ip?: string
}

export interface EvidencePlugin {
  id: string
  order: number
  kind: string
  enabled: boolean
  details: unknown
}

export interface EvidenceConfig {
  id: string
  content: string
  redactedKeys: string[]
}

export interface EvidenceMetrics {
  range: EvidenceRange
  host: EvidenceHostMetrics | null
  global: MetricCounts
  queriesId: string
  failuresId: string
}

export interface EvidenceRange {
  start: number
  end: number
}

export interface EvidenceHostMetrics {
  name: string
  queries: number
  failures: number
  queriesId: string
  failuresId: string
}

export interface MetricCounts {
  queries: number
  failures: number
}

export type AnalysisStatus = 'ok' | 'insufficient_evidence' | 'unavailable' | 'invalid'

export type VerdictCategory =
  | 'upstream_unreachable'
  | 'upstream_timeout'
  | 'upstream_refused'
  | 'policy_refused'
  | 'config_invalid'
  | 'nacos_stale'
  | 'xdp_path'
  | 'unknown'

export type Confidence = 'low' | 'medium' | 'high'
export type FindingKind = 'observed' | 'inferred'
export type RiskLevel = 'low' | 'medium' | 'high'

export interface AnalysisResult {
  status: AnalysisStatus
  verdict: AnalysisVerdict
  findings: Finding[]
  nextSteps: NextStep[]
  notDeterminable: string[]
}

export interface AnalysisVerdict {
  category: VerdictCategory
  summary: string
  confidence: Confidence
}

export interface Finding {
  claim: string
  evidenceIds: string[]
  kind: FindingKind
}

export interface NextStep {
  action: string
  reason: string
  risk: RiskLevel
}

export interface ToolCallAudit {
  name: string
  canonicalArgs: unknown
  durationMs: number
  resultHash: string
  summary: string
}

export type InvestigationStatus = 'queued' | 'running' | 'succeeded' | 'failed' | 'invalid'

export interface AnalysisSnapshot {
  analysisId: string
  traceId: string
  status: InvestigationStatus
  attempt: number
  toolCallCount: number
  /** Epoch milliseconds, like every evidence timestamp. */
  startedAt: number
  /** Epoch milliseconds; null while the attempt has not finished. */
  finishedAt: number | null
  filter: EvidenceFilter
  evidenceFingerprint: string
  model: string
  promptVersion: string
  verdictCategory: VerdictCategory | null
  confidence: Confidence | null
  result: AnalysisResult | null
  toolCalls: ToolCallAudit[]
  error: string | null
}

export interface AnalysisAccepted {
  analysisId: string
}

export interface AnalysisMarker {
  id: string
  traceId: string
  status: InvestigationStatus
  verdictCategory: VerdictCategory | null
  confidence: Confidence | null
  attempt: number
  /** Epoch milliseconds, like every evidence timestamp. */
  createdAt: number
  /** Epoch milliseconds; null while the attempt has not finished. */
  finishedAt: number | null
}
