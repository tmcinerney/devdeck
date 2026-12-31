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

test('an unavailable workspace has no command controls', async () => {
  panel = await mountPanel({ 'devdeck.snapshot': { kind: 'unavailable', message: 'Local workspaces only.' } })
  assert.equal(panel.find({ type: 'EmptyState' })?.props.description, 'Local workspaces only.')
  assert.equal(panel.find({ text: 'Dashboard' }), null)
  assert.equal(panel.find({ text: 'Start stack' }), null)
  assert.deepEqual(panel.refusals, [])
})
