import { test } from 'node:test'
import { afterEach, assert, mockHost, mount, type TestPanel } from 'orca/testing'
import * as panelModule from './panel'
import { backend, context, frontend, workspaceId } from './fixtures'
import type { Snapshot } from './protocol'

let panel: TestPanel | undefined
afterEach(() => panel?.unmount())

const snapshot = { kind: 'local', workspace: 'shop-login', stacks: [backend, frontend] } satisfies Snapshot
const sibling = { ...context, workspaceId: 'other', displayName: 'shop-login-v2' }

function mountPanel(requests: NonNullable<Parameters<typeof mockHost>[0]>['requests']) {
  return mount(panelModule, { host: mockHost({
    capabilities: ['workspace:read'], results: { 'workspace.readContext': context }, requests,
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
