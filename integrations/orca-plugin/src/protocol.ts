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

export type StackAction = 'up' | 'down' | 'start' | 'stop' | 'restart' | 'restart-all' | 'logs' | 'attach'

export type Action = { kind: 'dashboard' } | { kind: StackAction; target: Target; process?: string }

export const reachable = (stack: StackState) => stack.live && !stack.unresponsive && stack.runtime !== null
export const isOff = (phase: string) => ['stopped', 'not_started', 'exited', 'gave_up'].includes(phase)

// Use the concrete folder and manager identity, never the display ID or a partial name.
export function matches(stack: Target, target: Target): boolean {
  return stack.root === target.root && stack.runtime === target.runtime && stack.pid === target.pid
}

export function actionArgs(action: Exclude<Action, { kind: 'dashboard' }>, stack: StackState): string[] {
  const process = stack.processes.find((entry) => entry.name === action.process)
  if (action.kind === 'up' && !stack.live) return ['up', `--stack=${stack.root}`]
  if (stack.runtime !== null && reachable(stack)) {
    const runtime = `--stack=${stack.runtime}`
    switch (action.kind) {
      case 'down':
        if (stack.profile === null) return ['down', runtime]
        break
      case 'attach':
        if (stack.profile === null) return ['attach', '--', stack.runtime]
        break
      case 'logs':
        if (action.process === undefined) return ['logs', runtime, '--follow']
        if (process) return ['logs', runtime, '--follow', '--', process.name]
        break
      case 'restart-all':
        if (stack.processes.some((p) => p.phase !== 'not_started')) return ['restart', runtime, '--all']
        break
      case 'start':
        if (process && isOff(process.phase)) return ['start', runtime, '--', process.name]
        break
      case 'stop':
        if (process && !isOff(process.phase)) return ['stop', runtime, '--', process.name]
        break
      case 'restart':
        if (process && process.phase !== 'not_started') return ['restart', runtime, '--', process.name]
        break
    }
  }
  throw new Error('That action is no longer available. Refresh and try again.')
}

declare module 'orca' {
  interface PluginRequests {
    'devdeck.snapshot': { input: { workspaceId: string }; output: Snapshot }
    'devdeck.action': { input: { workspaceId: string; action: Action }; output: { message: string } }
  }
}
