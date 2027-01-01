import { execFile } from 'node:child_process'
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
    run: (args, timeout) => execute(executable, args, timeout, env),
  }
}

const exec = promisify(execFile)

async function execute(executable: string, args: string[], timeout: number, env: NodeJS.ProcessEnv, signal?: AbortSignal): Promise<string> {
  try {
    const { stdout } = await exec(executable, args, { cwd: homedir(), env, timeout, signal, maxBuffer: 4 * 1024 * 1024 })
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

const absolute = (value: unknown): value is string => typeof value === 'string' && isAbsolute(value) && !value.includes('\0')
const textOrNull = (value: unknown) => value === null || typeof value === 'string'
const count = (value: number) => Number.isSafeInteger(value) && value >= 0

export function parseStacks(stdout: string): CliStack[] {
  try {
    const stacks = JSON.parse(stdout) as CliStack[]
    if (Array.isArray(stacks) && stacks.every((s) => s && typeof s.id === 'string' && typeof s.state === 'string'
      && absolute(s.root) && (s.worktree === null || absolute(s.worktree))
      && (s.live ? absolute(s.runtime) : textOrNull(s.runtime))
      && (s.pid === null || (count(s.pid) && s.pid > 0)) && textOrNull(s.profile) && textOrNull(s.error)
      && [s.live, s.unresponsive, s.orphan, s.pinned].every((flag) => typeof flag === 'boolean')
      && Array.isArray(s.processes) && s.processes.every((p) => p && typeof p.name === 'string' && typeof p.phase === 'string'
        && count(p.restart_count) && Array.isArray(p.ports) && p.ports.every((b) => b && typeof b.name === 'string'
          && count(b.port) && b.port <= 65535)))) return stacks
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
