import assert from 'node:assert/strict'
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { mockHost, mountWorker } from 'orca/testing'
import { backend, context, workspaceId } from './fixtures'
import { makeWorker } from './worker'
import { connect, terminalCommand, type Client, type CliStack } from './cli'
import type { Action } from './protocol'

const caller = { panel: 'stacks' }
const capabilities = ['workspace:read', 'settings:own', 'terminal:send']

async function fixture(fn: (dir: string) => Promise<void>) {
  const dir = await mkdtemp(join(tmpdir(), 'devdeck-orca-'))
  try {
    await fn(await realpath(dir))
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}

function sample(root: string, worktree: string | null, runtime: string | null): CliStack {
  return { ...backend, root, worktree, runtime, orphan: false, live: runtime !== null, pid: runtime === null ? null : 42 }
}

function client(overrides: Partial<Client>): Client {
  return {
    executable: '/fixture/devdeck',
    stream: async () => 'unsupported',
    list: async () => assert.fail('fixture did not expect ls'),
    run: async () => assert.fail('fixture did not expect an action'),
    ...overrides,
  }
}

function hostFor(path: string, hostId = 'local', kind = 'worktree') {
  return mockHost({ capabilities, results: {
    'workspace.readContext': context,
    'workspace.list': { workspaces: [{ id: workspaceId, name: 'shop-login', kind, path, branch: 'feature', hostId }], truncated: false },
    'terminal.create': { terminalId: 'fixture-terminal' },
  } })
}

test('canonical scopes match multiple stack roots but exclude siblings, nested worktrees and orphans', () => fixture(async (dir) => {
  const root = join(dir, 'shop')
  const alias = join(dir, 'alias')
  const sibling = join(dir, 'shop-v2')
  const nested = join(root, 'nested')
  const api = join(root, 'api')
  const web = join(root, 'web')
  for (const path of [sibling, nested, api, web]) await mkdir(path, { recursive: true })
  await symlink(root, alias)
  await symlink(sibling, join(root, 'escape'))
  const stacks = [sample(join(alias, 'api'), alias, '/runtime/one'), sample(web, root, null),
    sample(sibling, sibling, '/runtime/sibling'), sample(nested, nested, '/runtime/nested'),
    sample(join(root, 'escape'), root, '/runtime/escape'), { ...sample(root, null, '/runtime/orphan'), orphan: true }]
  const host = hostFor(alias)
  const worker = await mountWorker(makeWorker(async () => client({ list: async () => stacks })), { host })
  try {
    const result = await worker.request('devdeck.watch', { workspaceId }, caller)
    assert.equal(result.mode, 'legacy')
    const state = result.snapshot
    assert.ok(state)
    assert.equal(state.kind, 'local')
    if (state.kind !== 'local') assert.fail('expected local worktree')
    assert.deepEqual(state.stacks.map((s) => [s.folder, s.root, s.live]), [['api', api, true], ['web', web, false]])
    assert.deepEqual(worker.refusals, [])
  } finally {
    await worker.deactivate()
  }
}))

test('folder workspace includes its own checkout subtree, not nested worktrees', () => fixture(async (parent) => {
  const folder = join(parent, 'workspace')
  const owned = join(folder, 'api')
  const nested = join(folder, 'linked')
  const standalone = join(folder, 'standalone')
  for (const path of [owned, nested, standalone]) await mkdir(path, { recursive: true })
  const nestedStack = sample(nested, nested, '/runtime/nested')
  const host = hostFor(folder, 'local', 'folder')
  const worker = await mountWorker(makeWorker(async () => client({
    list: async () => [sample(owned, parent, '/runtime/api'), nestedStack, sample(standalone, null, null)],
  })), { host })
  try {
    const state = await worker.request('devdeck.snapshot', { workspaceId }, caller)
    assert.equal(state.kind, 'local')
    if (state.kind !== 'local') assert.fail('expected local folder')
    assert.deepEqual(state.stacks.map((s) => s.folder), ['api', 'standalone'])
    await assert.rejects(worker.request('devdeck.action', {
      workspaceId, action: { kind: 'down', target: { root: nested, runtime: '/runtime/nested', pid: 42 } },
    }, caller), /no longer belongs/)
  } finally {
    await worker.deactivate()
  }
}))

test('remote workspace never resolves or runs devdeck', async () => {
  const host = hostFor('/shared-looking/path', 'ssh:remote')
  const worker = await mountWorker(makeWorker(async () => assert.fail('not a local worktree')), { host })
  try {
    const result = await worker.request('devdeck.watch', { workspaceId }, caller)
    assert.equal(result.mode, 'unavailable')
    await assert.rejects(worker.request('devdeck.action', { workspaceId, action: { kind: 'dashboard' } }, caller), /local workspaces/)
    assert.deepEqual(host.callsOf('terminal.create'), [])
  } finally {
    await worker.deactivate()
  }
})

test('validates fresh manager identity and allowed action; dispatches only exact, literal argv', () => fixture(async (root) => {
  const host = hostFor(root)
  const runtime = join(root, 'runtime; $(echo bad)')
  const process = `--all; $(echo bad) 'quoted' \\`
  const target = { root, runtime, pid: 42 }
  const live = { ...sample(root, root, runtime), processes: [{ name: process, phase: 'ready', restart_count: 0, ports: [] }] }
  let stack = live
  const commands: string[][] = []
  const executable = '/Tools With Space/devdeck'
  const worker = await mountWorker(makeWorker(async () => client({
    executable, list: async () => [stack], run: async (args) => { commands.push(args); return 'Done' },
  })), { host })
  try {
    const request = (action: Action) =>
      worker.request('devdeck.action', { workspaceId, action }, caller)
    const exact = [`--root=${root}`, `--runtime=${runtime}`, '--pid=42']
    await request({ kind: 'stop', target, name: process })
    assert.deepEqual(commands, [['stack-action', 'stop', ...exact, '--', process]])
    await assert.rejects(request({ kind: 'stop', target, name: '--all' }), /no longer available/)
    await assert.rejects(request({ kind: 'down', target: { ...target, root: '/other/worktree' } }), /stack changed/)
    stack = { ...live, pid: 43 }
    await assert.rejects(request({ kind: 'down', target }), /stack changed/)
    stack = { ...live, unresponsive: true }
    await assert.rejects(request({ kind: 'down', target }), /no longer available/)
    await request({ kind: 'terminate', target })
    stack = live
    await assert.rejects(request({ kind: 'terminate', target }), /no longer available/)
    await request({ kind: 'logs', target, name: process })
    await request({ kind: 'wait', target })
    await request({ kind: 'tasks', target })
    await request({ kind: 'run', target, name: 'app:build' })
    await request({ kind: 'dashboard' })
    assert.deepEqual(host.calls.filter((call) => call.method === 'terminal.create').map((call) => call.params), [
      { workspaceId, title: 'Devdeck logs', command: terminalCommand([executable, 'logs', `--stack=${runtime}`, '--follow', '--', process]) },
      { workspaceId, title: 'Devdeck wait', command: terminalCommand([executable, 'stack-action', 'wait', ...exact]) },
      { workspaceId, title: 'Devdeck tasks', command: terminalCommand([executable, 'stack-action', 'tasks', ...exact]) },
      { workspaceId, title: 'Devdeck task', command: terminalCommand([executable, 'stack-action', 'run', ...exact, '--', 'app:build']) },
      { workspaceId, title: 'Devdeck', command: terminalCommand([executable, 'ui']) },
    ])
    stack = { ...sample(root, root, null), processes: [] }
    await request({ kind: 'up', target: { root, runtime: null, pid: null } })
    assert.deepEqual(commands, [
      ['stack-action', 'stop', ...exact, '--', process],
      ['stack-action', 'terminate', ...exact],
      ['stack-action', 'up', `--root=${root}`],
    ])
    assert.deepEqual(worker.refusals, [])
  } finally {
    await worker.deactivate()
  }
}))

test('refuses to dispatch when focus changes during action discovery', () => fixture(async (root) => {
  const host = hostFor(root)
  const runtime = '/fixture/runtime'
  const stack = sample(root, root, runtime)
  const worker = await mountWorker(makeWorker(async () => client({
    list: async () => {
      host.respond('workspace.readContext', { ...context, workspaceId: 'another-worktree' })
      return [stack]
    },
  })), { host })
  try {
    await assert.rejects(worker.request('devdeck.action', {
      workspaceId, action: { kind: 'down', target: { root, runtime, pid: 42 } },
    }, caller), /worktree changed/)
  } finally {
    await worker.deactivate()
  }
}))

test('streams scoped replacements on one connection and uses fresh discovery for actions', { timeout: 2500 }, () => fixture(async (dir) => {
  const root = join(dir, 'shop')
  const sibling = join(dir, 'other')
  await mkdir(root)
  await mkdir(sibling)
  const old = sample(root, null, '/runtime/shop')
  const foreign = sample(sibling, null, '/runtime/other')
  let receive!: (rows: CliStack[]) => void
  let starts = 0
  let stops = 0
  let lists = 0
  const worker = await mountWorker(makeWorker(async () => client({
    stream: (update, signal) => {
      assert.equal(starts, stops, 'the replaced feed must stop before starting its successor')
      starts++
      receive = update
      receive([old, foreign])
      const done = Promise.withResolvers<never>()
      signal.addEventListener('abort', () => { stops++; done.reject(signal.reason) }, { once: true })
      return done.promise
    },
    list: async () => { lists++; return [{ ...old, pid: 43 }] },
  })), { host: hostFor(root) })
  try {
    const first = await worker.request('devdeck.watch', { workspaceId }, caller)
    if (first.mode !== 'stream' || first.snapshot?.kind !== 'local') assert.fail('expected scoped stream')
    assert.deepEqual(first.snapshot.stacks.map((stack) => stack.root), [root])
    await assert.rejects(worker.request('devdeck.action', {
      workspaceId, action: { kind: 'down', target: { root, runtime: old.runtime, pid: 42 } },
    }, caller), /stack changed/)
    assert.equal(lists, 1)
    receive([{ ...old, state: 'hung', unresponsive: true }])
    receive([foreign])
    const next = await worker.request('devdeck.watch', { workspaceId, cursor: first.cursor }, caller)
    if (next.mode !== 'stream' || next.snapshot?.kind !== 'local') assert.fail('expected next scoped stream snapshot')
    assert.deepEqual(next.snapshot.stacks, [])
    assert.equal(starts, 1)
    assert.equal(lists, 1)

    const replacement = await worker.request('devdeck.watch', { workspaceId }, caller)
    assert.equal(replacement.mode, 'stream')
    assert.equal(stops, 1)
    await assert.rejects(worker.request('devdeck.watch', { workspaceId, cursor: next.cursor }, caller), /disconnected/)
  } finally {
    await worker.deactivate()
  }
  assert.equal(stops, 2)
}))

const realStream = process.env.DEVDECK_ORCA_TEST_STREAM
test('consumes the real stream against an isolated allow list and reaps it', { skip: !realStream, timeout: 10_000 }, (t) => fixture(async (dir) => {
  if (!realStream) assert.fail('missing fixture binary')
  const root = join(dir, 'shop')
  const foreign = join(dir, 'other')
  const config = join(dir, 'config.toml')
  const allowed = join(dir, 'allowed')
  const pidFile = join(dir, 'stream.pid')
  const wrapper = join(dir, 'devdeck')
  await mkdir(root)
  await mkdir(foreign)
  await writeFile(config, '')
  const fixtureEnv = [
    `DEVDECK_CONFIG=${config}`, `DEVDECK_RUNTIME_DIRS=${join(dir, 'runtime')}`, `DEVENV_HOME=${dir}`,
    'DEVDECK_WORKTREES=0', 'DEVDECK_AVAILABLE=1',
  ]
  await writeFile(wrapper, `#!/bin/sh
unset DEVDECK_PIN
printf '%s\\n' "$$" > ${terminalCommand([pidFile])}
exec ${terminalCommand(['/usr/bin/env', ...fixtureEnv, realStream])} "$@"
`, { mode: 0o700 })
  const worker = await mountWorker(makeWorker(() => connect(wrapper)), { host: hostFor(root, 'local', 'folder') })
  const abort = () => { void worker.deactivate() }
  t.signal.addEventListener('abort', abort, { once: true })
  let pid: number
  try {
    const first = await worker.request('devdeck.watch', { workspaceId }, caller)
    if (first.mode !== 'stream' || first.snapshot?.kind !== 'local') assert.fail('expected initial snapshot')
    assert.deepEqual(first.snapshot.stacks, [])
    pid = Number(await readFile(pidFile, 'utf8'))
    await writeFile(allowed, `${root}\n${foreign}\n`)
    const next = await worker.request('devdeck.watch', { workspaceId, cursor: first.cursor }, caller)
    if (next.mode !== 'stream' || next.snapshot?.kind !== 'local') assert.fail('expected scoped update from same stream')
    assert.deepEqual(next.snapshot.stacks.map(({ root, live }) => ({ root, live })), [{ root, live: false }])
    assert.equal(Number(await readFile(pidFile, 'utf8')), pid)
  } finally {
    t.signal.removeEventListener('abort', abort)
    await worker.deactivate()
  }
  assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' })
}))
