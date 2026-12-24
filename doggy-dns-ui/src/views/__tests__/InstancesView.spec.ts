import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import { afterEach, describe, expect, it, vi } from 'vitest'

import ConfigPanel from '@/components/ConfigPanel.vue'
import { routes } from '@/router'
import InstancesView from '@/views/InstancesView.vue'

const listed = [
  { id: 'n1', host: 'dns-node-1', version: '0.1.0', online: true, lastSeen: 1, mcpReachable: true },
]

function detailBody(overrides: Record<string, unknown> = {}) {
  return {
    instance: listed[0]!,
    pid: 4242,
    status: 'running',
    uptimeSeconds: 3600,
    listenAddr: '0.0.0.0:15353',
    protocols: ['udp'],
    plugins: [],
    configToml: '',
    redactedKeys: [],
    configOverrides: [],
    runtime: { signals: {}, logs: { stdout: 'info', otlp: 'info' } },
    reload: {
      source: 'local',
      loadedFrom: 'file',
      generation: 1,
      lastResult: 'applied',
      lastRemoteSuccess: null,
      lastApplied: 1,
      inProgress: false,
      persisted: true,
      kernelPending: false,
      overrides: [],
      lastError: null,
    },
    controlEnabled: true,
    // 旧字段 `recentFailures` 到这一步已经不存在:Task 4 把 `InstanceDetail`
    // 换成 `failureCount: Option<u64>`,序列化就是 `failureCount: number | null`。
    failureCount: 0,
    ...overrides,
  }
}

const wrappers: VueWrapper[] = []
let fetches: string[] = []
interface Call {
  url: string
  method: string
  body: unknown
}
let calls: Call[] = []

// The view reads the bracket from `useRoute()` now, so every mount here carries
// the app's own route table in a memory router (same shape as
// `OverviewView.spec.ts`); a hand-copied route table would keep passing after a
// rename. Opening the drawer is local `selected` state — one click on the card,
// not a second route.
async function mountView(
  path: string,
  detail: (url?: string) => unknown = () => detailBody(),
  list: () => unknown = () => listed,
  post: () => Response | Promise<Response> = () =>
    new Response(JSON.stringify({ stdout: 'debug', otlp: 'debug' }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    }),
): Promise<{ router: Router; wrapper: VueWrapper }> {
  fetches = []
  calls = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      const method = init?.method ?? 'GET'
      let body: unknown = null
      if (typeof init?.body === 'string') {
        try {
          body = JSON.parse(init.body)
        } catch {
          body = init.body
        }
      }
      calls.push({ url, method, body })
      if (method === 'POST') return post()
      fetches.push(url)
      const payload = url.includes('/api/instances/') ? detail(url) : list()
      return new Response(JSON.stringify(payload), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    }),
  )
  const router = createRouter({ history: createMemoryHistory(), routes })
  await router.push(path)
  await router.isReady()
  const wrapper = mount(InstancesView, { global: { plugins: [router, createPinia()] } })
  wrappers.push(wrapper)
  await flushPromises()
  await wrapper.find('button.panel').trigger('click')
  await flushPromises()
  return { router, wrapper }
}

afterEach(() => {
  for (const wrapper of wrappers.splice(0)) wrapper.unmount()
  vi.unstubAllGlobals()
})

describe('InstancesView range', () => {
  it('asks the detail for the bracket the URL carries', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=10080')
    const detail = fetches.find((url) => url.includes('/api/instances/'))!
    expect(detail).toContain('windowMinutes=10080')
    wrapper.unmount()
  })

  it('re-requests the detail when the operator picks another window', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=60')
    const before = fetches.filter((url) => url.includes('/api/instances/')).length

    await wrapper.get('[data-testid="quick-7d"]').trigger('click')
    await flushPromises()

    const list = fetches.filter((url) => url.includes('/api/instances/'))
    expect(list.length).toBe(before + 1)
    // Indexed access rather than `.at(-1)`: `tsconfig.vitest.json` clears `lib`,
    // so ES2022 array methods do not type-check in specs.
    expect(list[list.length - 1]).toContain('windowMinutes=10080')
    wrapper.unmount()
  })

  it('sends no time parameter to the list itself', async () => {
    // `/api/instances` is the one endpoint with no bracket: its rows are
    // identity and reachability. A `?windowMinutes=` here would be a lie the
    // server ignores — the hint line is what says so out loud.
    const { wrapper } = await mountView('/instances?windowMinutes=10080')
    expect(fetches.filter((url) => url === '/api/instances')).toHaveLength(1)
    wrapper.unmount()
  })

  it('renders an em dash instead of a fabricated zero', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=60', () =>
      detailBody({ failureCount: null }),
    )
    expect(wrapper.get('[data-testid="failure-count"]').text()).toBe('—')
    wrapper.unmount()
  })

  it('renders a counted zero as a zero', async () => {
    // `??`, not `||`: `0` is an answer ("this node was healthy that week"),
    // `null` is the absence of one. A reviewer-proof pin for that difference.
    const { wrapper } = await mountView('/instances?windowMinutes=60')
    expect(wrapper.get('[data-testid="failure-count"]').text()).toBe('0')
    wrapper.unmount()
  })
})

describe('InstancesView drawer link and refusal', () => {
  // Item 3 (spec D5): the drawer's "view this host's failures" link must carry
  // `instance` PLUS the bracket the number was counted over. Deleting
  // `toRouteQuery(draft)` from that link used to leave the whole suite green
  // while sending the operator to a different window than the one they read.
  it('carries the bracket and the host into the failures link (relative)', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=10080')

    const href = wrapper.get('[data-testid="failures-for-host"]').attributes('href')!
    expect(href).toContain('/failures')
    expect(href).toContain('windowMinutes=10080')
    expect(href).toContain('instance=dns-node-1')
    wrapper.unmount()
  })

  it('carries the absolute bracket and the host into the failures link', async () => {
    const from = 1_761_425_200_000
    const to = 1_761_436_800_000
    const { wrapper } = await mountView(`/instances?from=${from}&to=${to}`)

    const href = wrapper.get('[data-testid="failures-for-host"]').attributes('href')!
    expect(href).toContain(`from=${from}`)
    expect(href).toContain(`to=${to}`)
    expect(href).toContain('instance=dns-node-1')
    // A relative shortcut must not leak alongside an absolute pair.
    expect(href).not.toContain('windowMinutes=')
    wrapper.unmount()
  })

  // Item 4: a hand-typed lone `from` must refuse locally and surface it, exactly
  // the way the dashboard refuses it, rather than silently reading the default hour.
  it('refuses a lone from and asks the detail endpoint nothing', async () => {
    const { wrapper } = await mountView('/instances?from=1761425200000')

    expect(fetches.filter((url) => url.includes('/api/instances/'))).toHaveLength(0)
    expect(wrapper.get('[data-testid="detail-invalid"]').text()).toContain('起止')
    wrapper.unmount()
  })
})

describe('InstancesView', () => {
  it('shows mcp unreachable without hiding the instance', async () => {
    const offline = [
      { id: 'n2', host: 'n2', version: '0.1.0', online: false, lastSeen: 1, mcpReachable: false },
    ]
    const { wrapper } = await mountView('/instances', () => detailBody({ instance: offline[0]! }), () => offline)
    expect(wrapper.text()).toContain('n2')
    expect(wrapper.text()).toContain('MCP unreachable')
    wrapper.unmount()
  })

  it('renders live runtime signals and redacted keys for an instance', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=60', () =>
      detailBody({
        protocols: ['udp', 'tcp'],
        configToml: '[server]\nport = 15353',
        redactedKeys: ['observability.basic_auth.password'],
        configOverrides: ['acl', 'rrl'],
        runtime: {
          signals: {
            'nacos[nacos.local]': { subscribedServices: 42 },
            'sql[catalog]': {
              configured: 2,
              loaded: 1,
              refreshFailures: 3,
              sourceDown: true,
            },
            'recursive[recursor]': {
              pool: 'shared',
              workerThreads: null,
              primed: true,
              lastError: null,
              lastSuccessAgeSecs: 12,
            },
            config: {
              source: 'local',
              available: true,
              lkgActive: true,
              rejected: true,
              persisted: true,
            },
            xdp: { attached: true },
          },
        },
      }),
    )
    expect(wrapper.text()).toContain('subscribed services 42')
    expect(wrapper.text()).toContain('zones 1/2 loaded')
    expect(wrapper.text()).toContain('refresh failures 3')
    expect(wrapper.text()).toContain('source down')
    expect(wrapper.text()).toContain('recursive primed · pool shared')
    expect(wrapper.text()).toContain('config local · available · lkg active · rejected')
    expect(wrapper.text()).toContain('fast path attached')
    expect(wrapper.text()).toContain('observability.basic_auth.password')
    expect(wrapper.get('[data-testid="config-overrides"]').text()).toContain('acl, rrl')
    wrapper.unmount()
  })

  it('renders config as read-only pre', () => {
    const wrapper = mount(ConfigPanel, { props: { toml: '[server]\nport = 15353' } })
    expect(wrapper.find('pre').text()).toContain('port = 15353')
    expect(wrapper.find('textarea').exists()).toBe(false)
  })
})

describe('InstancesView runtime log level', () => {
  it('shows the filters the node reports', async () => {
    const { wrapper } = await mountView('/instances', () =>
      detailBody({
        runtime: { signals: {}, logs: { stdout: 'doggy_dns=debug', otlp: null } },
      }),
    )

    expect(wrapper.get('[data-testid="log-level-stdout"]').text()).toBe('doggy_dns=debug')
    expect(wrapper.get('[data-testid="log-level-otlp"]').text()).toBe('off')
    wrapper.unmount()
  })

  it('applies directives and refreshes the detail', async () => {
    const { wrapper } = await mountView('/instances')
    const before = calls.filter(
      (call) => call.method === 'GET' && call.url.includes('/api/instances/'),
    ).length

    await wrapper.get('[data-testid="log-level-input"]').setValue('doggy_dns=debug')
    await wrapper.get('[data-testid="log-level-apply"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.method === 'POST')
    expect(post?.url).toBe('/api/instances/n1/log-level')
    expect(post?.body).toEqual({ directives: 'doggy_dns=debug' })
    const after = calls.filter(
      (call) => call.method === 'GET' && call.url.includes('/api/instances/'),
    ).length
    expect(after).toBe(before + 1)
    wrapper.unmount()
  })

  it('resets to the startup filters', async () => {
    const { wrapper } = await mountView('/instances')

    await wrapper.get('[data-testid="log-level-reset"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.method === 'POST')
    expect(post?.body).toEqual({ reset: true })
    wrapper.unmount()
  })

  it('hides the editor when runtime control is disabled', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))

    expect(wrapper.find('[data-testid="log-level-input"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('MCP_TOKEN')
    wrapper.unmount()
  })

  it('reports the message when the endpoint rejects the change', async () => {
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(
          JSON.stringify({
            error: { code: 'invalid_request', message: 'directives must not be empty' },
          }),
          { status: 400, headers: { 'content-type': 'application/json' } },
        ),
    )

    await wrapper.get('[data-testid="log-level-input"]').setValue('debug')
    await wrapper.get('[data-testid="log-level-apply"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('directives must not be empty')
    wrapper.unmount()
  })
})

describe('InstancesView runtime log level race', () => {
  it('discards a failed change after the drawer moved to another instance', async () => {
    const second = {
      id: 'n2',
      host: 'dns-node-2',
      version: '0.1.0',
      online: true,
      lastSeen: 1,
      mcpReachable: true,
    }
    let resolvePost!: (response: Response) => void
    const pending = new Promise<Response>((resolve) => {
      resolvePost = resolve
    })
    const detailFor = (url?: string) =>
      detailBody({
        instance: url?.includes('/n2') ? second : listed[0]!,
      })

    const { wrapper } = await mountView(
      '/instances',
      detailFor,
      () => [listed[0]!, second],
      () => pending,
    )

    await wrapper.get('[data-testid="log-level-input"]').setValue('debug')
    await wrapper.get('[data-testid="log-level-apply"]').trigger('click')
    await flushPromises()

    await wrapper.get('[aria-label="Close"]').trigger('click')
    await flushPromises()
    await wrapper.findAll('button.panel')[1]!.trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('dns-node-2')
    // The new drawer is not stuck behind the old instance's in-flight write:
    // its controls must be enabled before that answer lands.
    expect(
      wrapper.get('[data-testid="log-level-reset"]').attributes('disabled'),
    ).toBeUndefined()

    resolvePost(
      new Response(
        JSON.stringify({
          error: { code: 'invalid_request', message: 'stale failure' },
        }),
        { status: 400, headers: { 'content-type': 'application/json' } },
      ),
    )
    await flushPromises()

    expect(wrapper.text()).not.toContain('stale failure')
    wrapper.unmount()
  })
})

describe('InstancesView response cache flush', () => {
  const flushBody = {
    strategy: 'clear',
    recordTypes: ['A'],
    xdp: { entriesRemoved: 12 },
    resolvers: ['native'],
    refreshed: [],
  }

  it('flushes the drafted names with the selected strategy', async () => {
    const { wrapper } = await mountView('/instances')

    await wrapper.get('[data-testid="flush-names-input"]').setValue('a.example.com, b.example.com')
    await wrapper.get('[data-testid="flush-strategy"]').setValue('refresh')
    await wrapper.get('[data-testid="flush-names"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/flush-cache'))
    expect(post?.method).toBe('POST')
    expect(post?.url).toBe('/api/instances/n1/flush-cache')
    expect(post?.body).toEqual({
      names: ['a.example.com', 'b.example.com'],
      strategy: 'refresh',
    })
    wrapper.unmount()
  })

  it('flushes every entry without a name list', async () => {
    const { wrapper } = await mountView('/instances')

    await wrapper.get('[data-testid="flush-all"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/flush-cache'))
    expect(post?.body).toEqual({ all: true })
    wrapper.unmount()
  })

  it('renders the outcome counts the endpoint returned', async () => {
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(JSON.stringify(flushBody), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
    )

    await wrapper.get('[data-testid="flush-all"]').trigger('click')
    await flushPromises()

    const result = wrapper.get('[data-testid="flush-result"]').text()
    expect(result).toContain('12')
    expect(result).toContain('native')
    wrapper.unmount()
  })

  it('shows an em dash when the xdp layer did not run', async () => {
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(JSON.stringify({ ...flushBody, strategy: 'refresh', xdp: null }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
    )

    await wrapper.get('[data-testid="flush-names-input"]').setValue('a.example.com')
    await wrapper.get('[data-testid="flush-strategy"]').setValue('refresh')
    await wrapper.get('[data-testid="flush-names"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[data-testid="flush-result"]').text()).toContain('—')
    wrapper.unmount()
  })

  it('renders the records a refresh resolved', async () => {
    const refreshBody = {
      strategy: 'refresh',
      recordTypes: ['A'],
      xdp: null,
      resolvers: ['native'],
      refreshed: [
        {
          name: 'a.example.com',
          recordType: 'A',
          status: 'NOERROR',
          answers: 1,
          records: [{ name: 'a.example.com', recordType: 'A', ttl: 60, data: '192.0.2.10' }],
        },
        {
          name: 'gone.example.com',
          recordType: 'A',
          status: 'NXDOMAIN',
          answers: 0,
          records: [],
        },
      ],
    }
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(JSON.stringify(refreshBody), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
    )

    await wrapper.get('[data-testid="flush-names-input"]').setValue('a.example.com')
    await wrapper.get('[data-testid="flush-strategy"]').setValue('refresh')
    await wrapper.get('[data-testid="flush-names"]').trigger('click')
    await flushPromises()

    const rows = wrapper.findAll('[data-testid="flush-refreshed-row"]')
    expect(rows).toHaveLength(2)
    expect(rows[0]!.text()).toContain('NOERROR')
    expect(rows[0]!.text()).toContain('192.0.2.10')
    expect(rows[0]!.text()).toContain('ttl 60')
    // A row that resolved nothing keeps its status but grows no record list.
    expect(rows[1]!.text()).toContain('NXDOMAIN')
    expect(rows[1]!.find('ul').exists()).toBe(false)
    wrapper.unmount()
  })

  it('hides the controls when runtime control is disabled', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))

    expect(wrapper.find('[data-testid="flush-names-input"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="flush-all"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('reports the message when the endpoint rejects the flush', async () => {
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(
          JSON.stringify({
            error: { code: 'invalid_request', message: 'pass names or all' },
          }),
          { status: 400, headers: { 'content-type': 'application/json' } },
        ),
    )

    await wrapper.get('[data-testid="flush-names-input"]').setValue('a.example.com')
    await wrapper.get('[data-testid="flush-names"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[data-testid="flush-error"]').text()).toContain('pass names or all')
    wrapper.unmount()
  })
})

describe('InstancesView access control', () => {
  const aclState = {
    policy: {
      enabled: true,
      default: 'deny',
      allow: ['10.0.0.0/8'],
      deny: ['203.0.113.0/24'],
      action: 'refuse',
    },
    denied: 12,
    dropped: 0,
  }

  function withAcl() {
    return detailBody({
      runtime: {
        signals: {},
        logs: { stdout: 'info', otlp: 'info' },
        acl: aclState,
      },
    })
  }

  function aclResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  it('shows the policy and the counters the node reports', async () => {
    const { wrapper } = await mountView('/instances', withAcl)

    expect(wrapper.get('[data-testid="acl-policy"]').text()).toBe('deny by default · refuse')
    expect(wrapper.get('[data-testid="acl-counters"]').text()).toBe('12 / 0')
    expect(wrapper.get('[data-testid="acl-allow"]').text()).toBe('allow 10.0.0.0/8')
    expect(wrapper.get('[data-testid="acl-deny"]').text()).toBe('deny 203.0.113.0/24')
    wrapper.unmount()
  })

  it('prefills the editor from the current policy', async () => {
    const { wrapper } = await mountView('/instances', withAcl)

    expect(
      (wrapper.get('[data-testid="acl-enabled"]').element as HTMLInputElement).checked,
    ).toBe(true)
    expect((wrapper.get('[data-testid="acl-default"]').element as HTMLSelectElement).value).toBe(
      'deny',
    )
    expect((wrapper.get('[data-testid="acl-action"]').element as HTMLSelectElement).value).toBe(
      'refuse',
    )
    expect(
      (wrapper.get('[data-testid="acl-allow-input"]').element as HTMLTextAreaElement).value,
    ).toBe('10.0.0.0/8')
    wrapper.unmount()
  })

  it('applies the whole policy and refetches the detail', async () => {
    const { wrapper } = await mountView('/instances', withAcl, () => listed, () =>
      aclResponse({
        policy: {
          enabled: false,
          default: 'allow',
          allow: ['192.168.0.0/16', '2001:db8::/32'],
          deny: [],
          action: 'drop',
        },
        denied: 12,
        dropped: 0,
      }),
    )
    const before = fetches.filter((url) => url.includes('/api/instances/')).length

    await wrapper.get('[data-testid="acl-enabled"]').setValue(false)
    await wrapper.get('[data-testid="acl-default"]').setValue('allow')
    await wrapper.get('[data-testid="acl-action"]').setValue('drop')
    await wrapper
      .get('[data-testid="acl-allow-input"]')
      .setValue('192.168.0.0/16\n2001:db8::/32')
    await wrapper.get('[data-testid="acl-deny-input"]').setValue('')
    await wrapper.get('[data-testid="acl-apply"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/acl'))
    expect(post?.method).toBe('POST')
    expect(post?.url).toBe('/api/instances/n1/acl')
    expect(post?.body).toEqual({
      policy: {
        enabled: false,
        default: 'allow',
        allow: ['192.168.0.0/16', '2001:db8::/32'],
        deny: [],
        action: 'drop',
      },
    })
    const after = fetches.filter((url) => url.includes('/api/instances/')).length
    expect(after).toBe(before + 1)
    wrapper.unmount()
  })

  it('resets to the startup policy', async () => {
    const { wrapper } = await mountView('/instances', withAcl, () => listed, () =>
      aclResponse(aclState),
    )

    await wrapper.get('[data-testid="acl-reset"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/acl'))
    expect(post?.body).toEqual({ reset: true })
    wrapper.unmount()
  })

  it('hides the editor when runtime control is disabled', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))

    expect(wrapper.find('[data-testid="acl-enabled"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('MCP_TOKEN')
    wrapper.unmount()
  })

  it('reports the message when the endpoint rejects the policy', async () => {
    const { wrapper } = await mountView('/instances', withAcl, () => listed, () =>
      aclResponse(
        { error: { code: 'invalid_request', message: 'invalid CIDR: 10.0.0.0/33' } },
        400,
      ),
    )

    await wrapper.get('[data-testid="acl-allow-input"]').setValue('10.0.0.0/33')
    await wrapper.get('[data-testid="acl-apply"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[data-testid="acl-error"]').text()).toContain('invalid CIDR')
    wrapper.unmount()
  })
})

describe('InstancesView access control guards', () => {
  const aclState = {
    policy: {
      enabled: true,
      default: 'deny',
      allow: ['10.0.0.0/8'],
      deny: ['203.0.113.0/24'],
      action: 'refuse',
    },
    denied: 12,
    dropped: 0,
  }

  function detailWithAcl(instance = listed[0]!) {
    return detailBody({
      instance,
      runtime: {
        signals: {},
        logs: { stdout: 'info', otlp: 'info' },
        acl: aclState,
      },
    })
  }

  it('refuses to replace a policy it could not read', async () => {
    const { wrapper } = await mountView('/instances')

    expect(wrapper.text()).toContain('MCP did not return an ACL policy.')
    expect(wrapper.get('[data-testid="acl-apply"]').attributes('disabled')).toBeDefined()
    expect(wrapper.get('[data-testid="acl-reset"]').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })

  it('keeps the operator edits across a range refetch', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=60', () => detailWithAcl())

    await wrapper.get('[data-testid="acl-allow-input"]').setValue('198.51.100.0/24')
    await wrapper.get('[data-testid="quick-7d"]').trigger('click')
    await flushPromises()

    expect(
      (wrapper.get('[data-testid="acl-allow-input"]').element as HTMLTextAreaElement).value,
    ).toBe('198.51.100.0/24')
    wrapper.unmount()
  })

  it('discards a failed ACL change after the drawer moved to another instance', async () => {
    const second = {
      id: 'n2',
      host: 'dns-node-2',
      version: '0.1.0',
      online: true,
      lastSeen: 1,
      mcpReachable: true,
    }
    let resolvePost!: (response: Response) => void
    const pending = new Promise<Response>((resolve) => {
      resolvePost = resolve
    })

    const { wrapper } = await mountView(
      '/instances',
      (url) => detailWithAcl(url?.includes('/n2') ? second : listed[0]!),
      () => [listed[0]!, second],
      () => pending,
    )

    await wrapper.get('[data-testid="acl-apply"]').trigger('click')
    await flushPromises()

    await wrapper.get('[aria-label="Close"]').trigger('click')
    await flushPromises()
    await wrapper.findAll('button.panel')[1]!.trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('dns-node-2')
    expect(wrapper.get('[data-testid="acl-reset"]').attributes('disabled')).toBeUndefined()

    resolvePost(
      new Response(
        JSON.stringify({
          error: { code: 'invalid_request', message: 'stale acl failure' },
        }),
        { status: 400, headers: { 'content-type': 'application/json' } },
      ),
    )
    await flushPromises()

    expect(wrapper.text()).not.toContain('stale acl failure')
    wrapper.unmount()
  })
})

describe('InstancesView response rate limiting', () => {
  const rrlState = {
    policy: {
      enabled: true,
      positive_per_second: 5,
      nodata_per_second: 5,
      nxdomain_per_second: 5,
      referral_per_second: 5,
      errors_per_second: 5,
      all_per_second: 0,
      bytes_per_second: 0,
      window_secs: 15,
      slip: 2,
      ipv4_prefix_len: 24,
      ipv6_prefix_len: 56,
      log_only: false,
      exempt_clients: ['10.0.0.0/8'],
      max_table_size: 200000,
    },
    candidates: 1200,
    exempt: 18,
    overLimit: 5,
    dropped: 4,
    truncated: 1,
    logged: 0,
  }

  function withRrl() {
    return detailBody({
      runtime: {
        signals: {},
        logs: { stdout: 'info', otlp: 'info' },
        rrl: rrlState,
      },
    })
  }

  function jsonResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  it('shows the policy and the counters the node reports', async () => {
    const { wrapper } = await mountView('/instances', withRrl)

    expect(wrapper.get('[data-testid="rrl-policy"]').text()).toBe('enabled · positive 5/s · slip 2')
    expect(wrapper.get('[data-testid="rrl-counters"]').text()).toBe('5 / 4')
    expect(wrapper.get('[data-testid="rrl-counters-more"]').text()).toContain('candidates 1200')
    expect(wrapper.get('[data-testid="rrl-counters-more"]').text()).toContain('truncated 1')
    expect(wrapper.get('[data-testid="rrl-exempt-clients"]').text()).toBe('exempt 10.0.0.0/8')
    wrapper.unmount()
  })

  it('prefills the editor from the current policy', async () => {
    const { wrapper } = await mountView('/instances', withRrl)

    expect((wrapper.get('[data-testid="rrl-enabled"]').element as HTMLInputElement).checked).toBe(
      true,
    )
    expect(
      (wrapper.get('[data-testid="rrl-positive"]').element as HTMLInputElement).value,
    ).toBe('5')
    expect((wrapper.get('[data-testid="rrl-window"]').element as HTMLInputElement).value).toBe(
      '15',
    )
    expect(
      (wrapper.get('[data-testid="rrl-max-table-size"]').element as HTMLInputElement).value,
    ).toBe('200000')
    expect(
      (wrapper.get('[data-testid="rrl-exempt-input"]').element as HTMLTextAreaElement).value,
    ).toBe('10.0.0.0/8')
    wrapper.unmount()
  })

  it('applies the whole policy and refetches the detail', async () => {
    const updated = {
      ...rrlState,
      policy: { ...rrlState.policy, enabled: false, positive_per_second: 9, slip: 0 },
    }
    const { wrapper } = await mountView('/instances', withRrl, () => listed, () =>
      jsonResponse(updated),
    )
    const before = fetches.filter((url) => url.includes('/api/instances/')).length

    await wrapper.get('[data-testid="rrl-enabled"]').setValue(false)
    await wrapper.get('[data-testid="rrl-positive"]').setValue('9')
    await wrapper.get('[data-testid="rrl-slip"]').setValue('0')
    await wrapper.get('[data-testid="rrl-log-only"]').setValue(true)
    await wrapper.get('[data-testid="rrl-exempt-input"]').setValue('10.0.0.0/8\n192.168.0.0/16')
    await wrapper.get('[data-testid="rrl-apply"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/rrl'))
    expect(post?.url).toBe('/api/instances/n1/rrl')
    expect(post?.body).toEqual({
      policy: {
        enabled: false,
        positive_per_second: 9,
        nodata_per_second: 5,
        nxdomain_per_second: 5,
        referral_per_second: 5,
        errors_per_second: 5,
        all_per_second: 0,
        bytes_per_second: 0,
        window_secs: 15,
        slip: 0,
        ipv4_prefix_len: 24,
        ipv6_prefix_len: 56,
        log_only: true,
        exempt_clients: ['10.0.0.0/8', '192.168.0.0/16'],
        max_table_size: 200000,
      },
    })
    const after = fetches.filter((url) => url.includes('/api/instances/')).length
    expect(after).toBe(before + 1)
    wrapper.unmount()
  })

  it('resets to the startup policy', async () => {
    const { wrapper } = await mountView('/instances', withRrl, () => listed, () =>
      jsonResponse(rrlState),
    )

    await wrapper.get('[data-testid="rrl-reset"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/rrl'))
    expect(post?.body).toEqual({ reset: true })
    wrapper.unmount()
  })

  it('hides the editor when runtime control is disabled', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))

    expect(wrapper.find('[data-testid="rrl-enabled"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('refuses to replace a policy it could not read and reports rejections', async () => {
    const { wrapper } = await mountView('/instances')
    expect(wrapper.text()).toContain('MCP did not return an RRL policy.')
    expect(wrapper.get('[data-testid="rrl-apply"]').attributes('disabled')).toBeDefined()
    expect(wrapper.get('[data-testid="rrl-reset"]').attributes('disabled')).toBeDefined()
    wrapper.unmount()

    const rejecting = await mountView('/instances', withRrl, () => listed, () =>
      jsonResponse({ error: { code: 'invalid_request', message: 'invalid CIDR: bad-cidr' } }, 400),
    )
    await rejecting.wrapper.get('[data-testid="rrl-apply"]').trigger('click')
    await flushPromises()
    expect(rejecting.wrapper.get('[data-testid="rrl-error"]').text()).toContain('invalid CIDR')
    rejecting.wrapper.unmount()
  })
})

describe('InstancesView configuration reload', () => {
  function jsonResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  const outcome = {
    result: 'planned',
    dryRun: true,
    generation: 3,
    changes: [
      {
        plugin: 'fallback',
        kind: 'forward',
        action: 'modify',
        fields: ['upstream'],
        cache: 'preserved',
      },
    ],
    restartRequired: ['server.listen_addr'],
    message: 'candidate validated',
  }

  it('shows the reload status the node reports', async () => {
    const { wrapper } = await mountView('/instances', () =>
      detailBody({
        reload: {
          source: 'nacos',
          loadedFrom: 'nacos',
          generation: 7,
          lastResult: 'applied',
          lastRemoteSuccess: 1,
          lastApplied: 2,
          inProgress: false,
          persisted: true,
          kernelPending: false,
          overrides: ['acl'],
          lastError: null,
        },
      }),
    )

    expect(wrapper.get('[data-testid="reload-source"]').text()).toBe('nacos · nacos')
    expect(wrapper.get('[data-testid="reload-generation"]').text()).toBe('7')
    expect(wrapper.get('[data-testid="reload-last-result"]').text()).toBe('applied')
    expect(wrapper.get('[data-testid="reload-overrides"]').text()).toBe('acl')
    expect(wrapper.get('[data-testid="reload-flags"]').text()).toContain('persisted yes')
    wrapper.unmount()
  })

  it('prefills and sends the expected generation for a dry run', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(outcome),
    )
    expect(
      (wrapper.get('[data-testid="reload-expected"]').element as HTMLInputElement).value,
    ).toBe('1')
    const before = fetches.filter((url) => url.includes('/api/instances/')).length

    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/reload-config'))
    expect(post?.url).toBe('/api/instances/n1/reload-config')
    expect(post?.body).toEqual({ dryRun: true, expectedGeneration: 1 })
    const result = wrapper.get('[data-testid="reload-outcome"]')
    expect(result.text()).toContain('planned')
    expect(result.text()).toContain('generation 3')
    expect(result.text()).toContain('dry run')
    expect(result.get('[data-testid="reload-change"]').text()).toContain('fallback')
    expect(result.get('[data-testid="reload-change"]').text()).toContain('upstream')
    expect(result.get('[data-testid="reload-restart"]').text()).toContain('server.listen_addr')
    expect(result.get('[data-testid="reload-message"]').text()).toBe('candidate validated')
    const after = fetches.filter((url) => url.includes('/api/instances/')).length
    expect(after).toBe(before)
    wrapper.unmount()
  })

  it('applies a reload with an optional generation and refetches the detail', async () => {
    const applied = { ...outcome, dryRun: false, result: 'applied' }
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(applied),
    )
    const before = fetches.filter((url) => url.includes('/api/instances/')).length

    await wrapper.get('[data-testid="reload-expected"]').setValue('')
    await wrapper.get('[data-testid="reload-apply"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/reload-config'))
    expect(post?.body).toEqual({ dryRun: false })
    const after = fetches.filter((url) => url.includes('/api/instances/')).length
    expect(after).toBe(before + 1)
    wrapper.unmount()
  })

  it('rejects a non-numeric expected generation without posting', async () => {
    const { wrapper } = await mountView('/instances')

    await wrapper.get('[data-testid="reload-expected"]').setValue('abc')
    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()

    expect(calls.find((call) => call.url.endsWith('/reload-config'))).toBeUndefined()
    expect(wrapper.get('[data-testid="reload-error"]').text()).toContain('expected generation')
    wrapper.unmount()
  })

  it('reports the endpoint message when the reload is rejected', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(
        { error: { code: 'invalid_request', message: 'generation changed: expected 9, current 2' } },
        400,
      ),
    )

    await wrapper.get('[data-testid="reload-apply"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[data-testid="reload-error"]').text()).toContain('generation changed')
    wrapper.unmount()
  })

  it('hides the controls when runtime control is disabled', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))

    expect(wrapper.find('[data-testid="reload-dry-run"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="reload-apply"]').exists()).toBe(false)
    wrapper.unmount()
  })
})

describe('InstancesView explain query', () => {
  function jsonResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  const sqlResult = {
    query: { name: 'api.example.com.', recordType: 'A', clientIp: '10.0.1.20' },
    view: 'internal',
    acl: { decision: 'allow', action: null },
    xdp: { enabled: true },
    route: {
      plugin: 'sql[catalog]',
      kind: 'sql',
      matchedZone: 'example.com.',
      authoritative: true,
      sql: {
        mode: 'lazy',
        cache: { state: 'hit', remainingTtlSecs: 25 },
        soaSerial: 2026121801,
        result: { status: 'NOERROR', aa: 1, ra: 0 },
      },
      cacheInspectable: null,
      reason: null,
    },
    resolution: {
      status: 'NOERROR',
      aa: 1,
      ra: 0,
      answeredBy: 'sql[catalog]',
      answers: 2,
    },
    reason: null,
  }

  it('posts the query and renders the SQL route and resolution', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(sqlResult),
    )

    await wrapper.get('[data-testid="explain-name"]').setValue('api.example.com.')
    await wrapper.get('[data-testid="explain-type"]').setValue('A')
    await wrapper.get('[data-testid="explain-client-ip"]').setValue('10.0.1.20')
    await wrapper.get('[data-testid="explain-resolve"]').setValue(true)
    await wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/explain-query'))
    expect(post?.url).toBe('/api/instances/n1/explain-query')
    expect(post?.body).toEqual({
      name: 'api.example.com.',
      recordType: 'A',
      clientIp: '10.0.1.20',
      resolve: true,
    })
    const summary = wrapper.get('[data-testid="explain-summary"]').text()
    expect(summary).toContain('view internal')
    expect(summary).toContain('ACL allow')
    expect(summary).toContain('xdp enabled')
    const route = wrapper.get('[data-testid="explain-route"]').text()
    expect(route).toContain('sql[catalog]')
    expect(route).toContain('zone example.com.')
    expect(route).toContain('cache hit (25s)')
    expect(route).toContain('soa 2026121801')
    expect(route).toContain('NOERROR aa=1 ra=0')
    const resolution = wrapper.get('[data-testid="explain-resolution"]').text()
    expect(resolution).toContain('answered by sql[catalog]')
    expect(resolution).toContain('2 answers')
    wrapper.unmount()
  })

  it('renders a non-SQL route and a denial without a route', async () => {
    const forward = {
      ...sqlResult,
      resolution: null,
      route: {
        plugin: 'forward[fallback]',
        kind: 'forward',
        matchedZone: null,
        authoritative: null,
        sql: null,
        cacheInspectable: false,
        reason: 'plugin_not_inspectable',
      },
      reason: 'no_matching_plugin',
    }
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(forward),
    )

    await wrapper.get('[data-testid="explain-name"]').setValue('api.example.com.')
    await wrapper.get('[data-testid="explain-client-ip"]').setValue('10.0.1.20')
    await wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()

    const route = wrapper.get('[data-testid="explain-route"]').text()
    expect(route).toContain('forward[fallback]')
    expect(route).toContain('cache inspectable no')
    expect(route).toContain('plugin_not_inspectable')
    expect(wrapper.get('[data-testid="explain-reason"]').text()).toContain('no_matching_plugin')
    wrapper.unmount()

    const denied = {
      ...sqlResult,
      acl: { decision: 'deny', action: 'refuse' },
      route: null,
      resolution: null,
      reason: null,
    }
    const second = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse(denied),
    )
    await second.wrapper.get('[data-testid="explain-name"]').setValue('api.example.com.')
    await second.wrapper.get('[data-testid="explain-client-ip"]').setValue('203.0.113.5')
    await second.wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()
    expect(second.wrapper.get('[data-testid="explain-summary"]').text()).toContain('ACL deny (refuse)')
    expect(second.wrapper.find('[data-testid="explain-no-route"]').exists()).toBe(true)
    second.wrapper.unmount()
  })

  it('hides the controls when runtime control is disabled and reports rejections', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody({ controlEnabled: false }))
    expect(wrapper.find('[data-testid="explain-name"]').exists()).toBe(false)
    wrapper.unmount()

    const rejecting = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse({ error: { code: 'invalid_request', message: 'invalid client_ip' } }, 400),
    )
    await rejecting.wrapper.get('[data-testid="explain-name"]').setValue('api.example.com.')
    await rejecting.wrapper.get('[data-testid="explain-client-ip"]').setValue('bad')
    await rejecting.wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()
    expect(rejecting.wrapper.get('[data-testid="explain-error"]').text()).toContain(
      'invalid client_ip',
    )
    rejecting.wrapper.unmount()
  })
})

describe('InstancesView cache flush view', () => {
  it('sends the view only with refresh and shows the reported view', async () => {
    const { wrapper } = await mountView(
      '/instances',
      () => detailBody(),
      () => listed,
      () =>
        new Response(
          JSON.stringify({
            strategy: 'refresh',
            recordTypes: ['A'],
            view: 'internal',
            xdp: null,
            resolvers: ['native'],
            refreshed: [],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        ),
    )

    expect(wrapper.find('[data-testid="flush-view-input"]').exists()).toBe(false)
    await wrapper.get('[data-testid="flush-names-input"]').setValue('a.example.com')
    await wrapper.get('[data-testid="flush-strategy"]').setValue('refresh')
    await wrapper.get('[data-testid="flush-view-input"]').setValue('internal')
    await wrapper.get('[data-testid="flush-names"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.url.endsWith('/flush-cache'))
    expect(post?.body).toEqual({
      names: ['a.example.com'],
      strategy: 'refresh',
      view: 'internal',
    })
    expect(wrapper.get('[data-testid="flush-result"]').text()).toContain('view internal')
    wrapper.unmount()
  })
})

describe('InstancesView review regressions', () => {
  function jsonResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  const rrlState = {
    policy: {
      enabled: true,
      positive_per_second: 5,
      nodata_per_second: 5,
      nxdomain_per_second: 5,
      referral_per_second: 5,
      errors_per_second: 5,
      all_per_second: 0,
      bytes_per_second: 0,
      window_secs: 15,
      slip: 2,
      ipv4_prefix_len: 24,
      ipv6_prefix_len: 56,
      log_only: false,
      exempt_clients: ['10.0.0.0/8'],
      max_table_size: 200000,
    },
    candidates: 1200,
    exempt: 18,
    overLimit: 5,
    dropped: 4,
    truncated: 1,
    logged: 0,
  }

  function detailWithGeneration(generation: number) {
    return detailBody({
      reload: {
        source: 'local',
        loadedFrom: 'file',
        generation,
        lastResult: 'applied',
        lastRemoteSuccess: null,
        lastApplied: 1,
        inProgress: false,
        persisted: true,
        kernelPending: false,
        overrides: [],
        lastError: null,
      },
    })
  }

  const planned = {
    result: 'planned',
    dryRun: true,
    generation: 3,
    changes: [],
    restartRequired: [],
    message: null,
  }

  it('re-prefills the expected generation when the node reports a new one', async () => {
    let generation = 1
    const { wrapper } = await mountView(
      '/instances?windowMinutes=60',
      () => detailWithGeneration(generation),
      () => listed,
      () => jsonResponse(planned),
    )
    expect(
      (wrapper.get('[data-testid="reload-expected"]').element as HTMLInputElement).value,
    ).toBe('1')

    generation = 2
    await wrapper.get('[data-testid="quick-7d"]').trigger('click')
    await flushPromises()
    expect(
      (wrapper.get('[data-testid="reload-expected"]').element as HTMLInputElement).value,
    ).toBe('2')

    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()
    const post = calls.find((call) => call.url.endsWith('/reload-config'))
    expect(post?.body).toEqual({ dryRun: true, expectedGeneration: 2 })
    wrapper.unmount()
  })

  it('does not label a non-dry-run unchanged outcome as applied', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse({ ...planned, result: 'unchanged', dryRun: false }),
    )

    await wrapper.get('[data-testid="reload-apply"]').trigger('click')
    await flushPromises()

    const outcome = wrapper.get('[data-testid="reload-outcome"]').text()
    expect(outcome).toContain('unchanged')
    expect(outcome).toContain('generation 3')
    expect(outcome).not.toContain('applied')
    expect(outcome).not.toContain('dry run')
    wrapper.unmount()
  })

  it('clears the previous reload outcome when a retry fails', async () => {
    let attempt = 0
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () => {
      attempt += 1
      return attempt === 1
        ? jsonResponse(planned)
        : jsonResponse({ error: { code: 'invalid_request', message: 'generation changed' } }, 400)
    })

    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="reload-outcome"]').exists()).toBe(true)

    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="reload-outcome"]').exists()).toBe(false)
    expect(wrapper.get('[data-testid="reload-error"]').text()).toContain('generation changed')
    wrapper.unmount()
  })

  it('rejects a blank RRL numeric field instead of treating it as unlimited', async () => {
    const { wrapper } = await mountView('/instances', () =>
      detailBody({
        runtime: { signals: {}, logs: { stdout: 'info', otlp: 'info' }, rrl: rrlState },
      }),
    )

    await wrapper.get('[data-testid="rrl-positive"]').setValue('')
    await wrapper.get('[data-testid="rrl-apply"]').trigger('click')
    await flushPromises()

    expect(calls.find((call) => call.method === 'POST')).toBeUndefined()
    expect(wrapper.get('[data-testid="rrl-error"]').text()).toContain('positive_per_second')
    wrapper.unmount()
  })

  it('clears the previous explain result when a retry fails', async () => {
    let attempt = 0
    const explained = {
      query: { name: 'api.example.com.', recordType: 'A', clientIp: '10.0.1.20' },
      view: 'default',
      acl: { decision: 'allow', action: null },
      xdp: { enabled: true },
      route: null,
      resolution: null,
      reason: 'no_matching_plugin',
    }
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () => {
      attempt += 1
      return attempt === 1
        ? jsonResponse(explained)
        : jsonResponse({ error: { code: 'invalid_request', message: 'invalid client_ip' } }, 400)
    })

    await wrapper.get('[data-testid="explain-name"]').setValue('api.example.com.')
    await wrapper.get('[data-testid="explain-client-ip"]').setValue('10.0.1.20')
    await wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="explain-result"]').exists()).toBe(true)

    await wrapper.get('[data-testid="explain-client-ip"]').setValue('bad')
    await wrapper.get('[data-testid="explain-run"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="explain-result"]').exists()).toBe(false)
    expect(wrapper.get('[data-testid="explain-error"]').text()).toContain('invalid client_ip')
    wrapper.unmount()
  })
})

describe('InstancesView reload draft guarantees', () => {
  function jsonResponse(body: unknown, status = 200) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    })
  }

  it('keeps an edited expected generation across a same-generation range refetch', async () => {
    const { wrapper } = await mountView('/instances?windowMinutes=60')

    await wrapper.get('[data-testid="reload-expected"]').setValue('7')
    await wrapper.get('[data-testid="quick-7d"]').trigger('click')
    await flushPromises()

    expect(
      (wrapper.get('[data-testid="reload-expected"]').element as HTMLInputElement).value,
    ).toBe('7')
    wrapper.unmount()
  })

  it('clears the previous reload outcome before a local validation failure', async () => {
    const { wrapper } = await mountView('/instances', () => detailBody(), () => listed, () =>
      jsonResponse({
        result: 'planned',
        dryRun: true,
        generation: 1,
        changes: [],
        restartRequired: [],
        message: null,
      }),
    )

    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="reload-outcome"]').exists()).toBe(true)

    await wrapper.get('[data-testid="reload-expected"]').setValue('abc')
    await wrapper.get('[data-testid="reload-dry-run"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="reload-outcome"]').exists()).toBe(false)
    expect(wrapper.get('[data-testid="reload-error"]').text()).toContain('expected generation')
    wrapper.unmount()
  })
})
