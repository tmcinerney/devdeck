import type { StackState } from './protocol'

export const workspaceId = 'workspace-shop'
export const context = { workspaceId, branch: 'feature', displayName: 'shop-login', terminals: [] }
export const backend: StackState = {
  id: 'shop-login/api', root: '/example/shop-login/api', folder: 'api',
  runtime: '/example/runtime/devenv-demo', pid: 42, state: '1/2 ready', live: true,
  unresponsive: false, pinned: false, profile: null, error: null,
  processes: [
    { name: 'api', phase: 'ready', restart_count: 0, ports: [{ name: 'http', port: 8080 }] },
    { name: 'worker', phase: 'gave_up', restart_count: 4, ports: [] },
  ],
}

export const frontend: StackState = {
  ...backend, id: 'shop-login/web', root: '/example/shop-login/web', folder: 'web',
  runtime: null, pid: null, state: 'stopped', live: false, processes: [],
}
