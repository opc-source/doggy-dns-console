<script setup lang="ts">
import { computed, ref, toRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { RefreshCw, X } from '@lucide/vue'

import ConfigPanel from '@/components/ConfigPanel.vue'
import ErrorBanner from '@/components/ErrorBanner.vue'
import InstanceCard from '@/components/InstanceCard.vue'
import StatusDot from '@/components/StatusDot.vue'
import TimeRangeControl from '@/components/TimeRangeControl.vue'
import { apiPost } from '@/api/http'
import { useInstanceDetail, useInstances } from '@/composables/useInstances'
import type {
  AclAction,
  AclDefault,
  AclPolicy,
  AclState,
  CacheFlushResult,
  ExplainResult,
  FlushStrategy,
  Instance,
  LogLevelState,
  ReloadOutcome,
  ReloadStatus,
  RrlPolicy,
  RrlState,
} from '@/api/types'
import {
  DEFAULT_WINDOW_MINUTES,
  parseFilterQuery,
  relativeDraft,
  toRouteQuery,
  type FilterDraft,
} from '@/lib/failureFilter'

const route = useRoute()
const router = useRouter()

// `route.query` is a `LocationQuery`,数组成员可能为 null;`parseFilterQuery` 只取
// 第一个字符串,所以两边运行时对得上,只需要一处不加宽度的转换。
type FilterQuery = Parameters<typeof parseFilterQuery>[0]

// 与 `OverviewView.vue` 同款:URL 是唯一状态来源,draft 从路由派生,写入只回到
// 路由。一条时间参数都没有时补 `relativeDraft(DEFAULT_WINDOW_MINUTES)`,抽屉就
// 永远带一个显式窗口去请求;抽屉开合是本地 `selected`,不是区间语义,不进 URL。
const draft = computed(() => {
  const parsed = parseFilterQuery(route.query as FilterQuery)
  if (parsed.fromMs === null && parsed.toMs === null && parsed.windowMinutes === null) {
    return relativeDraft(DEFAULT_WINDOW_MINUTES)
  }
  return parsed
})

function setDraft(next: FilterDraft) {
  void router.replace({ query: toRouteQuery(next) })
}

const { instances, error, refresh } = useInstances()
const selected = ref<string | null>(null)
const selectedId = toRef(selected)
const { detail, error: detailError, invalid, loading, refresh: refreshDetail } = useInstanceDetail(selectedId, draft)

const logLevelDraft = ref('')
const logLevelBusy = ref(false)
const logLevelError = ref<string | null>(null)
let logLevelSeq = 0

const flushNamesDraft = ref('')
const flushViewDraft = ref('')
const flushStrategy = ref<FlushStrategy>('clear')
const flushBusy = ref(false)
const flushError = ref<string | null>(null)
const flushResult = ref<CacheFlushResult | null>(null)
let flushSeq = 0

const aclEnabledDraft = ref(false)
const aclDefaultDraft = ref<AclDefault>('deny')
const aclActionDraft = ref<AclAction>('refuse')
const aclAllowDraft = ref('')
const aclDenyDraft = ref('')
const aclBusy = ref(false)
const aclError = ref<string | null>(null)
let aclSeq = 0

const rrlEnabledDraft = ref(false)
const rrlPositiveDraft = ref<number | string>(5)
const rrlNodataDraft = ref<number | string>(5)
const rrlNxdomainDraft = ref<number | string>(5)
const rrlReferralDraft = ref<number | string>(5)
const rrlErrorsDraft = ref<number | string>(5)
const rrlAllDraft = ref<number | string>(0)
const rrlBytesDraft = ref<number | string>(0)
const rrlWindowDraft = ref<number | string>(15)
const rrlSlipDraft = ref<number | string>(2)
const rrlIpv4PrefixDraft = ref<number | string>(24)
const rrlIpv6PrefixDraft = ref<number | string>(56)
const rrlMaxTableDraft = ref<number | string>(200_000)
const rrlLogOnlyDraft = ref(false)
const rrlExemptDraft = ref('')
const rrlBusy = ref(false)
const rrlError = ref<string | null>(null)
let rrlSeq = 0

const reloadExpectedDraft = ref('')
const reloadBusy = ref(false)
const reloadError = ref<string | null>(null)
const reloadOutcome = ref<ReloadOutcome | null>(null)
let reloadSeq = 0

const explainNameDraft = ref('')
const explainTypeDraft = ref('A')
const explainClientIpDraft = ref('')
const explainResolveDraft = ref(false)
const explainBusy = ref(false)
const explainError = ref<string | null>(null)
const explainResult = ref<ExplainResult | null>(null)
let explainSeq = 0

function syncAclDraft(state: AclState | null) {
  aclEnabledDraft.value = state?.policy.enabled ?? false
  aclDefaultDraft.value = state?.policy.default ?? 'deny'
  aclActionDraft.value = state?.policy.action ?? 'refuse'
  aclAllowDraft.value = (state?.policy.allow ?? []).join('\n')
  aclDenyDraft.value = (state?.policy.deny ?? []).join('\n')
}

function parseRrlField(value: number | string, label: string): number {
  const text = typeof value === 'number' ? String(value) : value.trim()
  const number = Number(text)
  if (text === '' || !Number.isFinite(number) || !Number.isInteger(number) || number < 0) {
    throw new Error(`${label} must be a non-negative integer`)
  }
  return number
}

function syncRrlDraft(state: RrlState | null) {
  const policy = state?.policy
  rrlEnabledDraft.value = policy?.enabled ?? false
  rrlPositiveDraft.value = policy?.positive_per_second ?? 5
  rrlNodataDraft.value = policy?.nodata_per_second ?? 5
  rrlNxdomainDraft.value = policy?.nxdomain_per_second ?? 5
  rrlReferralDraft.value = policy?.referral_per_second ?? 5
  rrlErrorsDraft.value = policy?.errors_per_second ?? 5
  rrlAllDraft.value = policy?.all_per_second ?? 0
  rrlBytesDraft.value = policy?.bytes_per_second ?? 0
  rrlWindowDraft.value = policy?.window_secs ?? 15
  rrlSlipDraft.value = policy?.slip ?? 2
  rrlIpv4PrefixDraft.value = policy?.ipv4_prefix_len ?? 24
  rrlIpv6PrefixDraft.value = policy?.ipv6_prefix_len ?? 56
  rrlMaxTableDraft.value = policy?.max_table_size ?? 200_000
  rrlLogOnlyDraft.value = policy?.log_only ?? false
  rrlExemptDraft.value = (policy?.exempt_clients ?? []).join('\n')
}

function syncReloadDraft(status: ReloadStatus | null) {
  reloadExpectedDraft.value = status ? String(status.generation) : ''
}

watch(selected, () => {
  // The drawer moved: retire any answer still in flight so A's failure cannot
  // render under B, and release the spinner the closed panel will not show.
  logLevelSeq += 1
  logLevelDraft.value = ''
  logLevelError.value = null
  logLevelBusy.value = false
  flushSeq += 1
  flushNamesDraft.value = ''
  flushViewDraft.value = ''
  flushStrategy.value = 'clear'
  flushError.value = null
  flushResult.value = null
  flushBusy.value = false
  aclSeq += 1
  aclError.value = null
  aclBusy.value = false
  syncAclDraft(null)
  rrlSeq += 1
  rrlError.value = null
  rrlBusy.value = false
  syncRrlDraft(null)
  reloadSeq += 1
  reloadError.value = null
  reloadOutcome.value = null
  reloadBusy.value = false
  syncReloadDraft(null)
  explainSeq += 1
  explainNameDraft.value = ''
  explainTypeDraft.value = 'A'
  explainClientIpDraft.value = ''
  explainResolveDraft.value = false
  explainError.value = null
  explainResult.value = null
  explainBusy.value = false
})

const logLevels = computed(() => detail.value?.runtime?.logs ?? null)
const canControl = computed(
  () =>
    Boolean(detail.value?.controlEnabled) &&
    Boolean(detail.value?.instance.online) &&
    Boolean(detail.value?.instance.mcpReachable),
)
// Why the editor is hidden, shared by the three control sections.
const controlGate = computed(() => {
  if (canControl.value) return null
  return detail.value?.controlEnabled
    ? 'Runtime control needs a reachable MCP endpoint.'
    : 'Runtime control is disabled; set MCP_TOKEN to enable it.'
})

async function changeLogLevel(payload: { directives?: string; reset?: boolean }) {
  const current = detail.value
  if (!current || logLevelBusy.value) return
  const seq = ++logLevelSeq
  logLevelBusy.value = true
  logLevelError.value = null
  try {
    await apiPost<LogLevelState>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/log-level`,
      payload,
    )
    if (seq !== logLevelSeq) return
    logLevelDraft.value = ''
    await refreshDetail({ silent: true })
  } catch (cause) {
    if (seq !== logLevelSeq) return
    logLevelError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === logLevelSeq) logLevelBusy.value = false
  }
}

function applyDirectives() {
  const directives = logLevelDraft.value.trim()
  if (!directives) return
  void changeLogLevel({ directives })
}

function resetLogLevel() {
  void changeLogLevel({ reset: true })
}

const aclState = computed(() => detail.value?.runtime?.acl ?? null)

// Prefill when the drawer's detail lands (or moves to another instance); an
// ordinary rerender or range refetch keeps the operator's edits.
watch(
  () => (selected.value ? detail.value?.instance.id : null),
  (id) => {
    if (id) syncAclDraft(aclState.value)
  },
)

function splitAclList(value: string): string[] {
  return value
    .split(/[,\s]+/)
    .map((item) => item.trim())
    .filter(Boolean)
}

function aclPolicyDraft(): AclPolicy {
  return {
    enabled: aclEnabledDraft.value,
    default: aclDefaultDraft.value,
    allow: splitAclList(aclAllowDraft.value),
    deny: splitAclList(aclDenyDraft.value),
    action: aclActionDraft.value,
  }
}

async function changeAcl(payload: { policy?: AclPolicy; reset?: boolean }) {
  const current = detail.value
  if (!current || aclBusy.value) return
  const seq = ++aclSeq
  aclBusy.value = true
  aclError.value = null
  try {
    const state = await apiPost<AclState>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/acl`,
      payload,
    )
    if (seq !== aclSeq) return
    syncAclDraft(state)
    await refreshDetail({ silent: true })
  } catch (cause) {
    if (seq !== aclSeq) return
    aclError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === aclSeq) aclBusy.value = false
  }
}

function applyAcl() {
  void changeAcl({ policy: aclPolicyDraft() })
}

function resetAcl() {
  void changeAcl({ reset: true })
}

const rrlState = computed(() => detail.value?.runtime?.rrl ?? null)

watch(
  () => (selected.value ? detail.value?.instance.id : null),
  (id) => {
    if (id) syncRrlDraft(rrlState.value)
  },
)

function rrlPolicyDraft(): RrlPolicy {
  return {
    enabled: rrlEnabledDraft.value,
    positive_per_second: parseRrlField(rrlPositiveDraft.value, 'positive_per_second'),
    nodata_per_second: parseRrlField(rrlNodataDraft.value, 'nodata_per_second'),
    nxdomain_per_second: parseRrlField(rrlNxdomainDraft.value, 'nxdomain_per_second'),
    referral_per_second: parseRrlField(rrlReferralDraft.value, 'referral_per_second'),
    errors_per_second: parseRrlField(rrlErrorsDraft.value, 'errors_per_second'),
    all_per_second: parseRrlField(rrlAllDraft.value, 'all_per_second'),
    bytes_per_second: parseRrlField(rrlBytesDraft.value, 'bytes_per_second'),
    window_secs: parseRrlField(rrlWindowDraft.value, 'window_secs'),
    slip: parseRrlField(rrlSlipDraft.value, 'slip'),
    ipv4_prefix_len: parseRrlField(rrlIpv4PrefixDraft.value, 'ipv4_prefix_len'),
    ipv6_prefix_len: parseRrlField(rrlIpv6PrefixDraft.value, 'ipv6_prefix_len'),
    log_only: rrlLogOnlyDraft.value,
    exempt_clients: splitAclList(rrlExemptDraft.value),
    max_table_size: parseRrlField(rrlMaxTableDraft.value, 'max_table_size'),
  }
}

async function changeRrl(payload: { policy?: RrlPolicy; reset?: boolean }) {
  const current = detail.value
  if (!current || rrlBusy.value) return
  const seq = ++rrlSeq
  rrlBusy.value = true
  rrlError.value = null
  try {
    const state = await apiPost<RrlState>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/rrl`,
      payload,
    )
    if (seq !== rrlSeq) return
    syncRrlDraft(state)
    await refreshDetail({ silent: true })
  } catch (cause) {
    if (seq !== rrlSeq) return
    rrlError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === rrlSeq) rrlBusy.value = false
  }
}

function applyRrl() {
  let policy: RrlPolicy
  try {
    policy = rrlPolicyDraft()
  } catch (cause) {
    rrlError.value = cause instanceof Error ? cause.message : String(cause)
    return
  }
  void changeRrl({ policy })
}

function resetRrl() {
  void changeRrl({ reset: true })
}

const reloadStatus = computed<ReloadStatus | null>(() => detail.value?.reload ?? null)

// Re-prefill when the drawer moves or the node reports a new generation (an
// applied reload or an ACL/RRL/log override refetch); a range refetch keeps
// the same key, so the operator's edit survives it.
watch(
  () =>
    selected.value
      ? `${detail.value?.instance.id ?? ''}:${detail.value?.reload?.generation ?? ''}`
      : null,
  (key) => {
    if (key) syncReloadDraft(reloadStatus.value)
  },
)

async function runReload(dryRun: boolean) {
  const current = detail.value
  if (!current || reloadBusy.value) return
  const seq = ++reloadSeq
  reloadBusy.value = true
  reloadError.value = null
  reloadOutcome.value = null
  try {
    const raw = reloadExpectedDraft.value.trim()
    const payload: { dryRun: boolean; expectedGeneration?: number } = { dryRun }
    if (raw !== '') {
      const expected = Number(raw)
      if (!Number.isInteger(expected) || expected < 0) {
        throw new Error('expected generation must be a non-negative integer')
      }
      payload.expectedGeneration = expected
    }
    const outcome = await apiPost<ReloadOutcome>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/reload-config`,
      payload,
    )
    if (seq !== reloadSeq) return
    reloadOutcome.value = outcome
    if (!dryRun) await refreshDetail({ silent: true })
  } catch (cause) {
    if (seq !== reloadSeq) return
    reloadError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === reloadSeq) reloadBusy.value = false
  }
}

async function runExplain() {
  const current = detail.value
  if (!current || explainBusy.value) return
  const seq = ++explainSeq
  explainBusy.value = true
  explainError.value = null
  explainResult.value = null
  try {
    const result = await apiPost<ExplainResult>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/explain-query`,
      {
        name: explainNameDraft.value.trim(),
        recordType: explainTypeDraft.value.trim(),
        clientIp: explainClientIpDraft.value.trim(),
        resolve: explainResolveDraft.value,
      },
    )
    if (seq !== explainSeq) return
    explainResult.value = result
  } catch (cause) {
    if (seq !== explainSeq) return
    explainError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === explainSeq) explainBusy.value = false
  }
}

const flushParsedNames = computed(() =>
  flushNamesDraft
    .value
    .split(/[,\s]+/)
    .map((name) => name.trim())
    .filter(Boolean),
)

async function runFlush(payload: {
  names?: string[]
  all?: boolean
  strategy?: FlushStrategy
  view?: string
}) {
  const current = detail.value
  if (!current || flushBusy.value) return
  const seq = ++flushSeq
  flushBusy.value = true
  flushError.value = null
  try {
    const result = await apiPost<CacheFlushResult>(
      `/api/instances/${encodeURIComponent(current.instance.id)}/flush-cache`,
      payload,
    )
    if (seq !== flushSeq) return
    flushResult.value = result
    await refreshDetail({ silent: true })
  } catch (cause) {
    if (seq !== flushSeq) return
    flushError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    if (seq === flushSeq) flushBusy.value = false
  }
}

function flushNames() {
  const names = flushParsedNames.value
  if (!names.length) return
  const payload: { names: string[]; strategy: FlushStrategy; view?: string } = {
    names,
    strategy: flushStrategy.value,
  }
  const view = flushViewDraft.value.trim()
  if (flushStrategy.value === 'refresh' && view) payload.view = view
  void runFlush(payload)
}

function flushAll() {
  void runFlush({ all: true })
}

const online = computed(() => instances.value.filter((item) => item.online).length)

function select(instance: Instance) {
  selected.value = instance.id
}

function describeSignal(signal: unknown): string | null {
  if (!signal || typeof signal !== 'object') return null
  const value = signal as Record<string, unknown>
  if (typeof value.subscribedServices === 'number') {
    return `subscribed services ${value.subscribedServices}`
  }
  if (typeof value.attached === 'boolean') {
    return value.attached ? 'fast path attached' : 'fast path detached'
  }
  if (typeof value.configured === 'number' && typeof value.loaded === 'number') {
    const down = value.sourceDown === true ? ' · source down' : ''
    return `zones ${value.loaded}/${value.configured} loaded · refresh failures ${
      typeof value.refreshFailures === 'number' ? value.refreshFailures : '—'
    }${down}`
  }
  if (typeof value.source === 'string' && typeof value.available === 'boolean') {
    const flags = [
      value.available ? 'available' : 'unavailable',
      value.lkgActive === true ? 'lkg active' : null,
      value.rejected === true ? 'rejected' : null,
    ].filter(Boolean)
    return `config ${value.source} · ${flags.join(' · ')}`
  }
  if (typeof value.primed === 'boolean') {
    const pool = typeof value.pool === 'string' ? ` · pool ${value.pool}` : ''
    return `recursive ${value.primed ? 'primed' : 'not primed'}${pool}`
  }
  return null
}
</script>

<template>
  <div class="mx-auto flex max-w-[1440px] flex-col gap-4 p-5 lg:p-7">
    <header class="flex flex-wrap items-end justify-between gap-4">
      <div>
        <p class="mono text-[11px] uppercase tracking-[0.18em] text-accent">fleet</p>
        <h1 class="mt-1 text-2xl font-semibold tracking-tight lg:text-3xl">Instances</h1>
        <p class="mt-1 text-sm text-muted">{{ online }} online · {{ instances.length }} known</p>
      </div>
      <div class="flex items-center gap-2">
        <TimeRangeControl :model-value="draft" @update:model-value="setDraft" />
        <button class="focus-ring flex items-center gap-2 rounded-xl border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text" @click="refresh">
          <RefreshCw :size="13" /> Refresh
        </button>
      </div>
    </header>

    <ErrorBanner v-if="error" :message="error" @retry="refresh" />

    <div v-if="instances.length === 0" class="panel p-10 text-center">
      <p class="text-sm text-text">还没有发现 doggy-dns 实例</p>
      <p class="mt-1 text-xs text-muted">确认 OpenObserve 已收到 host.name 与 doggy_dns.ip_addr/control.port，或配置 MCP_ENDPOINTS 兜底。</p>
    </div>
    <section v-else class="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
      <InstanceCard v-for="instance in instances" :key="instance.id" :instance="instance" @select="select" />
    </section>

    <div
      v-if="selected"
      class="fixed inset-0 z-40 flex justify-end bg-black/40 backdrop-blur-[2px]"
      tabindex="-1"
      @click.self="selected = null"
      @keydown.esc="selected = null"
    >
      <aside
        class="flex h-full w-full max-w-[1200px] flex-col border-l border-border bg-surface shadow-2xl sm:w-[70%]"
        role="dialog"
        aria-modal="true"
        aria-label="Instance detail"
      >
        <header class="flex items-start justify-between border-b border-border px-4 py-4">
          <div>
            <p class="mono text-[10px] uppercase tracking-[0.16em] text-accent">instance</p>
            <h2 class="mono mt-1 text-sm text-text">{{ selected }}</h2>
            <div class="mt-2 flex items-center gap-2">
              <StatusDot :status="detail?.instance.online ? 'ok' : 'error'" :label="detail?.instance.online ? 'online' : 'offline'" />
              <span v-if="detail" class="mono text-[10px] text-muted">{{ detail.listenAddr }}</span>
            </div>
          </div>
          <button class="focus-ring grid h-8 w-8 place-items-center rounded-xl border border-border text-muted hover:text-text" aria-label="Close" @click="selected = null">
            <X :size="15" />
          </button>
        </header>

        <div class="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
          <p v-if="loading" class="text-xs text-muted">Loading instance…</p>
          <p
            v-else-if="invalid"
            class="rounded-lg border border-error/30 bg-error/10 px-3 py-2 text-xs text-error"
            data-testid="detail-invalid"
          >
            {{ invalid }}
          </p>
          <p v-else-if="detailError" class="rounded-lg border border-error/30 bg-error/10 px-3 py-2 text-xs text-error">{{ detailError }}</p>
          <template v-else-if="detail">
            <section class="grid grid-cols-2 gap-2">
              <div class="panel p-3">
                <p class="text-[10px] uppercase tracking-wide text-muted">区间内失败</p>
                <p class="mono mt-1 text-sm" data-testid="failure-count">{{ detail.failureCount ?? '—' }}</p>
                <RouterLink
                  class="mono mt-1 inline-block text-[10px] text-accent"
                  data-testid="failures-for-host"
                  :to="{
                    name: 'failures-list',
                    query: { ...toRouteQuery(draft), instance: detail.instance.host },
                  }"
                  >在失败列表里看这台主机</RouterLink
                >
              </div>
              <div class="panel p-3">
                <p class="text-[10px] uppercase tracking-wide text-muted">uptime</p>
                <p class="mt-1 text-sm">{{ Math.floor((detail.uptimeSeconds ?? 0) / 3600) }}h</p>
              </div>
              <div class="panel p-3">
                <p class="text-[10px] uppercase tracking-wide text-muted">protocols</p>
                <p class="mono mt-1 text-sm">{{ detail.protocols.join(' · ') || '—' }}</p>
              </div>
              <div class="panel p-3">
                <p class="text-[10px] uppercase tracking-wide text-muted">status</p>
                <p class="mono mt-1 text-sm">{{ detail.status ?? '—' }}</p>
              </div>
              <div class="panel p-3">
                <p class="text-[10px] uppercase tracking-wide text-muted">pid</p>
                <p class="mono mt-1 text-sm">{{ detail.pid ?? '—' }}</p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Live signals</h3>
              <div
                v-if="detail.runtime && Object.keys(detail.runtime.signals).length"
                class="space-y-2"
              >
                <article
                  v-for="(signal, name) in detail.runtime.signals"
                  :key="name"
                  class="rounded-xl border border-border bg-surface-2/50 p-3"
                >
                  <p class="mono text-xs">{{ name }}</p>
                  <p v-if="describeSignal(signal)" class="mt-1 text-[11px] text-muted">
                    {{ describeSignal(signal) }}
                  </p>
                  <pre
                    v-else
                    class="mono mt-1 whitespace-pre-wrap break-all text-[10px] text-muted"
                  >{{ JSON.stringify(signal) }}</pre>
                </article>
              </div>
              <p v-else-if="detail.runtime" class="text-xs text-muted">No live signals registered.</p>
              <p v-else class="text-xs text-muted">MCP did not return runtime signals.</p>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Runtime log level</h3>
              <div class="panel p-3">
                <div class="grid grid-cols-2 gap-2">
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">stdout</p>
                    <p class="mono mt-1 text-xs" data-testid="log-level-stdout" aria-live="polite">
                      {{ logLevels ? (logLevels.stdout ?? 'off') : '—' }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">otlp</p>
                    <p class="mono mt-1 text-xs" data-testid="log-level-otlp" aria-live="polite">
                      {{ logLevels ? (logLevels.otlp ?? 'off') : '—' }}
                    </p>
                  </div>
                </div>
                <p v-if="!logLevels" class="mt-2 text-[11px] text-muted">
                  MCP did not return log filters.
                </p>
                <template v-if="canControl">
                  <div class="mt-3 flex flex-wrap items-center gap-2">
                    <input
                      v-model="logLevelDraft"
                      aria-label="Log filter directives"
                      data-testid="log-level-input"
                      class="mono min-w-0 flex-1 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="doggy_dns_nacos=debug,hickory_proto=info"
                      :disabled="logLevelBusy"
                      @keydown.enter="applyDirectives"
                    />
                    <button
                      data-testid="log-level-apply"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="logLevelBusy || !logLevelDraft.trim()"
                      @click="applyDirectives"
                    >
                      Apply
                    </button>
                    <button
                      data-testid="log-level-reset"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text disabled:opacity-50"
                      :disabled="logLevelBusy"
                      @click="resetLogLevel"
                    >
                      Reset
                    </button>
                  </div>
                  <p class="mt-2 text-[11px] text-muted">
                    Applies to stdout and OTLP until reset or restart; it does not write the config
                    file.
                  </p>
                </template>
                <p v-else-if="controlGate" class="mt-2 text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <p
                  v-if="logLevelError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="log-level-error"
                  role="alert"
                >
                  {{ logLevelError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Access control</h3>
              <div class="panel p-3">
                <div class="grid grid-cols-2 gap-2">
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">policy</p>
                    <p class="mono mt-1 text-xs" data-testid="acl-policy" aria-live="polite">
                      {{
                        aclState
                          ? aclState.policy.enabled
                            ? `${aclState.policy.default} by default · ${aclState.policy.action}`
                            : 'disabled · serves everyone'
                          : '—'
                      }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">denied / dropped</p>
                    <p class="mono mt-1 text-xs" data-testid="acl-counters" aria-live="polite">
                      {{ aclState ? `${aclState.denied} / ${aclState.dropped}` : '—' }}
                    </p>
                  </div>
                </div>
                <div v-if="aclState" class="mt-2 grid grid-cols-2 gap-2">
                  <p
                    class="mono max-h-24 overflow-y-auto break-all text-[11px] text-muted"
                    data-testid="acl-allow"
                  >
                    allow {{ (aclState.policy.allow ?? []).join(', ') || '—' }}
                  </p>
                  <p
                    class="mono max-h-24 overflow-y-auto break-all text-[11px] text-muted"
                    data-testid="acl-deny"
                  >
                    deny {{ (aclState.policy.deny ?? []).join(', ') || '—' }}
                  </p>
                </div>
                <p v-if="!aclState" class="mt-2 text-[11px] text-muted">
                  MCP did not return an ACL policy.
                </p>
                <template v-if="canControl">
                  <label class="mt-3 flex items-center gap-2 text-[11px] text-muted">
                    <input
                      v-model="aclEnabledDraft"
                      type="checkbox"
                      data-testid="acl-enabled"
                      :disabled="aclBusy"
                    />
                    enforce this policy
                  </label>
                  <div class="mt-2 flex flex-wrap items-center gap-2">
                    <select
                      v-model="aclDefaultDraft"
                      aria-label="Default verdict"
                      data-testid="acl-default"
                      class="rounded-lg border border-border bg-surface-2 px-2 py-2 text-xs"
                      :disabled="aclBusy"
                    >
                      <option value="deny">default deny</option>
                      <option value="allow">default allow</option>
                    </select>
                    <select
                      v-model="aclActionDraft"
                      aria-label="Refusal action"
                      data-testid="acl-action"
                      class="rounded-lg border border-border bg-surface-2 px-2 py-2 text-xs"
                      :disabled="aclBusy"
                    >
                      <option value="refuse">refuse</option>
                      <option value="drop">drop</option>
                    </select>
                    <button
                      data-testid="acl-apply"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="aclBusy || !aclState"
                      @click="applyAcl"
                    >
                      Apply
                    </button>
                    <button
                      data-testid="acl-reset"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text disabled:opacity-50"
                      :disabled="aclBusy || !aclState"
                      @click="resetAcl"
                    >
                      Reset
                    </button>
                  </div>
                  <div class="mt-2 grid grid-cols-2 gap-2">
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">allow CIDRs</span>
                      <textarea
                        v-model="aclAllowDraft"
                        data-testid="acl-allow-input"
                        rows="3"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                        placeholder="10.0.0.0/8"
                        :disabled="aclBusy"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">deny CIDRs</span>
                      <textarea
                        v-model="aclDenyDraft"
                        data-testid="acl-deny-input"
                        rows="3"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                        placeholder="203.0.113.0/24"
                        :disabled="aclBusy"
                      />
                    </label>
                  </div>
                  <p class="mt-2 text-[11px] text-muted">
                    Replaces the whole policy; deny wins over allow. Applies to the next query and
                    does not write the config file.
                  </p>
                </template>
                <p v-else-if="controlGate" class="mt-2 text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <p
                  v-if="aclError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="acl-error"
                  role="alert"
                >
                  {{ aclError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">
                Response rate limiting
              </h3>
              <div class="panel p-3">
                <div class="grid grid-cols-2 gap-2">
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">policy</p>
                    <p class="mono mt-1 text-xs" data-testid="rrl-policy" aria-live="polite">
                      {{
                        rrlState
                          ? rrlState.policy.enabled
                            ? `enabled · positive ${rrlState.policy.positive_per_second}/s · slip ${rrlState.policy.slip}`
                            : 'disabled · unlimited'
                          : '—'
                      }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">over limit / dropped</p>
                    <p class="mono mt-1 text-xs" data-testid="rrl-counters" aria-live="polite">
                      {{ rrlState ? `${rrlState.overLimit} / ${rrlState.dropped}` : '—' }}
                    </p>
                  </div>
                </div>
                <div v-if="rrlState" class="mt-2 grid grid-cols-2 gap-2">
                  <p
                    class="mono break-all text-[11px] text-muted"
                    data-testid="rrl-counters-more"
                  >
                    candidates {{ rrlState.candidates }} · exempt {{ rrlState.exempt }} · truncated
                    {{ rrlState.truncated }} · logged {{ rrlState.logged }}
                  </p>
                  <p
                    class="mono max-h-24 overflow-y-auto break-all text-[11px] text-muted"
                    data-testid="rrl-exempt-clients"
                  >
                    exempt {{ (rrlState.policy.exempt_clients ?? []).join(', ') || '—' }}
                  </p>
                </div>
                <p v-if="!rrlState" class="mt-2 text-[11px] text-muted">
                  MCP did not return an RRL policy.
                </p>
                <template v-if="canControl">
                  <label class="mt-3 flex items-center gap-2 text-[11px] text-muted">
                    <input
                      v-model="rrlEnabledDraft"
                      type="checkbox"
                      data-testid="rrl-enabled"
                      :disabled="rrlBusy"
                    />
                    enforce this policy
                  </label>
                  <div class="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-3">
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted"
                        >positive /s</span
                      >
                      <input
                        v-model.number="rrlPositiveDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-positive"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">nodata /s</span>
                      <input
                        v-model.number="rrlNodataDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-nodata"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">nxdomain /s</span>
                      <input
                        v-model.number="rrlNxdomainDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-nxdomain"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">referral /s</span>
                      <input
                        v-model.number="rrlReferralDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-referral"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">errors /s</span>
                      <input
                        v-model.number="rrlErrorsDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-errors"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">all /s</span>
                      <input
                        v-model.number="rrlAllDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-all"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">bytes /s</span>
                      <input
                        v-model.number="rrlBytesDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-bytes"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">window secs</span>
                      <input
                        v-model.number="rrlWindowDraft"
                        type="number"
                        min="1"
                        data-testid="rrl-window"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted">slip</span>
                      <input
                        v-model.number="rrlSlipDraft"
                        type="number"
                        min="0"
                        data-testid="rrl-slip"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted"
                        >ipv4 prefix len</span
                      >
                      <input
                        v-model.number="rrlIpv4PrefixDraft"
                        type="number"
                        min="0"
                        max="32"
                        data-testid="rrl-ipv4-prefix"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted"
                        >ipv6 prefix len</span
                      >
                      <input
                        v-model.number="rrlIpv6PrefixDraft"
                        type="number"
                        min="0"
                        max="128"
                        data-testid="rrl-ipv6-prefix"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                    <label class="block">
                      <span class="text-[10px] uppercase tracking-wide text-muted"
                        >max table size</span
                      >
                      <input
                        v-model.number="rrlMaxTableDraft"
                        type="number"
                        min="1"
                        data-testid="rrl-max-table-size"
                        :disabled="rrlBusy"
                        class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-2 py-1.5 text-xs"
                      />
                    </label>
                  </div>
                  <div class="mt-2 flex flex-wrap items-center gap-3">
                    <label class="flex items-center gap-2 text-[11px] text-muted">
                      <input
                        v-model="rrlLogOnlyDraft"
                        type="checkbox"
                        data-testid="rrl-log-only"
                        :disabled="rrlBusy"
                      />
                      log only (count without suppressing)
                    </label>
                    <button
                      data-testid="rrl-apply"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="rrlBusy || !rrlState"
                      @click="applyRrl"
                    >
                      Apply
                    </button>
                    <button
                      data-testid="rrl-reset"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text disabled:opacity-50"
                      :disabled="rrlBusy || !rrlState"
                      @click="resetRrl"
                    >
                      Reset
                    </button>
                  </div>
                  <label class="mt-2 block">
                    <span class="text-[10px] uppercase tracking-wide text-muted"
                      >exempt client CIDRs</span
                    >
                    <textarea
                      v-model="rrlExemptDraft"
                      data-testid="rrl-exempt-input"
                      rows="1"
                      class="mono mt-1 w-full rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="10.0.0.0/8"
                      :disabled="rrlBusy"
                    />
                  </label>
                  <p class="mt-2 text-[11px] text-muted">
                    Replaces the whole policy; 0 rate means unlimited. Applies to the next query
                    and does not write the config file.
                  </p>
                </template>
                <p v-else-if="controlGate" class="mt-2 text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <p
                  v-if="rrlError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="rrl-error"
                  role="alert"
                >
                  {{ rrlError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Response cache flush</h3>
              <div class="panel p-3">
                <template v-if="canControl">
                  <div class="flex flex-wrap items-center gap-2">
                    <input
                      v-model="flushNamesDraft"
                      aria-label="Zone names to flush"
                      data-testid="flush-names-input"
                      class="mono min-w-0 flex-1 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="a.example.com, b.example.com"
                      :disabled="flushBusy"
                      @keydown.enter="flushNames"
                    />
                    <select
                      v-model="flushStrategy"
                      aria-label="Flush strategy"
                      data-testid="flush-strategy"
                      class="rounded-lg border border-border bg-surface-2 px-2 py-2 text-xs"
                      :disabled="flushBusy"
                    >
                      <option value="clear">clear</option>
                      <option value="refresh">refresh</option>
                    </select>
                    <input
                      v-if="flushStrategy === 'refresh'"
                      v-model="flushViewDraft"
                      aria-label="View to resolve through"
                      data-testid="flush-view-input"
                      class="mono w-36 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="default"
                      :disabled="flushBusy"
                      @keydown.enter="flushNames"
                    />
                    <button
                      data-testid="flush-names"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="flushBusy || !flushParsedNames.length"
                      @click="flushNames"
                    >
                      Flush names
                    </button>
                    <button
                      data-testid="flush-all"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text disabled:opacity-50"
                      :disabled="flushBusy"
                      @click="flushAll"
                    >
                      Flush all
                    </button>
                  </div>
                  <p class="mt-2 text-[11px] text-muted">
                    clear drops cached answers (default types A, AAAA; SQL lazy, native, forward and
                    XDP layers; flush all also clears recursive caches); refresh re-resolves the
                    names through the chosen view instead and keeps the old entry when resolution
                    fails. Editable only through Copilot for other record types.
                  </p>
                </template>
                <p v-else-if="controlGate" class="text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <p
                  v-if="flushResult"
                  class="mono mt-2 text-[11px]"
                  data-testid="flush-result"
                  aria-live="polite"
                >
                  {{ flushResult.strategy }} · view {{ flushResult.view ?? '—' }} · xdp −{{
                    flushResult.xdp?.entriesRemoved ?? '—'
                  }}
                  · resolvers {{ flushResult.resolvers?.join(', ') || '—' }} · refreshed
                  {{ flushResult.refreshed?.length ?? 0 }}
                </p>
                <ul
                  v-if="flushResult?.refreshed?.length"
                  class="mt-2 space-y-1"
                  data-testid="flush-refreshed"
                >
                  <li
                    v-for="(row, index) in flushResult.refreshed"
                    :key="`${row.name}/${row.recordType}/${index}`"
                    class="mono text-[11px]"
                    data-testid="flush-refreshed-row"
                  >
                    <span class="text-text">{{ row.name }} {{ row.recordType }}</span>
                    <span class="text-muted"> · {{ row.status }} · {{ row.answers }} answers</span>
                    <ul v-if="row.records.length" class="ml-3 list-disc text-muted">
                      <li v-for="(record, r) in row.records" :key="r" class="mono">
                        {{ record.data }} <span class="opacity-70">ttl {{ record.ttl }}</span>
                      </li>
                    </ul>
                  </li>
                </ul>
                <p
                  v-if="flushError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="flush-error"
                  role="alert"
                >
                  {{ flushError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">
                Configuration reload
              </h3>
              <div class="panel p-3">
                <div class="grid grid-cols-2 gap-2">
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">source</p>
                    <p class="mono mt-1 text-xs" data-testid="reload-source" aria-live="polite">
                      {{ reloadStatus ? `${reloadStatus.source} · ${reloadStatus.loadedFrom}` : '—' }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">generation</p>
                    <p class="mono mt-1 text-xs" data-testid="reload-generation" aria-live="polite">
                      {{ reloadStatus ? reloadStatus.generation : '—' }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">last result</p>
                    <p class="mono mt-1 text-xs" data-testid="reload-last-result" aria-live="polite">
                      {{ reloadStatus ? (reloadStatus.lastResult ?? '—') : '—' }}
                    </p>
                  </div>
                  <div>
                    <p class="text-[10px] uppercase tracking-wide text-muted">overrides</p>
                    <p class="mono mt-1 text-xs" data-testid="reload-overrides" aria-live="polite">
                      {{ reloadStatus ? (reloadStatus.overrides ?? []).join(', ') || '—' : '—' }}
                    </p>
                  </div>
                </div>
                <p
                  v-if="reloadStatus"
                  class="mono mt-2 text-[11px] text-muted"
                  data-testid="reload-flags"
                >
                  persisted {{ reloadStatus.persisted ? 'yes' : 'no' }} · kernel
                  {{ reloadStatus.kernelPending ? 'pending' : 'synced' }} ·
                  {{ reloadStatus.inProgress ? 'in progress' : 'idle' }}
                </p>
                <p
                  v-if="reloadStatus?.lastError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="reload-last-error"
                >
                  {{ reloadStatus.lastError }}
                </p>
                <p v-if="!reloadStatus" class="mt-2 text-[11px] text-muted">
                  MCP did not return reload status.
                </p>
                <template v-if="canControl">
                  <div class="mt-3 flex flex-wrap items-center gap-2">
                    <label class="text-[10px] uppercase tracking-wide text-muted">
                      expected generation
                      <input
                        v-model="reloadExpectedDraft"
                        aria-label="Expected generation"
                        data-testid="reload-expected"
                        class="mono mt-1 w-28 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                        placeholder="optional"
                        :disabled="reloadBusy"
                      />
                    </label>
                    <button
                      data-testid="reload-dry-run"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-muted hover:text-text disabled:opacity-50"
                      :disabled="reloadBusy"
                      @click="runReload(true)"
                    >
                      Dry run
                    </button>
                    <button
                      data-testid="reload-apply"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="reloadBusy"
                      @click="runReload(false)"
                    >
                      Reload
                    </button>
                  </div>
                  <p class="mt-2 text-[11px] text-muted">
                    Reads the instance's configuration source; dry run validates and returns the
                    field plan without changing running state. Never rewrites the config file.
                  </p>
                </template>
                <p v-else-if="controlGate" class="mt-2 text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <div
                  v-if="reloadOutcome"
                  class="mono mt-2 space-y-1 text-[11px]"
                  data-testid="reload-outcome"
                  aria-live="polite"
                >
                  <p>
                    {{ reloadOutcome.result }} · generation {{ reloadOutcome.generation
                    }}{{ reloadOutcome.dryRun ? ' · dry run' : '' }}
                  </p>
                  <ul
                    v-if="reloadOutcome.changes.length"
                    class="ml-3 list-disc text-muted"
                    data-testid="reload-changes"
                  >
                    <li
                      v-for="(change, index) in reloadOutcome.changes"
                      :key="index"
                      data-testid="reload-change"
                    >
                      {{ change.plugin }} · {{ change.kind }} · {{ change.action }} ·
                      {{ change.fields.join(', ') || '—' }} · cache {{ change.cache }}
                    </li>
                  </ul>
                  <p v-if="reloadOutcome.restartRequired.length" data-testid="reload-restart">
                    restart required: {{ reloadOutcome.restartRequired.join(', ') }}
                  </p>
                  <p v-if="reloadOutcome.message" data-testid="reload-message">
                    {{ reloadOutcome.message }}
                  </p>
                </div>
                <p
                  v-if="reloadError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="reload-error"
                  role="alert"
                >
                  {{ reloadError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Explain query</h3>
              <div class="panel p-3">
                <template v-if="canControl">
                  <div class="flex flex-wrap items-center gap-2">
                    <input
                      v-model="explainNameDraft"
                      aria-label="Query name"
                      data-testid="explain-name"
                      class="mono min-w-0 flex-1 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="api.example.com."
                      :disabled="explainBusy"
                      @keydown.enter="runExplain"
                    />
                    <input
                      v-model="explainTypeDraft"
                      aria-label="Record type"
                      data-testid="explain-type"
                      class="mono w-20 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="A"
                      :disabled="explainBusy"
                      @keydown.enter="runExplain"
                    />
                    <input
                      v-model="explainClientIpDraft"
                      aria-label="Client IP"
                      data-testid="explain-client-ip"
                      class="mono w-36 rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs"
                      placeholder="10.0.1.20"
                      :disabled="explainBusy"
                      @keydown.enter="runExplain"
                    />
                    <label class="flex items-center gap-2 text-[11px] text-muted">
                      <input
                        v-model="explainResolveDraft"
                        type="checkbox"
                        data-testid="explain-resolve"
                        :disabled="explainBusy"
                      />
                      resolve
                    </label>
                    <button
                      data-testid="explain-run"
                      class="focus-ring rounded-lg border border-border bg-surface px-3 py-2 text-xs text-text disabled:opacity-50"
                      :disabled="
                        explainBusy ||
                        !explainNameDraft.trim() ||
                        !explainTypeDraft.trim() ||
                        !explainClientIpDraft.trim()
                      "
                      @click="runExplain"
                    >
                      Explain
                    </button>
                  </div>
                  <p class="mt-2 text-[11px] text-muted">
                    Read-only diagnosis of a hypothetical query; resolve performs a real admin
                    resolution (bypasses ACL/RRL and may write caches).
                  </p>
                </template>
                <p v-else-if="controlGate" class="text-[11px] text-muted">
                  {{ controlGate }}
                </p>
                <div
                  v-if="explainResult"
                  class="mono mt-2 space-y-1 text-[11px]"
                  data-testid="explain-result"
                  aria-live="polite"
                >
                  <p data-testid="explain-summary">
                    {{ explainResult.query.name }} {{ explainResult.query.recordType }} from
                    {{ explainResult.query.clientIp }} · view {{ explainResult.view }} · ACL
                    {{ explainResult.acl.decision
                    }}{{ explainResult.acl.action ? ` (${explainResult.acl.action})` : '' }} · xdp
                    {{ explainResult.xdp.enabled ? 'enabled' : 'disabled' }}
                  </p>
                  <p v-if="explainResult.route" data-testid="explain-route">
                    route {{ explainResult.route.plugin }} ({{ explainResult.route.kind }}){{
                      explainResult.route.matchedZone
                        ? ` · zone ${explainResult.route.matchedZone}`
                        : ''
                    }}{{
                      explainResult.route.authoritative === null
                        ? ''
                        : ` · ${explainResult.route.authoritative ? 'authoritative' : 'overlay'}`
                    }}
                    <template v-if="explainResult.route.sql">
                      · sql {{ explainResult.route.sql.mode ?? '—' }} · cache
                      {{
                        explainResult.route.sql.cache
                          ? `${explainResult.route.sql.cache.state}${
                              explainResult.route.sql.cache.remainingTtlSecs === null
                                ? ''
                                : ` (${explainResult.route.sql.cache.remainingTtlSecs}s)`
                            }`
                          : '—'
                      }}
                      · soa {{ explainResult.route.sql.soaSerial ?? '—' }} ·
                      {{
                        explainResult.route.sql.result
                          ? `${explainResult.route.sql.result.status} aa=${explainResult.route.sql.result.aa} ra=${explainResult.route.sql.result.ra}`
                          : '—'
                      }}
                    </template>
                    <template v-else>
                      · cache inspectable
                      {{
                        explainResult.route.cacheInspectable === null
                          ? '—'
                          : explainResult.route.cacheInspectable
                            ? 'yes'
                            : 'no'
                      }}
                      <template v-if="explainResult.route.reason">
                        · {{ explainResult.route.reason }}</template
                      >
                    </template>
                  </p>
                  <p v-else class="text-muted" data-testid="explain-no-route">no matching route</p>
                  <p v-if="explainResult.resolution" data-testid="explain-resolution">
                    resolution {{ explainResult.resolution.status }} · aa={{
                      explainResult.resolution.aa
                    }}
                    ra={{ explainResult.resolution.ra }} · answered by
                    {{ explainResult.resolution.answeredBy ?? '—' }} ·
                    {{ explainResult.resolution.answers }} answers
                  </p>
                  <p v-if="explainResult.reason" data-testid="explain-reason">
                    reason {{ explainResult.reason }}
                  </p>
                </div>
                <p
                  v-if="explainError"
                  class="mt-2 text-[11px] text-error"
                  data-testid="explain-error"
                  role="alert"
                >
                  {{ explainError }}
                </p>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Plugins</h3>
              <div class="space-y-2">
                <article v-for="plugin in detail.plugins" :key="plugin.order" class="rounded-xl border border-border bg-surface-2/50 p-3">
                  <div class="flex items-center gap-2">
                    <span class="mono text-xs">{{ plugin.kind }}</span>
                    <StatusDot :status="plugin.enabled ? 'ok' : 'idle'" :label="plugin.enabled ? 'enabled' : 'disabled'" />
                  </div>
                  <pre class="mono mt-2 whitespace-pre-wrap break-all text-[10px] text-muted">{{ JSON.stringify(plugin.details) }}</pre>
                </article>
              </div>
            </section>

            <section>
              <h3 class="mb-2 text-[11px] uppercase tracking-[0.14em] text-muted">Config (read-only)</h3>
              <p v-if="detail.redactedKeys.length" class="mb-2 text-[11px] text-muted">
                {{ detail.redactedKeys.length }} sensitive value(s) redacted:
                <span class="mono">{{ detail.redactedKeys.join(', ') }}</span>
              </p>
              <p
                v-if="detail.configOverrides?.length"
                class="mb-2 text-[11px] text-muted"
                data-testid="config-overrides"
              >
                runtime overrides: <span class="mono">{{ detail.configOverrides.join(', ') }}</span>
              </p>
              <ConfigPanel v-if="detail.configToml" :toml="detail.configToml" />
              <p v-else class="text-xs text-muted">MCP did not return config.</p>
            </section>
          </template>
        </div>
      </aside>
    </div>
  </div>
</template>
