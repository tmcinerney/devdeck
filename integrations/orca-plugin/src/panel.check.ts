import { defineCheck } from 'orca/testing'
import { backend, context, frontend } from './fixtures'
import type { Snapshot, WatchResult } from './protocol'

function fixture(snapshot: Snapshot, theme: 'light' | 'dark' = 'dark') {
  const first = { mode: snapshot.kind === 'local' ? 'legacy' : 'unavailable', snapshot } satisfies WatchResult
  return { results: { 'workspace.readContext': context }, requests: { 'devdeck.watch': first }, theme }
}

export default defineCheck({
  'workspace-dark': fixture({ kind: 'local', workspace: 'shop-login', stacks: [backend, frontend] }),
  'workspace-light': fixture({ kind: 'local', workspace: 'shop-login', stacks: [backend, frontend] }, 'light'),
  stopped: fixture({ kind: 'local', workspace: 'shop-login', stacks: [frontend] }),
  hung: fixture({ kind: 'local', workspace: 'shop-login', stacks: [{
    ...backend, state: 'hung', unresponsive: true, processes: [], error: 'The manager’s socket did not answer.',
  }] }),
  empty: fixture({ kind: 'local', workspace: 'shop-login', stacks: [] }),
  remote: fixture({ kind: 'unavailable', message: 'Devdeck only shows stacks for local workspaces.' }),
})
