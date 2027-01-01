import { mkdir, mkdtemp, realpath, rm, symlink } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { assert, mockHost, mountWorker, test } from 'orca/testing'
import { backend, context, workspaceId } from './fixtures'
import { makeWorker } from './worker'
import { terminalCommand, type CliStack } from './cli'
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
  const worker = await mountWorker({ default: makeWorker(async () => ({
    executable: '/fixture/devdeck', list: async () => stacks, run: async () => assert.fail('not an action'),
  })) }, { host })
  try {
    const state = await worker.request('devdeck.snapshot', { workspaceId }, caller)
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
  const worker = await mountWorker({ default: makeWorker(async () => ({
    executable: '/fixture/devdeck',
    list: async () => [sample(owned, parent, '/runtime/api'), nestedStack, sample(standalone, null, null)],
    run: async () => assert.fail('nested worktree must not dispatch'),
  })) }, { host })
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
  const worker = await mountWorker({ default: makeWorker(async () => assert.fail('not a local worktree')) }, { host })
  try {
    const result = await worker.request('devdeck.snapshot', { workspaceId }, caller)
    assert.equal(result.kind, 'unavailable')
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
  const worker = await mountWorker({ default: makeWorker(async () => ({
    executable, list: async () => [stack], run: async (args) => { commands.push(args); return 'Done' },
  })) }, { host })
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
  const worker = await mountWorker({ default: makeWorker(async () => ({
    executable: '/fixture/devdeck',
    list: async () => {
      host.respond('workspace.readContext', { ...context, workspaceId: 'another-worktree' })
      return [stack]
    },
    run: async () => assert.fail('stale workspace must not run a command'),
  })) }, { host })
  try {
    await assert.rejects(worker.request('devdeck.action', {
      workspaceId, action: { kind: 'down', target: { root, runtime, pid: 42 } },
    }, caller), /worktree changed/)
  } finally {
    await worker.deactivate()
  }
}))
