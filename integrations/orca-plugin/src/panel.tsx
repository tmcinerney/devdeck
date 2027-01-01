import {
  atom, Badge, Box, Button, Callout, Card, EmptyState, Heading, host, IconButton,
  Input, on, plugin, read, Row, set, settings, shell, Spinner, Stack, Text, type PanelContext,
} from 'orca'
import { isOff, matches, reachable, type Action, type Cursor, type Process, type Snapshot, type StackAction, type StackState } from './protocol'

type Notice = { text: string; error: boolean }
type Confirmation = { action: Action; label: string; stack: StackState; name?: string }
type Scope = { id: string; visible: PanelContext['visible']; reader?: AbortController; legacyAt?: number; action?: AbortController }

const snapshot = atom<Snapshot | null>(null)
const active = atom<Scope | null>(null)
const notice = atom<Notice | null>(null)
const loadError = atom<string | null>(null)
const confirmation = atom<Confirmation | null>(null)
const taskDraft = atom<{ stack: StackState; value: string } | null>(null)
const busy = atom(false)

function clearStacks() {
  set(snapshot, null)
  set(confirmation, null)
  set(taskDraft, null)
}

function applySnapshot(data: Snapshot) {
  const prompt = read(confirmation)
  const draft = read(taskDraft)
  if (prompt && (data.kind !== 'local' || !data.stacks.some((stack) => matches(stack, prompt.stack)))) set(confirmation, null)
  if (draft && (data.kind !== 'local' || !data.stacks.some((stack) => matches(stack, draft.stack)))) set(taskDraft, null)
  set(snapshot, data)
  set(loadError, null)
}

function stopReading(scope: Scope) {
  scope.reader?.abort()
  scope.reader = undefined
}

async function refresh(scope: Scope, restart = false) {
  if (read(active) !== scope || !read(scope.visible)) return
  if (restart) {
    stopReading(scope)
    scope.legacyAt = undefined
    clearStacks()
    set(loadError, null)
  }
  if (scope.reader) return
  const controller = new AbortController()
  scope.reader = controller
  const { signal } = controller
  const current = () => !signal.aborted && read(active) === scope && read(scope.visible)
  const input = { workspaceId: scope.id }
  try {
    if (scope.legacyAt !== undefined) {
      const data = await plugin.request('devdeck.snapshot', input, { signal })
      if (current()) applySnapshot(data)
      return
    }
    let cursor: Cursor | undefined
    while (current()) {
      const result = await plugin.request('devdeck.watch', cursor ? { ...input, cursor } : input, { signal })
      if (!current()) return
      if (result.snapshot) applySnapshot(result.snapshot)
      if (result.mode !== 'stream') {
        if (result.mode === 'legacy') scope.legacyAt = 0
        return
      }
      cursor = result.cursor
    }
  } catch (error) {
    if (!current()) return
    clearStacks()
    set(loadError, error instanceof Error ? error.message : String(error))
  } finally {
    if (scope.reader === controller) {
      scope.reader = undefined
      if (scope.legacyAt !== undefined) scope.legacyAt = Date.now() + 5000
    }
  }
}

export function setup(ctx: PanelContext) {
  let eventSeen = false
  let visible = read(ctx.visible)
  function select(id?: string) {
    if (ctx.signal.aborted) return
    const previous = read(active)
    if (previous?.id === id) return
    if (previous) stopReading(previous)
    previous?.action?.abort()
    const scope = id ? { id, visible: ctx.visible } : null
    set(active, scope)
    clearStacks()
    set(loadError, null)
    set(notice, null)
    set(busy, false)
    if (scope) void refresh(scope)
  }

  ctx.subscriptions.push(on('workspace.changed', ({ context }) => {
    eventSeen = true
    select(context?.workspaceId)
  }), settings.onDidChange(({ key }) => {
    const scope = read(active)
    if (key !== 'devdeckPath' || !scope) return
    void refresh(scope, true)
  }))
  void host.call('workspace.readContext', {}, { signal: ctx.signal }).then(
    (context) => { if (!eventSeen) select(context?.workspaceId) },
    (error: Error) => { if (!eventSeen && !ctx.signal.aborted) set(loadError, error.message) },
  )
  // The SDK exposes visibility as a read-only atom, not a change event.
  // This timer checks it locally; only older CLIs run periodic discovery.
  const timer = setInterval(() => {
    const nowVisible = read(ctx.visible)
    const scope = read(active)
    if (scope && nowVisible !== visible) {
      if (nowVisible) void refresh(scope, true)
      else {
        stopReading(scope)
        clearStacks()
      }
    } else if (scope && nowVisible && !scope.action && scope.legacyAt !== undefined && Date.now() >= scope.legacyAt) {
      void refresh(scope)
    }
    visible = nowVisible
  }, 250)
  return () => {
    clearInterval(timer)
    const scope = read(active)
    if (scope) stopReading(scope)
    scope?.action?.abort()
  }
}

async function run(scope: Scope, action: Action) {
  if (read(active) !== scope || read(snapshot)?.kind !== 'local' || scope.action) return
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
      if (scope.legacyAt !== undefined) void refresh(scope)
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
      {scope && <IconButton icon="refresh" label="Refresh stacks" size="sm" disabled={read(busy)} onPress={() => refresh(scope, true)} />}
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
