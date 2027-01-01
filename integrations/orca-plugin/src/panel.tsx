import {
  atom, Badge, Box, Button, Callout, Card, EmptyState, Heading, host, IconButton,
  Input, on, plugin, read, Row, set, shell, Spinner, Stack, Text, type PanelContext,
} from 'orca'
import { isOff, matches, reachable, type Action, type Process, type Snapshot, type StackAction, type StackState } from './protocol'

type Notice = { text: string; error: boolean }
type Confirmation = { action: Action; label: string; stack: StackState; name?: string }
type Scope = { id: string; refresh?: AbortController; action?: AbortController }

const snapshot = atom<Snapshot | null>(null)
const active = atom<Scope | null>(null)
const notice = atom<Notice | null>(null)
const loadError = atom<string | null>(null)
const confirmation = atom<Confirmation | null>(null)
const taskDraft = atom<{ stack: StackState; value: string } | null>(null)
const busy = atom(false)

async function refresh(scope: Scope) {
  if (read(active) !== scope || scope.refresh || scope.action) return
  const controller = new AbortController()
  scope.refresh = controller
  try {
    const data = await plugin.request('devdeck.snapshot', { workspaceId: scope.id }, { signal: controller.signal })
    if (read(active) !== scope || controller.signal.aborted) return
    set(snapshot, data)
    set(loadError, null)
  } catch (error) {
    if (read(active) !== scope || controller.signal.aborted) return
    set(snapshot, null)
    set(confirmation, null)
    set(taskDraft, null)
    set(loadError, error instanceof Error ? error.message : String(error))
  } finally {
    if (scope.refresh === controller) scope.refresh = undefined
  }
}

export function setup(ctx: PanelContext) {
  let eventSeen = false
  function select(id?: string) {
    if (ctx.signal.aborted) return
    const previous = read(active)
    if (previous?.id === id) return
    previous?.refresh?.abort()
    previous?.action?.abort()
    const scope = id ? { id } : null
    set(active, scope)
    set(snapshot, null)
    set(confirmation, null)
    set(taskDraft, null)
    set(loadError, null)
    set(notice, null)
    set(busy, false)
    if (scope) void refresh(scope)
  }

  ctx.subscriptions.push(on('workspace.changed', ({ context }) => {
    eventSeen = true
    select(context?.workspaceId)
  }))
  void host.call('workspace.readContext', {}, { signal: ctx.signal }).then(
    (context) => { if (!eventSeen) select(context?.workspaceId) },
    (error: Error) => { if (!eventSeen && !ctx.signal.aborted) set(loadError, error.message) },
  )
  const timer = setInterval(() => {
    const scope = read(active)
    if (scope && read(ctx.visible)) void refresh(scope)
  }, 5000)
  return () => {
    clearInterval(timer)
    const scope = read(active)
    scope?.refresh?.abort()
    scope?.action?.abort()
  }
}

async function run(scope: Scope, action: Action) {
  if (read(active) !== scope || read(snapshot)?.kind !== 'local' || scope.action) return
  scope.refresh?.abort()
  scope.refresh = undefined
  const controller = new AbortController()
  scope.action = controller
  set(confirmation, null)
  set(notice, null)
  set(busy, true)
  try {
    const result = await plugin.request('devdeck.action', { workspaceId: scope.id, action }, {
      signal: controller.signal, timeoutMs: 120_000,
    })
    if (read(active) === scope && !controller.signal.aborted) set(notice, { text: result.message, error: false })
  } catch (error) {
    if (read(active) === scope && !controller.signal.aborted) {
      set(notice, { text: error instanceof Error ? error.message : String(error), error: true })
    }
  } finally {
    scope.action = undefined
    if (read(active) === scope && !controller.signal.aborted) {
      set(busy, false)
      void refresh(scope)
    }
  }
}

function selectAction(scope: Scope, stack: StackState, kind: StackAction, label: string, name?: string) {
  if (read(active) !== scope || scope.action || read(confirmation) || read(snapshot)?.kind !== 'local') return
  const { root, runtime, pid } = stack
  const action = { kind, target: { root, runtime, pid }, ...(name === undefined ? {} : { name }) }
  if (kind === 'attach' || kind === 'logs' || kind === 'wait' || kind === 'tasks') return run(scope, action)
  set(confirmation, { action, label, stack, name })
}

function actionButton(scope: Scope, stack: StackState, kind: StackAction, label: string, name?: string) {
  return <Button size="xs" variant="outline" disabled={read(busy) || read(confirmation) !== null}
    tooltip={`${label} ${name ?? stack.id}`} onPress={() => selectAction(scope, stack, kind, label, name)}>{label}</Button>
}

function processRow(scope: Scope, stack: StackState, process: Process) {
  const { name, phase, ports, restart_count } = process
  const tone = phase === 'ready' ? 'success' : phase === 'gave_up' ? 'danger'
    : phase === 'not_started' || phase === 'stopped' ? 'neutral' : 'warning'
  return <Box key={name} gap="xs" paddingY="xs">
    <Row gap="xs" wrap>
      <Text weight="semibold" size="sm" truncate>{name}</Text>
      <Badge tone={tone}>{phase.replaceAll('_', ' ')}</Badge>
      {restart_count > 0 && <Text size="xs" muted>↻ {restart_count} restarts</Text>}
    </Row>
    {ports.length > 0 && <Row gap="xs" wrap>{ports.map(({ name: portName, port }) =>
      <Button key={`${portName}:${port}`} size="xs" variant="ghost"
        disabled={!reachable(stack) || isOff(phase) || port === 0} tooltip={`Open ${portName} port ${port}`}
        onPress={async () => {
          if (read(active) !== scope || port === 0) return
          const latest = read(snapshot)
          const current = latest?.kind === 'local' && latest.stacks.find((entry) => matches(entry, stack))
          if (!current || !reachable(current) || !current.processes.some((p) =>
            p.name === name && !isOff(p.phase) && p.ports.some((b) => b.port === port && b.name === portName)
          )) return
          try {
            await shell.openExternal(`${portName.toLowerCase() === 'https' ? 'https' : 'http'}://localhost:${port}`)
          } catch (error) {
            if (read(active) === scope) set(notice, { text: String(error), error: true })
          }
        }}>{portName} :{port}</Button>,
    )}</Row>}
    {reachable(stack) && <Row gap="xs" wrap>
      {isOff(phase) ? actionButton(scope, stack, 'start', 'Start', name) : actionButton(scope, stack, 'stop', 'Stop', name)}
      {phase !== 'not_started' && actionButton(scope, stack, 'restart', 'Restart', name)}
      {actionButton(scope, stack, 'logs', 'Logs', name)}
    </Row>}
  </Box>
}

function stackCard(scope: Scope, stack: StackState) {
  const responsive = reachable(stack)
  const draft = read(taskDraft)
  const choosingTask = draft !== null && matches(draft.stack, stack)
  const locked = read(busy) || read(confirmation) !== null
  const taskName = choosingTask ? draft.value.trim() : ''
  const tone = stack.unresponsive || stack.processes.some((p) => p.phase === 'gave_up') ? 'danger'
    : responsive && stack.processes.some((p) => p.phase === 'ready') ? 'success' : 'neutral'
  return <Card key={stack.runtime ?? stack.root} title={stack.id} description={stack.folder || 'Workspace root'}>
    <Stack gap="xs">
      <Row gap="xs" wrap>
        <Badge tone={tone}>{stack.state}</Badge>
        {stack.pinned && <Badge>pinned</Badge>}
      </Row>
      {stack.error && <Text tone="warning" size="sm">{stack.error}</Text>}
      <Row gap="xs" wrap>
        {!stack.live && actionButton(scope, stack, 'up', 'Start stack')}
        {responsive && stack.processes.some((p) => p.phase !== 'not_started') && actionButton(scope, stack, 'restart-all', 'Restart all')}
        {responsive && actionButton(scope, stack, 'down', 'Shut down')}
        {stack.live && stack.unresponsive && stack.runtime !== null && stack.pid !== null &&
          actionButton(scope, stack, 'terminate', 'Terminate manager')}
        {responsive && stack.profile === null && actionButton(scope, stack, 'attach', 'Attach')}
        {responsive && stack.processes.length > 0 && actionButton(scope, stack, 'logs', 'Stack logs')}
        {responsive && actionButton(scope, stack, 'wait', 'Wait')}
        {(!stack.live || responsive) && actionButton(scope, stack, 'tasks', 'Tasks')}
        {(!stack.live || responsive) && !choosingTask && <Button size="xs" variant="outline" disabled={locked}
          onPress={() => set(taskDraft, { stack, value: '' })}>Run task…</Button>}
      </Row>
      {(!stack.live || responsive) && choosingTask && <Stack gap="xs">
        <Input label="Task name" placeholder="app:build" maxLength={256} disabled={locked} value={draft.value}
          onChange={(value) => set(taskDraft, { stack, value })} />
        <Row gap="xs" wrap>
          <Button size="xs" disabled={locked || !taskName || taskName.startsWith('-')}
            onPress={() => selectAction(scope, stack, 'run', 'Run task', taskName)}>Run task</Button>
          <Button size="xs" variant="outline" onPress={() => set(taskDraft, null)}>Close task input</Button>
        </Row>
      </Stack>}
      {stack.processes.map((process) => processRow(scope, stack, process))}
    </Stack>
  </Card>
}

export default function Panel() {
  const scope = read(active)
  const data = read(snapshot)
  const error = read(loadError)
  const message = read(notice)
  const prompt = read(confirmation)
  return <Box padding="sm" gap="sm">
    <Row gap="xs" wrap align="center" justify="between">
      <Heading level={1}>Devdeck</Heading>
      {scope && <IconButton icon="refresh" label="Refresh stacks" size="sm" disabled={read(busy)} onPress={() => refresh(scope)} />}
    </Row>
    {error ? <Callout title="Could not load stacks" tone="danger">{error}</Callout>
      : !scope ? <EmptyState title="No active workspace" description="Open a local workspace to see its devenv stacks." />
      : !data ? <Spinner label="Loading stacks" />
      : data.kind === 'unavailable' ? <EmptyState title="Workspace unavailable" description={data.message} />
      : <Stack gap="sm">
        <Row gap="xs" align="center" wrap justify="between">
          <Text weight="semibold" truncate>{data.workspace}</Text>
          <Button size="xs" icon="terminal" variant="outline" disabled={read(busy) || prompt !== null}
            onPress={() => run(scope, { kind: 'dashboard' })}>Dashboard</Button>
        </Row>
        {prompt && <Callout title={`${prompt.label}${prompt.name === undefined ? '' : ` ${prompt.name}`}?`} tone="warning">
          <Stack gap="xs">
            <Text>{prompt.stack.id} · {prompt.stack.root}</Text>
            {prompt.stack.pinned && <Text>Other worktrees may depend on this pinned stack.</Text>}
            {(prompt.action.kind === 'down' || prompt.action.kind === 'terminate') &&
              <Text>Sends SIGTERM to manager PID {prompt.stack.pid} at {prompt.stack.runtime}. Its processes stop with it. No forced kill.</Text>}
            <Row gap="xs" wrap>
              <Button size="sm" tone="warning" onPress={() => run(scope, prompt.action)}>Confirm</Button>
              <Button size="sm" variant="outline" onPress={() => set(confirmation, null)}>Cancel</Button>
            </Row>
          </Stack>
        </Callout>}
        {message && <Callout tone={message.error ? 'danger' : 'success'} title={message.error ? 'Action failed' : undefined}>{message.text}</Callout>}
        {read(busy) && <Spinner label="Running Devdeck action" />}
        {data.stacks.length === 0
          ? <EmptyState title="No matching stacks" description="Devdeck found no running or startable stacks in this workspace." />
          : data.stacks.map((stack) => stackCard(scope, stack))}
      </Stack>}
  </Box>
}
