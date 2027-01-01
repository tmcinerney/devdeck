export type Process = {
  name: string
  phase: string
  restart_count: number
  ports: { name: string; port: number }[]
}

export type Target = { root: string; runtime: string | null; pid: number | null }

export type StackState = Target & {
  id: string
  folder: string
  state: string
  live: boolean
  unresponsive: boolean
  pinned: boolean
  profile: string | null
  processes: Process[]
  error: string | null
}

export type Snapshot =
  | { kind: 'local'; workspace: string; stacks: StackState[] }
  | { kind: 'unavailable'; message: string }

export type Cursor = { id: string; revision: number }

export type WatchResult =
  | { mode: 'stream'; cursor: Cursor; snapshot: Snapshot | null }
  | { mode: 'legacy' | 'unavailable'; snapshot: Snapshot }

export type StackAction = 'up' | 'down' | 'terminate' | 'start' | 'stop' | 'restart' | 'restart-all'
  | 'logs' | 'attach' | 'wait' | 'tasks' | 'run'

export type Action = { kind: 'dashboard' } | { kind: StackAction; target: Target; name?: string }

export const reachable = (stack: StackState) => stack.live && !stack.unresponsive && stack.runtime !== null && stack.pid !== null
export const isOff = (phase: string) => ['stopped', 'not_started', 'exited', 'gave_up'].includes(phase)

// Use the concrete folder and manager identity, never the display ID or a partial name.
export function matches(stack: Target, target: Target): boolean {
  return stack.root === target.root && stack.runtime === target.runtime && stack.pid === target.pid
}

export function actionArgs(action: Exclude<Action, { kind: 'dashboard' }>, stack: StackState): string[] {
  const process = stack.processes.find((entry) => entry.name === action.name)
  const exact = ['stack-action', action.kind, `--root=${stack.root}`]
  const manager = stack.live && stack.runtime !== null && stack.pid !== null
  if (manager) exact.push(`--runtime=${stack.runtime}`, `--pid=${stack.pid}`)
  if (action.kind === 'up' && !stack.live) return exact
  if (action.kind === 'terminate' && manager && stack.unresponsive) return exact
  if (!stack.live || reachable(stack)) {
    if (action.kind === 'tasks') return exact
    if (action.kind === 'run' && action.name && !action.name.startsWith('-')) return [...exact, '--', action.name]
  }
  if (stack.runtime !== null && reachable(stack)) {
    const runtime = `--stack=${stack.runtime}`
    switch (action.kind) {
      case 'down':
      case 'wait':
        return exact
      case 'attach':
        if (stack.profile === null) return ['attach', '--', stack.runtime]
        break
      case 'logs':
        if (action.name === undefined) return ['logs', runtime, '--follow']
        if (process) return ['logs', runtime, '--follow', '--', process.name]
        break
      case 'restart-all':
        if (stack.processes.some((p) => p.phase !== 'not_started')) return exact
        break
      case 'start':
        if (process && isOff(process.phase)) return [...exact, '--', process.name]
        break
      case 'stop':
        if (process && !isOff(process.phase)) return [...exact, '--', process.name]
        break
      case 'restart':
        if (process && process.phase !== 'not_started') return [...exact, '--', process.name]
        break
    }
  }
  throw new Error('That action is no longer available. Refresh and try again.')
}

declare module 'orca' {
  interface PluginRequests {
    'devdeck.watch': { input: { workspaceId: string; cursor?: Cursor }; output: WatchResult }
    'devdeck.snapshot': { input: { workspaceId: string }; output: Snapshot }
    'devdeck.action': { input: { workspaceId: string; action: Action }; output: { message: string } }
  }
}
