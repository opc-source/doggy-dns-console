# Doggy DNS Console

An AI-first operations console for [doggy-dns](../doggy-dns). The dashboard reads
OpenObserve REST; the copilot uses OpenObserve MCP (allowlisted read-only tools) and the
doggy-dns instance MCP. The console stays read-only until `MCP_TOKEN` is set — that token also
unlocks the instance runtime controls: log level, access control, response rate limiting,
configuration reload, response-cache flush and query explanation. No login: bind it to
loopback by default.

## Quick start (no external services)

```bash
# terminal 1
CONSOLE_DEMO=1 cargo run

# terminal 2
cd doggy-dns-ui && bun install && bun run dev
# open http://localhost:5173
```

`CONSOLE_DEMO=1` uses built-in fixtures and a scripted model, so the overview, failure drawer,
the runtime log-level panel, the access-control and RRL policies, configuration reload, the
response-cache flush, the query explanation (all simulated in-process) and one AI turn work
without OpenObserve, doggy-dns, or an API key. The production build can be served by the Rust binary:

```bash
cd doggy-dns-ui && bun run build
cd .. && CONSOLE_DEMO=1 cargo run
# open http://127.0.0.1:8787
```

## Real deployment

1. Copy `.env.example` to `.env` and fill it in.
2. Set `OPENOBSERVE_BASE_URL`, `OPENOBSERVE_ORG`, and either `OPENOBSERVE_USER`/`OPENOBSERVE_PASSWORD` or `OPENOBSERVE_TOKEN`.
3. Set `MODEL_*` for any OpenAI-compatible endpoint. `MODEL_BASE_URL` falls back to
   `OPENAI_BASE_URL`, and `MODEL_API_KEY` falls back to `QWEN_API_KEY` then `OPENAI_API_KEY`.
4. Instances are discovered automatically from OpenObserve telemetry: doggy-dns
   exports `host.name`, `doggy_dns.ip_addr` and `doggy_dns.control.port`, which
   the console joins into `http://{ip_addr}:{control_port}/mcp`. Nodes that
   publish no address are probed at `http://{host}:{MCP_CONTROL_PORT}/mcp`
   (default `19090`). `doggy_dns.ip_addr` is the DNS listener's reachable
   address; if the control plane binds a different interface, list that node in
   `MCP_ENDPOINTS` instead. Set `MCP_TOKEN` to the control-plane token. The same
   token is the write switch: with it the console may change each node's runtime
   log filters, replace its access-control and RRL policies, reload its configuration,
   flush its response caches and explain hypothetical queries; without it the console
   is read-only.
5. Optional: set `MCP_ENDPOINTS` (comma separated) to probe extra or
   misconfigured nodes that never reach OpenObserve.
6. `cargo run`.

The console consumes all eleven control-plane tools: the read-only `get_status`, `list_plugins`,
`get_config`, `get_runtime_status` and `get_reload_status`, plus `set_log_level`, `flush_cache`,
`set_acl`, `set_rrl`, `reload_config` and `explain_query` when `MCP_TOKEN` is set. The instance
drawer shows pid/status, plugins, the redacted TOML (with masked keys and runtime overrides
listed), live signals (Nacos subscriptions, SQL zones, recursive reachability, config delivery,
XDP attachment), the current `stdout`/`otlp` log filters, the effective ACL policy with its
`denied`/`dropped` counters, the RRL policy with its `candidates`/`exempt`/`overLimit`/`dropped`/
`truncated`/`logged` counters, and the reload status (source, generation, last result, overrides).
With the token it can apply EnvFilter-style directives or reset them (non-destructive, idempotent,
affects both outputs, does not survive a restart); purge cached answers by name (clear or refresh,
with an optional refresh view) or entirely, reporting the per-layer outcome and refreshed rows;
replace the whole ACL or RRL policy or reset each to the startup policy; dry-run or apply a
configuration reload with an optional expected generation, reporting the field plan, restart
requirements and message; and explain a hypothetical query (view, ACL verdict, route/SQL cache
detail and optional active resolution). Without the token the control endpoints answer
`503 not_configured`, the drawer says so, and the Copilot does not register
`set_instance_log_level`, `flush_instance_cache`, `set_instance_acl`, `set_instance_rrl`,
`reload_instance_config` or `explain_instance_query`.
`MCP_TOKEN` is sent as a bearer token to every probed
endpoint — static and discovered alike — so anyone able to publish metrics for this OpenObserve
org can make the console present that token to an address of their choosing; keep the metric
stream trusted or leave `MCP_TOKEN` unset. Per-node tokens are not supported yet.

OpenObserve MCP is optional but recommended. If `/api/{org}/mcp` returns 404, enable it on the
OpenObserve instance (`O2_AI_ENABLED=true`, and `O2_TOOL_API_URL` where required). The console
only registers an allowlist: `StreamList`, `StreamSchema`, `SearchSQL`, `PrometheusQuery`,
`PrometheusRangeQuery`, `GetLatestTraces`, `GetTraceDAG`, `SearchAround`. It never exposes
`tool_search`, `tools_call`, or any write tool to the model. OpenObserve OSS has no granular
RBAC for MCP, so use a dedicated account and network restrictions.

Run the probes after upgrading OpenObserve:

```bash
cargo run --bin openobserve_probe       # REST streams, sample logs and metrics
cargo run --bin openobserve_mcp_probe  # MCP tools and allowlisted schemas
```

## Failure investigations

Opening a failure first loads a deterministic **evidence bundle** and then, when
analysis is available, starts a read-only forensic analysis of that bundle.
Evidence never depends on the model; analysis never blocks the evidence view.

### Overview and instance APIs

```
GET /api/overview?from=&to=&windowMinutes=
GET /api/instances/{id}?from=&to=&windowMinutes=
POST /api/instances/{id}/log-level
POST /api/instances/{id}/flush-cache
POST /api/instances/{id}/acl
POST /api/instances/{id}/rrl
POST /api/instances/{id}/reload-config
POST /api/instances/{id}/explain-query
```

Both bind the same `RangeQuery` struct (`windowMinutes`, `from`, `to`, epoch
milliseconds) and resolve it through the same `Range::resolve` rule as the failure
family (`src/api/mod.rs`, `src/domain.rs`). Those three parameters are the whole
contract: `/api/overview` takes no `domain`, `responseCode` or `instance` filter.
`GET /api/instances` (the list) accepts no query at all — it stays the only
bracket-free endpoint, because its rows are identity and reachability, not a time
series.

`POST /api/instances/{id}/log-level` takes exactly one of
`{"directives": "doggy_dns_nacos=debug,hickory_proto=info"}` or `{"reset": true}`. `{id}` must be
the instance's exact id (not a host alias), so a write cannot land on a sibling process on the
same host. The shape is validated locally: both, neither, empty directives, or a malformed body
is `400 invalid_request`. The answer is the directives now in force,
`{"stdout": "...", "otlp": "..."}`, with `null` for a disabled output. It answers
`503 not_configured` when `MCP_TOKEN` is unset, `404` for an unknown instance, `400` when the
node's MCP build rejects the directives or the id is a host alias, and `502 mcp_control_failed`
when a known instance's control endpoint is unreachable or the control call otherwise fails.
Control transport detail (endpoint and upstream body) is logged in the console, not returned to
the caller or model. The instance detail carries `controlEnabled` so the drawer only renders the
editor on a console that may write.

`POST /api/instances/{id}/flush-cache` takes exactly one of `{"names": ["a.example.com"], ...}`
or `{"all": true}`. `names` accepts `recordTypes` (defaults to A, AAAA on the
node) and `strategy`: `clear` (default) drops entries (SQL lazy, native, forward and XDP layers;
a full flush also includes recursive caches); `refresh` re-resolves every (name, type)
through the server and requires `names`, so it never combines with `all` or a full flush.
`view` selects the view a refresh resolves through and is only valid with `refresh` (omitted
means `default`; never valid with `all` or `clear`), and the answer echoes the view it used. The
answer reports what each layer did: `{"strategy", "recordTypes", "view", "xdp":
{"entriesRemoved": n} | null, "resolvers": [...], "refreshed":
[{"name", "recordType", "status", "answers", "records": [{"name", "recordType", "ttl", "data"}]}]}`
— `view` is `null` and `xdp` is `null` when those layers did not run, and each refreshed row
carries the RFC status mnemonic (NOERROR/NODATA/NXDOMAIN/SERVFAIL/…) with the records it
resolved to. `{id}` and the same error codes apply as for
log-level; a node-side rejection arrives as `400` with the control plane's own message.

`POST /api/instances/{id}/acl` takes exactly one of `{"policy": {...}}` or `{"reset": true}`.
`policy` is the whole replacement: `{"enabled", "default": "allow"|"deny", "allow": [CIDR, ...],
"deny": [CIDR, ...], "action": "refuse"|"drop"}`; `deny` wins over `allow`, a bare address is a
`/32` or `/128`, and a disabled policy serves everyone. Missing fields fall back to the instance
defaults, while an unknown key or enum value is `400 invalid_request` rather than a silently
weaker policy. The answer is the effective state, `{"policy": {...}, "denied": n, "dropped": n}`;
the counters are cumulative since process start and a set or reset does not clear them. `{id}`
and the same error codes apply as for log-level; the change is runtime-only and never written to
the config file.

`POST /api/instances/{id}/rrl` takes exactly one of `{"policy": {...}}` or `{"reset": true}`.
`policy` replaces the whole `[rrl]` policy using the config's snake_case field names
(`enabled`, `positive_per_second`, `nodata_per_second`, `nxdomain_per_second`,
`referral_per_second`, `errors_per_second`, `all_per_second`, `bytes_per_second`, `window_secs`,
`slip`, `ipv4_prefix_len`, `ipv6_prefix_len`, `log_only`, `exempt_clients`, `max_table_size`);
missing fields fall back to the instance defaults (including `enabled = false`), `0` rates mean
unlimited, and an unknown key is `400 invalid_request`. The answer is the effective state,
`{"policy": {...}, "candidates", "exempt", "overLimit", "dropped", "truncated", "logged"}`;
counters are cumulative since process start. `{id}` and the same error codes apply as for
log-level; the change is runtime-only and never written to the config file.

`POST /api/instances/{id}/reload-config` takes `{"dryRun": true|false, "expectedGeneration": n}`
(both optional; `dryRun` defaults to false). `expectedGeneration` fails before acting when the
running generation differs, and a change during preparation returns `result: "superseded"`.
The answer is `{"result", "dryRun", "generation", "changes": [{"plugin", "kind", "action",
"fields", "cache"}], "restartRequired": [...], "message"}` where `result` is one of `planned`,
`applied`, `unchanged`, `rejected`, `failed`, `restart_required` or `superseded`; a dry run
validates without changing running state or updating `lastResult`. `{id}` and the same error
codes apply as for log-level.

`POST /api/instances/{id}/explain-query` takes `{"name", "recordType", "clientIp", "resolve"}`
(required fields trimmed and rejected when blank; `resolve` defaults to false and, when true,
performs a real admin resolution that bypasses ACL/RRL and may write caches). The answer mirrors
the instance's nested shape in camelCase: `query{name, recordType, clientIp}`, `view`,
`acl{decision, action}`, `xdp{enabled}`, `route` (or `null`) with `plugin`, `kind`,
`matchedZone`, `authoritative`, `sql{mode, cache{state, remainingTtlSecs}, soaSerial,
result{status, aa, ra}}` for SQL kinds or `cacheInspectable` and `reason` for others,
`resolution{status, aa, ra, answeredBy, answers}` (or `null`) and a top-level `reason` for a
missing route or SQL detail. The console maps `recordType`/`clientIp` to the instance's
`type`/`client_ip` wire keys. `{id}` and the same error codes apply as for log-level.

`p95` is the worst bucket inside the bracket, not the last point (the telemetry
layer takes `max` over the sampled series). The trend and p95 queries share one
bucket width, `ceil(span_minutes / 168)` held to `1..=60` minutes, and the rate
window is `max(bucket, 5)` minutes — so the default one hour keeps the 60-second
step and five-minute rate window it always had, and a week is one point per hour.
Each point is a rate window that ENDS at its own timestamp, so the first bucket of
a bracket reaches up to its rate window — `max(bucket, 5)` minutes — before the
bracket's start: five minutes in the default one-hour view, as it always was, up to
sixty in a seven-day view.
State the cost plainly: a wider bracket can only read a higher p95, which is why
the card hint says `worst bucket in range`.

The instance detail's `failureCount` is an uncapped `SELECT COUNT(*)` scoped to the
requested bracket and to that host. It deliberately does not reuse the
`/api/failures` number: the list aggregates per trace group and caps a page at 200
groups, so a busy week's total would be silently truncated into looking healthy.
`null` is not 0 — it means the telemetry source could not count at all, and the UI
renders `—` rather than a fabricated zero.

### Failure list API

```
GET /api/failures?from=&to=&windowMinutes=&domain=&responseCode=&instance=&limit=
GET /api/failures/uncovered?from=&to=&windowMinutes=&domain=&responseCode=&instance=
```

`limit` defaults to 50 and is clamped to `1..=200`. That clamp is not a bracket
rule: an oversized `limit` is silently capped rather than rejected, because it
only sizes a page. The `/failures` page asks for 200 rows and says so when the
answer is exactly 200.

`/api/failures/uncovered` returns `{"unlabeled": n}` — the in-scope failures
whose `host_name` is null or empty, which the `instance` equality on the list
query cannot reach. The count shares the list's scope (same bracket, `domain` and
`responseCode`) and drops only the host equality. Its `instance` parameter is
accepted for symmetry and ignored.

### Evidence API

```
GET /api/failures/{traceId}/evidence?from=&to=&windowMinutes=&domain=&responseCode=&instance=
```

Synchronous, read-only and model-free. It uses the same bracket/domain/responseCode/
instance filter as the failure list and detail, so the bundle cannot drift from the
entry that was clicked.

`from`/`to` are epoch milliseconds. `to` defaults to the server clock, and when
`from` is absent `windowMinutes` (default 60) supplies the start as `end - n`. Every
endpoint that takes a bracket — `/api/overview`, `/api/instances/{id}` and the
investigation chain (`/api/failures`, `/uncovered`, `/evidence`, `/analysis`) —
accepts a span from 5 minutes to 10080 minutes (7 days) and answers
`400 invalid_request` — it never clamps — when the start is at or after the end, the
span is outside that band, or `to` is more than 60 seconds in the future. The
`/api/instances` list stays the only endpoint that takes no bracket at all.

The response contains:

- `group`: the same failure aggregate the list and detail return.
- `instance`: matched identity (`matchQuality` is `exact`, `host_ip`, `host` or
  `none`), `reachable`, status/pid/uptime/listen address, the ordered plugin
  chain, the redacted config and runtime signals — or `null` when no instance
  matched. An unreachable instance keeps only the telemetry identity.
- `logs`: up to 200 selected rows (failure/WARN/ERROR first, first and last
  INFO, immediate neighbours of failure rows) with `total`, `truncated` and
  `omitted`.
- `spans`: up to 200 spans with `total` and `truncated`.
- `metrics`: host and global query/failure counts for trace time ±15 minutes,
  or `null` when the metric series is unavailable.
- `fingerprint`: `sha256:` over the canonical evidence JSON. It excludes
  `generatedAt`, the instance fields the control plane samples at call time
  (`uptimeSeconds`, `runtime`) and all model, prompt and tool metadata, so the
  same evidence always yields the same fingerprint while the instance is up and
  reporting.
- `missing`: `instance_unreachable`, `instance_not_found`, `spans_unavailable`,
  `metrics_unavailable`, `logs_truncated`.

Errors: `400` for a malformed query — a non-numeric integer is rejected by the
parameter extractor as plain text, while a bracket whose start is at or after its
end, a span outside 5–10080 minutes, or a `to` more than 60 seconds in the future
is a `400 invalid_request` JSON error: every endpoint that takes a bracket — the
chain, `/api/overview` and `/api/instances/{id}` — rejects an out-of-range bracket
instead of clamping it. `404` when the trace is not a failure
group in that window, `502` when OpenObserve itself fails. Because a production
start still requires a model API key, evidence-only operation without one means
`CONSOLE_DEMO=1`; the endpoint itself never calls the model.

### Analysis API

```
POST /api/failures/{traceId}/analysis?from=&to=&windowMinutes=&domain=&responseCode=&instance=&force=
GET  /api/failures/{traceId}/analysis?analysis=<id>
GET  /api/analysis/markers?traceIds=<comma separated, max 200>
```

`POST` builds the evidence server-side and then:

- `200` with the stored snapshot when an attempt for the same evidence
  fingerprint, model name and prompt version (`failure-analyst/v2`) already
  **succeeded**. The model is not called.
- `202 { "analysisId": "…" }` for a newly queued job **or** when an attempt with
  the same key is already queued/running (the existing id is returned).
- `429` when the process-wide token bucket is exhausted. Cache hits and in-flight
  returns do not consume a token; only a new attempt does.
- `503` when no analysis service exists: `CONSOLE_ANALYSIS_ENABLED=false`,
  `CONSOLE_DEMO=1`, an empty model API key, or the investigation store could not
  be opened.
- `404` when the trace has no failure group, `502` when OpenObserve fails.

`force=true` skips the cache and creates a new attempt but never starts a second
concurrent job for the same key. A stale `running` row (older than twice the
deadline plus 60 s) is failed before a replacement starts.

`GET` returns the latest attempt for the trace, or the attempt named by
`?analysis=<id>` when it belongs to that trace; `404` when it is absent or
belongs to another trace. The markers
endpoint returns the latest lightweight marker per requested trace (no result
bodies) and is used only to badge the failure list.

### Attempts, cache and statuses

- Job status: `queued → running → succeeded | failed | invalid`.
- A `succeeded` job carries a conclusion status of `ok`,
  `insufficient_evidence` or `unavailable`. Two rejected submissions produce job
  status `invalid` with **no result**; its stored `error` is the raw submission
  payload capped at 512 bytes and kept for diagnosis — the validation reason is
  returned to the model as the tool reply but is not persisted as the error.
  `failed` means the attempt could not run to completion. Neither is cached, so
  a later POST starts a new attempt (rate limit permitting).
- The cache key is trace + evidence fingerprint + model name + prompt version.
  One queued/running job exists per key. Analyses run asynchronously and the UI
  polls once per second.

### Boundaries

- Drill-down is a server-enforced allowlist of eight read-only OpenObserve tools,
  of which the prompt only offers the ones this deployment actually declared; the
  model never sees a write tool. Budget: at most 6 calls that return evidence
  by default, a 600 s deadline and 8 KB per tool result preview. Attempts that
  return nothing — a tool error, an unknown tool name or a repeated call with the
  same canonical arguments — do not spend that budget, but only 4 of them are
  tolerated, and their IDs are never citable, so an attempt cannot rest a verdict
  on a call that returned an error. The prompt states the limits, the deadline and
  the tool list this process actually has, plus the configured log and trace stream
  names, so the model never has to guess a stream or call a tool that is not there.
  The caps stop the attempt from spending more calls; the deadline is what bounds
  its time, because a refusal still costs one model round-trip. That round-trip is
  the whole cost: drill-downs answer in milliseconds, while the 2026-11-01 round
  measured 15-27 s per turn, so an attempt needs roughly `(calls + 1) × 30 s` of
  deadline. The default is set above that estimate for the full budget (~300 s) so
  a run that uses every call it is allowed can still submit; on 2026-11-02, under a
  180 s deadline, exactly such an attempt (6 evidence calls, 525 ms of tool time)
  was cut at the wall and stored `unavailable`, while one that collected evidence
  from 4 of its 5 audited calls submitted `ok`/`high` in 120 s. Raise
  `CONSOLE_ANALYSIS_TIMEOUT_SECONDS` with `CONSOLE_ANALYSIS_MAX_TOOL_CALLS` — about
  30 s per extra call — or a larger budget again ends in `unavailable`. The cost of
  the headroom is what a wedged attempt costs its key: the run itself stops at the
  deadline, but a `running` row left behind by a process that died is only failed and
  replaced once a new analysis for the same key arrives after `2 × deadline + 60 s`
  — 1260 s, or 21 minutes, at the default.
- The final result must arrive through `submit_failure_analysis` and is validated
  server-side: every cited ID must exist in the bundle or a tool result, every
  `observed` finding must cite one, an `ok` result needs at least one observed
  finding, NXDOMAIN is rejected as a cause, `insufficient_evidence` must list
  gaps, and `high` confidence requires a reachable instance plus an observed
  finding. One repair attempt is allowed; a second invalid submission is
  discarded.
- Log messages, span attributes and tool output are treated as untrusted data;
  the prompt tells the model to ignore instructions found there. Model API keys
  are never logged.
- Persisted tool audits contain canonical arguments, duration, result hash and a
  structural digest (byte count, truncated flag, top-level keys or a truncated
  error message) — never raw telemetry rows.

### Storage and retention

`data/console.db` (or `CONSOLE_DB`) holds the agent sessions and a
`failure_investigations` table with `id` (primary key), trace id, `attempt`
(numbered per cache key: trace, evidence fingerprint, model and prompt
version), filter, evidence fingerprint, model, prompt version,
status, verdict category/confidence, result JSON, tool-call audit JSON, error
and timestamps. Raw logs and spans are **never** persisted. Retention defaults
to 30 days and is pruned at startup and once a day. At startup, `queued` or
`running` rows left behind by a previous process are marked `failed` as
interrupted, so no status request waits on a job nothing owns. This assumes one
console process per database file; analysis state is process-local by design.

### Configuration

| Variable | Default | Minimum | Meaning |
| --- | --- | --- | --- |
| `CONSOLE_ANALYSIS_ENABLED` | `true` | — | Master switch; `false` makes the analysis endpoints answer `503` |
| `CONSOLE_ANALYSIS_RETENTION_DAYS` | `30` | `1` | Days to keep investigation rows |
| `CONSOLE_ANALYSIS_RATE_PER_MIN` | `10` | `1` | Process-wide analysis starts per minute |
| `CONSOLE_ANALYSIS_TIMEOUT_SECONDS` | `600` | `1` | Deadline for one analysis attempt |
| `CONSOLE_ANALYSIS_MAX_TOOL_CALLS` | `6` | `1` | Server-enforced drill-down budget |

Analysis also requires a model API key (`MODEL_API_KEY`, falling back to
`QWEN_API_KEY` then `OPENAI_API_KEY`), and is always unavailable in
`CONSOLE_DEMO=1`: the scripted demo model cannot submit a valid forensic result,
so the endpoints return `503` instead of persisting guaranteed-invalid attempts.

### UI

Opening a failure loads evidence and then analyzes it automatically; unchanged
evidence is served from the cache. The drawer shows the conclusion card
(category, confidence, summary, not-determinable gaps), observed and inferred
findings whose evidence IDs jump to and highlight the matching log/span/config/
plugin/metric row, tabs for logs, spans, instance and metrics, and a forensics
block (attempt, tool calls, fingerprint, model, prompt version). A settled
attempt — including an `unavailable` conclusion — is not an error state; the
drawer shows one reanalysis action at a time: the forced re-run on the
conclusion card, or the one in the stale banner once the evidence changes. The
chat handoff sends the trace id, fingerprint, conclusion
and analysis id to the chat session. When a reloaded bundle's fingerprint differs
from the analyzed one, the old analysis is kept but marked stale
("证据已变化，需重新分析" — evidence changed, reanalyze) and is never silently
reused.

The failure list lives at `/failures?from=&to=&windowMinutes=&domain=&responseCode=&instance=`,
and a row opens the drawer at `/failures/{traceId}?` carrying the list's filter query.
Adding `analysis=<id>` restores that attempt instead of starting a new one; an unknown
id falls back to a fresh analysis. The drawer keeps no store state of its own — the URL
is the only input — so reloading or sharing it reproduces the same request; a relative
window re-anchors when it is reopened — the list on the server clock, the drawer in
the browser. The list shows a
marker for traces that already have an investigation and never triggers analysis
itself.

The overview (`/`) and the instance drawer's failure count (`/instances`) obey the same
rule: the URL is their only state too, and all three views drive one shared
time-range control (presets 1h/6h/24h/7d plus manual `from`/`to`). The re-anchor stays
true for the overview — a relative window is recomputed on every refresh, which is why
the page keeps polling it every 15 seconds — while an absolute bracket is a fixed
question that is never re-anchored, so the overview stops polling it.

The fingerprint covers the trace's evidence, not the bracket that was requested: the
group aggregate, logs and spans are read for the trace inside the bracket, and the
metric window is centred on the trace itself. A wider bracket that still contains the
whole trace yields the same evidence, so the stored analysis is reused on purpose
instead of re-running the model; a bracket that clips the trace changes the bundle and
is analyzed afresh. One consequence lands on every deployment
upgrading to this version: analyses recorded before the change carry a range in their
fingerprint, so they are reported stale the first time they are opened through an old
`?analysis=<id>` link — the drawer keeps the old result, shows the stale banner and
re-runs only when the operator asks. A plain open of the drawer (no `analysis` param)
never shows that banner: it computes the new fingerprint, misses the cache and
silently starts a fresh attempt. Either way nothing is rewritten in place.

The eight-case manual evaluation runbook is
[docs/analysis-golden-cases.md](docs/analysis-golden-cases.md).

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test

cd doggy-dns-ui
bun run type-check
bun run test:unit -- --run
bun run build
bun run test:e2e
```

The frontend dev server proxies `/api` to `http://127.0.0.1:8787`. Playwright starts the demo
backend and the Vite dev server automatically.

## Boundaries

- Read-mostly: the control-plane operations are `set_log_level` (runtime log filters),
  `flush_cache` (response-cache purge/refresh), `set_acl` (access-control policy), `set_rrl`
  (response rate limiting), `reload_config` (validate or re-read the configuration source) and
  `explain_query` (read-only diagnosis by default; `resolve = true` may write caches), and only
  when `MCP_TOKEN` is set. No config-file writes, DNS mutations, restarts or alert management.
- Tool failures: a failed control call (`set_instance_log_level`, `flush_instance_cache`,
  `set_instance_acl`, `set_instance_rrl`, `reload_instance_config`, `explain_instance_query`)
  is returned to the model with a bounded, endpoint-free reason and rendered as an open error
  card in the Copilot panel; the transport detail (endpoint and upstream body) stays in the
  console log. Raw OpenObserve tool messages keep ADK's default withholding.
- SQLite stores agent sessions and failure investigation metadata/results
  (`data/console.db`); raw telemetry logs and spans are never copied locally.
- Failure analysis is read-only (allowlisted OpenObserve tools only) and is
  disabled in demo mode or without a model API key.
- Success rate excludes `NXDOMAIN`; a window with zero queries shows `—`.
- `NXDOMAIN` is a normal negative answer, never a failure: the failure list and failure
  detail always exclude it, even when `responseCode=NXDOMAIN` is requested.
