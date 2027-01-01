import { execFile, spawn } from 'node:child_process'
import { constants } from 'node:fs'
import { access, stat } from 'node:fs/promises'
import { homedir, userInfo } from 'node:os'
import { delimiter, isAbsolute, join } from 'node:path'
import { promisify } from 'node:util'
import type { Process, Target } from './protocol'

export type CliStack = Target & {
  id: string
  worktree: string | null
  state: string
  live: boolean
  unresponsive: boolean
  orphan: boolean
  pinned: boolean
  profile: string | null
  processes: Process[]
  error: string | null
}

export type Client = {
  executable: string
  list: (signal?: AbortSignal) => Promise<CliStack[]>
  stream: (receive: (stacks: CliStack[]) => void, signal: AbortSignal) => Promise<'unsupported'>
  run: (args: string[], timeout: number) => Promise<string>
}

function pathEntries() {
  const home = homedir()
  return [...new Set([
    ...(process.env.PATH ?? '').split(delimiter).filter(isAbsolute),
    '/opt/homebrew/bin', '/usr/local/bin', '/usr/bin', '/bin',
    join(home, '.nix-profile/bin'), join('/etc/profiles/per-user', userInfo().username, 'bin'),
    join(home, '.cargo/bin'), join(home, '.local/bin'),
    '/run/current-system/sw/bin', '/nix/var/nix/profiles/default/bin',
  ])]
}

async function findExecutable(candidates: string[]): Promise<string | undefined> {
  for (const file of candidates) {
    try {
      if (!(await stat(file)).isFile()) continue
      await access(file, constants.X_OK)
      return file
    } catch {
      // Try the next PATH entry.
    }
  }
}

export async function connect(configured: unknown): Promise<Client> {
  const path = pathEntries()
  if (configured && (typeof configured !== 'string' || !isAbsolute(configured))) {
    throw new Error('Set Devdeck executable to an absolute path in Orca’s plugin settings.')
  }
  const executable = await findExecutable(typeof configured === 'string' && configured
    ? [configured] : path.map((dir) => join(dir, 'devdeck')))
  if (!executable) {
    throw new Error('Devdeck executable not found. Install devdeck or set its absolute path in Orca’s plugin settings.')
  }
  const env = { ...process.env, PATH: path.join(delimiter) }
  return {
    executable,
    list: async (signal) => parseStacks(await execute(executable, ['ls', '--all', '--json'], 12_000, env, signal)),
    stream: (receive, signal) => stream(executable, env, receive, signal),
    run: (args, timeout) => execute(executable, args, timeout, env),
  }
}

const exec = promisify(execFile)
const MAX_SNAPSHOT = 4 * 1024 * 1024

async function execute(executable: string, args: string[], timeout: number, env: NodeJS.ProcessEnv, signal?: AbortSignal): Promise<string> {
  try {
    const { stdout } = await exec(executable, args, { cwd: homedir(), env, timeout, signal, maxBuffer: MAX_SNAPSHOT })
    return stdout
  } catch (error) {
    const failure = error as { killed?: boolean; stderr?: string; code?: string | number; name?: string }
    if (failure.killed) throw new Error(`devdeck ${args[0]} timed out; check the stack before retrying.`)
    const detail = failure.stderr?.trim().slice(-1200)
    if (args[0] === 'stack-action' && detail?.includes("unrecognized subcommand 'stack-action'")) {
      throw new Error('This action needs a newer devdeck with the stack-action command. Set Devdeck executable to that binary in Orca.')
    }
    throw new Error(detail || `devdeck ${args[0]} did not complete (${failure.code ?? failure.name}).`)
  }
}

async function stream(executable: string, env: NodeJS.ProcessEnv, receive: (stacks: CliStack[]) => void, signal: AbortSignal): Promise<'unsupported'> {
  signal.throwIfAborted()
  const child = spawn(executable, ['stream', '--json'], { cwd: homedir(), env, stdio: ['ignore', 'pipe', 'pipe'] })
  // This is only the read-only feed process, never a manager or an action.
  const stop = () => {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
  }
  let spawnFailure: Error | undefined
  child.on('error', (error) => { spawnFailure = error })
  const { promise: closed, resolve } = Promise.withResolvers<number | null>()
  child.once('close', resolve)
  signal.addEventListener('abort', stop, { once: true })
  let stderr = ''
  child.stderr.setEncoding('utf8').on('data', (chunk: string) => { stderr = (stderr + chunk).slice(-1200) })
  let initialized = false
  let timedOut = false
  const deadline = setTimeout(() => { timedOut = true; stop() }, 12_000)
  const decoder = new TextDecoder('utf-8', { fatal: true })
  const parts: Buffer[] = []
  let bytes = 0
  try {
    for await (const chunk of child.stdout as AsyncIterable<Buffer>) {
      signal.throwIfAborted()
      for (let offset = 0; offset < chunk.length;) {
        const newline = chunk.indexOf(10, offset)
        const end = newline === -1 ? chunk.length : newline
        const part = chunk.subarray(offset, end)
        bytes += part.length
        if (bytes > MAX_SNAPSHOT) throw new Error('A devdeck stream snapshot exceeded 4 MiB.')
        if (newline === -1) {
          parts.push(part)
          break
        }
        let line = part
        if (parts.length) {
          parts.push(part)
          line = Buffer.concat(parts, bytes)
          parts.length = 0
        }
        let stacks: CliStack[]
        try {
          const frame = JSON.parse(decoder.decode(line))
          if (frame?.version !== 1 || frame.type !== 'snapshot' || !validStacks(frame.stacks)) throw new Error()
          stacks = frame.stacks
        } catch {
          throw new Error('Unexpected JSON from devdeck stream. Check that Orca is using a supported devdeck executable.')
        }
        if (!initialized) clearTimeout(deadline)
        initialized = true
        bytes = 0
        receive(stacks)
        offset = newline + 1
      }
    }
    signal.throwIfAborted()
    if (initialized) throw new Error('Devdeck stream closed. Refresh stacks to reconnect.')
    const code = await closed
    signal.throwIfAborted()
    if (timedOut) throw new Error('Devdeck stream did not send an initial snapshot in time.')
    if (spawnFailure) throw spawnFailure
    if (bytes === 0 && code === 2 && /^error: unrecognized subcommand 'stream'\s*$/m.test(stderr)) return 'unsupported'
    throw new Error(stderr.trim() || 'Devdeck stream closed before sending an initial snapshot.')
  } finally {
    clearTimeout(deadline)
    signal.removeEventListener('abort', stop)
    stop()
    await closed
  }
}

const absolute = (value: unknown): value is string => typeof value === 'string' && isAbsolute(value) && !value.includes('\0')
const textOrNull = (value: unknown) => value === null || typeof value === 'string'
const count = (value: number) => Number.isSafeInteger(value) && value >= 0

function validStacks(stacks: unknown): stacks is CliStack[] {
  return Array.isArray(stacks) && (stacks as CliStack[]).every((s) => s && typeof s.id === 'string' && typeof s.state === 'string'
    && absolute(s.root) && (s.worktree === null || absolute(s.worktree))
    && (s.live ? absolute(s.runtime) : textOrNull(s.runtime))
    && (s.pid === null || (count(s.pid) && s.pid > 0)) && textOrNull(s.profile) && textOrNull(s.error)
    && [s.live, s.unresponsive, s.orphan, s.pinned].every((flag) => typeof flag === 'boolean')
    && Array.isArray(s.processes) && s.processes.every((p) => p && typeof p.name === 'string' && typeof p.phase === 'string'
      && count(p.restart_count) && Array.isArray(p.ports) && p.ports.every((b) => b && typeof b.name === 'string'
        && count(b.port) && b.port <= 65535)))
}

export function parseStacks(stdout: string): CliStack[] {
  try {
    const stacks: unknown = JSON.parse(stdout)
    if (validStacks(stacks)) return stacks
  } catch {
    // CLI and plugin versions can differ. Never render a partial response as a fresh snapshot.
  }
  throw new Error('Unexpected JSON from devdeck ls. Check that Orca is using a supported devdeck executable.')
}

// terminal.create takes command text, not argv. Single-quoted pieces with escaped
// apostrophes and backslashes outside the quotes work in POSIX shells and fish.
export function terminalCommand(argv: string[]): string {
  return argv.map((arg) => {
    if (/[\x00-\x1f\x7f-\x9f]/.test(arg)) throw new Error('Cannot open a terminal for a name containing control characters.')
    return `'${arg.replace(/['\\]/g, (char) => `'\\${char}'`)}'`
  }).join(' ')
}
