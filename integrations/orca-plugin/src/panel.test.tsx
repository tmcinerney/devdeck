import { test } from 'node:test'
import { afterEach, assert, hostError, mockHost, mount, type MockRequests, type TestPanel } from 'orca/testing'
import * as panelModule from './panel'
import { backend, context, frontend, workspaceId } from './fixtures'
import type { Snapshot, WatchResult } from './protocol'

let panel: TestPanel | undefined
afterEach(() => panel?.unmount())

const snapshot = { kind: 'local', workspace: 'shop-login', stacks: [backend, frontend] } satisfies Snapshot
const sibling = { ...context, workspaceId: 'other', displayName: 'shop-login-v2' }

function mountPanel(requests: MockRequests, visible = true) {
  const fallback = requests['devdeck.snapshot']
  return mount(panelModule, { visible, host: mockHost({
    capabilities: ['workspace:read', 'settings:own'],
    results: { 'workspace.readContext': context },
    requests: {
      'devdeck.watch': async (input) => {
        const data = typeof fallback === 'function' ? await fallback(input) : fallback
        if (!data) assert.fail('no legacy fixture')
        return { mode: data.kind === 'local' ? 'legacy' : 'unavailable', snapshot: data }
      },
      ...requests,
    },
  }) })
}

test('shows stack and process state in words, and requires confirmation for shutdown', async () => {
  const actions: unknown[] = []
  panel = await mountPanel({
    'devdeck.snapshot': snapshot,
    'devdeck.action': (input) => { actions.push(input); return { message: 'Stack shut down.' } },
  })
  assert.deepEqual(panel.findAll({ type: 'Card' }).map((card) => card.props.title), ['shop-login/api', 'shop-login/web'])
  for (const text of ['1/2 ready', 'gave up', 'stopped']) {
    assert.ok(panel.find({ text }), text)
  }
  await panel.press({ text: 'Shut down' })
  assert.deepEqual(actions, [])
  assert.ok(panel.find({ text: /shop-login\/api ·/ }))
  await panel.press({ text: 'Cancel' })
  assert.deepEqual(actions, [])
  await panel.press({ text: 'Shut down' })
  await panel.press({ text: 'Confirm' })
  const { root, pid, runtime } = backend
  assert.deepEqual(actions, [{ workspaceId, action: { kind: 'down', target: { root, pid, runtime } } }])
  assert.ok(panel.find({ text: 'Stack shut down.' }))
  assert.deepEqual(panel.errors, [])
  assert.deepEqual(panel.warnings, [])
})

test('discards a pending confirmation when the workspace changes', async () => {
  panel = await mountPanel({
    'devdeck.snapshot': ({ workspaceId: id }) => id === workspaceId ? snapshot
      : { kind: 'local', workspace: sibling.displayName, stacks: [] },
    'devdeck.action': () => assert.fail('Changing workspace must not dispatch a confirmation'),
  })
  await panel.press({ text: 'Restart all' })
  await panel.emit('workspace.changed', { context: sibling })
  assert.equal(panel.find({ text: 'Confirm' }), null)
  assert.deepEqual(panel.findAll({ type: 'Card' }), [])
  assert.ok(panel.find({ text: sibling.displayName }))
  assert.equal(panel.find({ type: 'EmptyState' })?.props.title, 'No matching stacks')
  assert.deepEqual(panel.errors, [])
})

test('ignores an old snapshot when it arrives after a worktree switch', { timeout: 2000 }, async () => {
  const response = Promise.withResolvers<Snapshot>()
  const requestedOld = Promise.withResolvers<void>()
  const requestedNew = Promise.withResolvers<void>()
  let wait = false
  panel = await mountPanel({
    'devdeck.snapshot': ({ workspaceId: id }) => {
      if (id !== workspaceId) {
        requestedNew.resolve()
        return { kind: 'local', workspace: sibling.displayName, stacks: [] }
      }
      if (!wait) return snapshot
      requestedOld.resolve()
      return response.promise
    },
  })
  wait = true
  const old = panel.press({ label: 'Refresh stacks' })
  await requestedOld.promise
  const switched = panel.emit('workspace.changed', { context: sibling })
  await requestedNew.promise
  response.resolve(snapshot)
  await Promise.all([old, switched])
  assert.deepEqual(panel.findAll({ type: 'Card' }), [])
  assert.ok(panel.find({ text: sibling.displayName }))
})

test('stopped, failed and never-started processes display ports but cannot open them', async () => {
  const phases = ['ready', 'stopped', 'gave_up', 'not_started', 'exited']
  panel = await mountPanel({
    'devdeck.snapshot': { ...snapshot, stacks: [{
      ...backend, processes: phases.map((phase, i) => ({
        name: phase, phase, restart_count: 0, ports: [{ name: 'http', port: 8800 + i }],
      })),
    }] },
  })
  const ports = panel.findAll({ role: 'button', text: /88[0-9][0-9]/ })
  assert.deepEqual(ports.map((port) => port.props.disabled), [false, true, true, true, true])
  await panel.press({ role: 'button', text: /8800/ })
  assert.equal(panel.host.callsOf('shell.openExternal').length, 1)
})

test('hung recovery names the identity and task execution confirms the selected name', async () => {
  const actions: unknown[] = []
  panel = await mountPanel({
    'devdeck.snapshot': { ...snapshot, stacks: [{ ...backend, unresponsive: true, state: 'hung', pinned: true, processes: [] }, frontend] },
    'devdeck.action': (input) => { actions.push(input); return { message: 'Requested.' } },
  })
  await panel.press({ text: 'Terminate manager' })
  assert.ok(panel.find({ text: /SIGTERM to manager PID 42/ }))
  assert.ok(panel.find({ text: /depend on this pinned stack/ }))
  await panel.press({ text: 'Cancel' })
  assert.deepEqual(actions, [])
  await panel.press({ text: 'Terminate manager' })
  await panel.press({ text: 'Confirm' })
  await panel.press({ text: 'Run task…' })
  await panel.type({ label: 'Task name' }, 'app:build')
  await panel.press({ text: 'Run task' })
  assert.equal(actions.length, 1)
  await panel.press({ text: 'Confirm' })
  assert.deepEqual(actions, [
    { workspaceId, action: { kind: 'terminate', target: { root: backend.root, runtime: backend.runtime, pid: backend.pid } } },
    { workspaceId, action: { kind: 'run', name: 'app:build', target: { root: frontend.root, runtime: null, pid: null } } },
  ])
  assert.deepEqual(panel.errors, [])
})

test('an unavailable workspace has no command controls', async () => {
  panel = await mountPanel({ 'devdeck.snapshot': { kind: 'unavailable', message: 'Local workspaces only.' } })
  assert.equal(panel.find({ type: 'EmptyState' })?.props.description, 'Local workspaces only.')
  assert.equal(panel.find({ text: 'Dashboard' }), null)
  assert.equal(panel.find({ text: 'Start stack' }), null)
  assert.deepEqual(panel.refusals, [])
})

test('a broken feed clears its cards and Refresh starts a new feed', async () => {
  let reconnect = false
  panel = await mountPanel({
    'devdeck.watch': ({ cursor }) => {
      if (reconnect && !cursor) return { mode: 'legacy', snapshot: { ...snapshot, stacks: [frontend] } }
      if (!cursor) return { mode: 'stream', cursor: { id: 'fixture', revision: 1 }, snapshot }
      throw hostError('action_failed', 'Devdeck stream closed.')
    },
  })
  await panel.settled()
  assert.equal(panel.find({ type: 'Callout' })?.props.title, 'Could not load stacks')
  assert.deepEqual(panel.findAll({ type: 'Card' }), [])
  reconnect = true
  await panel.press({ label: 'Refresh stacks' })
  assert.equal(panel.find({ type: 'Callout' }), null)
  assert.deepEqual(panel.findAll({ type: 'Card' }).map((card) => card.props.title), ['shop-login/web'])
})

test('legacy refresh removes a stale confirmation when the manager changes', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'] })
  let data: Snapshot = snapshot
  panel = await mountPanel({ 'devdeck.snapshot': () => data })
  await panel.press({ text: 'Shut down' })
  assert.ok(panel.find({ text: 'Confirm' }))
  data = { ...snapshot, stacks: [{ ...backend, pid: 43 }, frontend] }
  t.mock.timers.tick(5000)
  await panel.settled()
  assert.equal(panel.find({ text: 'Confirm' }), null)
})

test('starts only while visible and ignores a late feed update from before hiding', { timeout: 3000 }, async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] })
  const tail = Promise.withResolvers<WatchResult>()
  const pending = Promise.withResolvers<void>()
  let starts = 0
  panel = await mountPanel({
    'devdeck.watch': ({ cursor }) => {
      if (cursor) {
        if (cursor.revision !== 1) assert.fail('a hidden panel must not continue its old feed')
        pending.resolve()
        return tail.promise
      }
      starts++
      return starts === 1
        ? { mode: 'stream', cursor: { id: 'first', revision: 1 }, snapshot }
        : { mode: 'unavailable', snapshot: { kind: 'unavailable', message: 'Current workspace only.' } }
    },
  }, false)
  try {
    assert.equal(starts, 0)
    await panel.setVisible(true)
    t.mock.timers.tick(250)
    await pending.promise
    const hidden = panel.setVisible(false)
    t.mock.timers.tick(250)
    tail.resolve({ mode: 'stream', cursor: { id: 'first', revision: 2 }, snapshot })
    await hidden
    assert.equal(starts, 1)
    assert.deepEqual(panel.findAll({ type: 'Card' }), [])
    await panel.setVisible(true)
    t.mock.timers.tick(250)
    await panel.settled()
    assert.equal(starts, 2)
    assert.equal(panel.find({ type: 'EmptyState' })?.props.description, 'Current workspace only.')
  } finally {
    tail.resolve({ mode: 'unavailable', snapshot: { kind: 'unavailable', message: 'Test finished.' } })
  }
})
