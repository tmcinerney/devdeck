import { realpath } from 'node:fs/promises'
import { isAbsolute, relative, sep } from 'node:path'
import type { OrcaWorkerApi } from 'orca/worker'
import { connect, terminalCommand, type Client, type CliStack } from './cli'
import { actionArgs, matches, type Action, type Snapshot, type StackState } from './protocol'

const PANEL = 'stacks'
const TERMINAL_TITLES: Partial<Record<Action['kind'], string>> = {
  dashboard: 'Devdeck', attach: 'Devdeck', logs: 'Devdeck logs',
  wait: 'Devdeck wait', tasks: 'Devdeck tasks', run: 'Devdeck task',
}

type Workspace = { kind: 'local'; path: string; name: string; worktree: boolean }
  | Extract<Snapshot, { kind: 'unavailable' }>

async function canonical(path: string): Promise<string | null> {
  if (!isAbsolute(path)) return null
  return realpath(path).catch(() => null)
}

async function scopedStacks(stacks: CliStack[], workspace: string, worktree: boolean): Promise<StackState[]> {
  const result: StackState[] = []
  for (const stack of stacks) {
    if (stack.orphan) continue
    const root = await canonical(stack.root)
    if (!root) continue
    const folder = relative(workspace, root)
    if (folder === '..' || folder.startsWith(`..${sep}`) || isAbsolute(folder)) continue
    if (stack.worktree !== null) {
      const gitRoot = await canonical(stack.worktree)
      if (!gitRoot) continue
      const intoWorkspace = relative(gitRoot, workspace)
      // A plain Orca folder may sit inside a checkout, but it does not own a
      // different checkout nested under it (including a linked Git worktree).
      if (worktree ? gitRoot !== workspace
        : intoWorkspace === '..' || intoWorkspace.startsWith(`..${sep}`) || isAbsolute(intoWorkspace)) continue
    }
    const { id, pid, state, live, unresponsive, pinned, profile, processes, error } = stack
    result.push({ id, root, folder, runtime: live ? stack.runtime : null, pid, state, live, unresponsive, pinned, profile, processes, error })
  }
  return result.sort((a, b) => a.folder.localeCompare(b.folder) || a.id.localeCompare(b.id))
}

export function makeWorker(openClient: (configured: unknown) => Promise<Client>) {
  return function activate(orca: OrcaWorkerApi): void {
    let actionInFlight = false

    async function assertFocused(id: string, signal: AbortSignal) {
      const context = await orca.host.call('workspace.readContext', {}, { signal })
      if (context?.workspaceId !== id) throw new Error('The active worktree changed. Try again in its Devdeck panel.')
      signal.throwIfAborted()
    }

    async function localWorkspace(id: string, signal: AbortSignal): Promise<Workspace> {
      await assertFocused(id, signal)
      const { workspaces } = await orca.host.call('workspace.list', {}, { signal })
      const rows = workspaces.filter((row) => row.id === id)
      if (rows.length !== 1) return { kind: 'unavailable', message: 'Orca could not identify the active workspace on this host.' }
      const [row] = rows
      if (row.hostId !== 'local' && !(row.hostId === null && row.kind === 'folder')) {
        return { kind: 'unavailable', message: 'Devdeck only shows stacks for local workspaces.' }
      }
      const path = await canonical(row.path)
      if (!path) return { kind: 'unavailable', message: 'The active workspace folder is unavailable.' }
      return { kind: 'local', path, name: row.name, worktree: row.kind === 'worktree' }
    }

    orca.panels.handle('devdeck.snapshot', async ({ workspaceId }, { signal }): Promise<Snapshot> => {
      const workspace = await localWorkspace(workspaceId, signal)
      if (workspace.kind === 'unavailable') return workspace
      const client = await openClient(await orca.settings.get('devdeckPath'))
      const stacks = await scopedStacks(await client.list(signal), workspace.path, workspace.worktree)
      await assertFocused(workspaceId, signal)
      return { kind: 'local', workspace: workspace.name, stacks }
    })

    orca.panels.handle('devdeck.action', async ({ workspaceId, action }, { signal, panel }) => {
      if (panel.surface !== 'panel' || panel.contributionId !== PANEL) throw new Error('Open the Devdeck panel to run actions.')
      if (actionInFlight) throw new Error('Another Devdeck action is still running.')
      actionInFlight = true
      try {
        const workspace = await localWorkspace(workspaceId, signal)
        if (workspace.kind === 'unavailable') throw new Error(workspace.message)
        const client = await openClient(await orca.settings.get('devdeckPath'))
        let args = ['ui']
        if (action.kind !== 'dashboard') {
          const snapshot = await client.list(signal)
          const allowed = await scopedStacks(snapshot, workspace.path, workspace.worktree)
          const stack = allowed.find((entry) => matches(entry, action.target))
          if (!stack) throw new Error('That stack changed or no longer belongs to this worktree. Refresh and try again.')
          args = actionArgs(action, stack)
        }
        // Recheck after discovery; a worktree change during confirmation or discovery
        // must not dispatch a command. Already dispatched commands keep their target.
        await assertFocused(workspaceId, signal)
        const title = TERMINAL_TITLES[action.kind]
        if (title) {
          await orca.host.call('terminal.create', {
            workspaceId,
            title,
            command: terminalCommand([client.executable, ...args]),
          })
          return { message: 'Opened a terminal in this workspace.' }
        }
        // Allow shy of the Orca request deadline. Do not cancel a dispatched mutation
        // just because its panel closed; the CLI reports a timeout as outcome unknown.
        const out = await client.run(args, 110_000)
        return { message: out.trim().slice(-1200) || 'Devdeck action completed.' }
      } finally {
        actionInFlight = false
      }
    })
  }
}

export default makeWorker(connect)
