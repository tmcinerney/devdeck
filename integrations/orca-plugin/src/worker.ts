import { randomUUID } from 'node:crypto'
import { EventEmitter, once } from 'node:events'
import { realpath } from 'node:fs/promises'
import { isAbsolute, relative, sep } from 'node:path'
import type { OrcaWorkerApi } from 'orca/worker'
import { connect, terminalCommand, type Client, type CliStack } from './cli'
import { actionArgs, matches, type Action, type Snapshot, type StackState, type WatchResult } from './protocol'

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

type Frame = { revision: number; stacks: CliStack[] }

class StackWatch {
  readonly id = randomUUID()
  readonly done: Promise<void>
  readonly controller = new AbortController()
  private readonly changes = new EventEmitter()
  private frame: Frame = { revision: 0, stacks: [] }
  private ended?: { legacy: Client } | { error: unknown }
  lease?: NodeJS.Timeout

  constructor(readonly workspaceId: string, readonly workspace: Extract<Workspace, { kind: 'local' }>,
    launch: (receive: (stacks: CliStack[]) => void, signal: AbortSignal) => Promise<Client>) {
    this.done = launch((stacks) => {
      this.frame = { revision: this.frame.revision + 1, stacks }
      this.changes.emit('update')
    }, this.controller.signal).then(
      (legacy) => { this.ended = { legacy }; this.changes.emit('update') },
      (error: unknown) => { this.ended = { error }; this.changes.emit('update') },
    )
  }

  async next(after: number) {
    const { signal } = this.controller
    if (!this.ended && this.frame.revision === after) {
      // Stay below Orca's request timeout without expecting heartbeats from devdeck.
      const timeout = AbortSignal.timeout(20_000)
      try {
        await once(this.changes, 'update', { signal: AbortSignal.any([signal, timeout]) })
      } catch (error) {
        if (!timeout.aborted) throw error
      }
    }
    signal.throwIfAborted()
    const ended = this.ended
    if (ended) {
      if ('error' in ended) throw ended.error
      return ended
    }
    return this.frame.revision !== after ? this.frame : null
  }

  stop() {
    clearTimeout(this.lease)
    this.controller.abort()
  }
}

export function makeWorker(openClient: (configured: unknown) => Promise<Client>) {
  const watches = new Map<string, StackWatch>()
  const running = new Set<StackWatch>()

  function stop(panelId: string, watch: StackWatch) {
    watch.stop()
    void watch.done.then(() => {
      if (watches.get(panelId) === watch) watches.delete(panelId)
    })
  }

  function activate(orca: OrcaWorkerApi): void {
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

    async function snapshot(workspaceId: string, workspace: Extract<Workspace, { kind: 'local' }>,
      rows: CliStack[], signal: AbortSignal): Promise<Snapshot> {
      const stacks = await scopedStacks(rows, workspace.path, workspace.worktree)
      await assertFocused(workspaceId, signal)
      return { kind: 'local', workspace: workspace.name, stacks }
    }

    orca.panels.handle('devdeck.snapshot', async ({ workspaceId }, { signal }): Promise<Snapshot> => {
      const workspace = await localWorkspace(workspaceId, signal)
      if (workspace.kind === 'unavailable') return workspace
      const client = await openClient(await orca.settings.get('devdeckPath'))
      return snapshot(workspaceId, workspace, await client.list(signal), signal)
    })

    orca.panels.handle('devdeck.watch', async ({ workspaceId, cursor }, { signal, panel }): Promise<WatchResult> => {
      if (panel.surface !== 'panel' || panel.contributionId !== PANEL) throw new Error('Open the Devdeck panel to watch stacks.')
      let watch = watches.get(panel.id)
      if (!cursor) {
        const workspace = await localWorkspace(workspaceId, signal)
        if (workspace.kind === 'unavailable') return { mode: 'unavailable', snapshot: workspace }
        signal.throwIfAborted()
        const previous = watches.get(panel.id)
        if (previous) stop(panel.id, previous)
        watch = new StackWatch(workspaceId, workspace, async (receive, lifetime) => {
          await previous?.done
          lifetime.throwIfAborted()
          const client = await openClient(await orca.settings.get('devdeckPath'))
          await client.stream(receive, lifetime)
          return client
        })
        const started = watch
        running.add(started)
        void started.done.then(() => running.delete(started))
        watches.set(panel.id, started)
      }
      if (!watch || watch.workspaceId !== workspaceId || (cursor && watch.id !== cursor.id)) {
        throw new Error('Devdeck stream disconnected. Refresh stacks to reconnect.')
      }
      const current = watch
      const cancel = () => stop(panel.id, current)
      clearTimeout(current.lease)
      signal.addEventListener('abort', cancel, { once: true })
      try {
        signal.throwIfAborted()
        const frame = await current.next(cursor?.revision ?? 0)
        if (frame && 'legacy' in frame) {
          const rows = await frame.legacy.list(signal)
          const data = await snapshot(workspaceId, current.workspace, rows, signal)
          cancel()
          return { mode: 'legacy', snapshot: data }
        }
        const data = frame ? await snapshot(workspaceId, current.workspace, frame.stacks, signal) : null
        current.controller.signal.throwIfAborted()
        return { mode: 'stream', cursor: { id: current.id, revision: frame?.revision ?? cursor?.revision ?? 0 }, snapshot: data }
      } catch (error) {
        cancel()
        throw error
      } finally {
        signal.removeEventListener('abort', cancel)
        if (!current.controller.signal.aborted) {
          // The panel normally reattaches immediately. Reap a feed if it closes
          // in the gap between requests, when there is no request to cancel.
          current.lease = setTimeout(cancel, 5_000)
          current.lease.unref()
        }
      }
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

  async function deactivate() {
    for (const [panelId, watch] of watches) stop(panelId, watch)
    await Promise.all([...running].map((watch) => watch.done))
  }

  return { default: activate, deactivate }
}

const worker = makeWorker(connect)
export default worker.default
export const deactivate = worker.deactivate
