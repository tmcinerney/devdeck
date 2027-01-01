import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { connect, parseStacks, terminalCommand, type CliStack } from './cli'
import { backend } from './fixtures'

const cliRow = { ...backend, worktree: '/example/shop-login', orphan: false, dormant: false, profiles: [] }

test('passes CLI arguments without a shell and reads the stack/process wire shape', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'devdeck orca '))
  const executable = join(dir, 'devdeck with spaces')
  try {
    await writeFile(executable, `#!/bin/sh
if [ "$#" -eq 3 ] && [ "$1" = ls ] && [ "$2" = --all ] && [ "$3" = --json ]; then
  printf '%s' '${JSON.stringify([cliRow])}'
elif [ "$1" = stop ]; then
  printf '%s\\n' "$@"
elif [ "$1" = stack-action ]; then
  printf '%s\\n' "error: unrecognized subcommand 'stack-action'" >&2
  exit 2
elif [ "$#" -eq 2 ] && [ "$1" = stream ] && [ "$2" = --json ]; then
  printf '%s\\n' "error: unrecognized subcommand 'stream'" >&2
  exit 2
else
  printf '%s\\n' 'Fixture manager did not answer.' >&2
  exit 2
fi
`, { mode: 0o700 })
    const client = await connect(executable)
    assert.deepEqual(await client.list(), [cliRow])
    const args = ['stop', '--stack=/some path', '--', `--all; echo bad 'name' \\`]
    assert.deepEqual((await client.run(args, 1000)).trimEnd().split('\n'), args)
    await assert.rejects(client.run(['down'], 1000), /Fixture manager did not answer/)
    await assert.rejects(client.run(['stack-action', 'down'], 1000), /newer devdeck with the stack-action command/)
    assert.equal(await client.stream(() => assert.fail('old CLI has no feed'), new AbortController().signal), 'unsupported')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test('rejects incompatible or malformed snapshots instead of rendering a partial result', () => {
  for (const bad of ['', '{', JSON.stringify({ stacks: [cliRow] }), JSON.stringify([cliRow, { ...cliRow, root: 'relative' }])]) {
    assert.throws(() => parseStacks(bad), /Unexpected JSON/)
  }
})

test('reads split UTF-8 frames and reaps an idle feed on abort', { timeout: 3000 }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'devdeck-feed-'))
  try {
    const executable = join(dir, 'devdeck')
    const script = join(dir, 'feed.cjs')
    const gate = join(dir, 'continue')
    const row = { ...cliRow, id: '商店' }
    await writeFile(gate, '')
    await writeFile(script, `
const { watch } = require('node:fs');
const snapshot = (stacks) => JSON.stringify({ version: 1, type: 'snapshot', stacks }) + '\\n';
const line = Buffer.from(snapshot([{ ...${JSON.stringify(row)}, pid: process.pid }]));
const split = line.indexOf(Buffer.from('商')) + 1;
let sent = false;
watch(${JSON.stringify(gate)}, () => {
  if (!sent) process.stdout.write(line.subarray(split));
  sent = true;
});
process.stdout.write(Buffer.concat([Buffer.from(snapshot([])), line.subarray(0, split)]));
`)
    await writeFile(executable, `#!/bin/sh\nexec ${terminalCommand([process.execPath, script])}\n`, { mode: 0o700 })
    const controller = new AbortController()
    try {
      const connection = await connect(executable)
      const first = Promise.withResolvers<CliStack[]>()
      const second = Promise.withResolvers<CliStack[]>()
      let frames = 0
      const pending = connection.stream((rows) => {
        (frames++ === 0 ? first : second).resolve(rows)
      }, controller.signal)
      void pending.catch((error: unknown) => { first.reject(error); second.reject(error) })
      void second.promise.catch(() => {})
      assert.deepEqual(await first.promise, [])
      await writeFile(gate, 'send the rest of the frame')
      const [received] = await second.promise
      assert.deepEqual(received, { ...row, pid: received.pid })
      const pid = received.pid
      assert.ok(pid)
      controller.abort()
      await assert.rejects(pending, { name: 'AbortError' })
      assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' })
    } finally {
      controller.abort()
    }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test('reports bad frames and unexpected stream exits instead of falling back to ls', { timeout: 3000 }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'devdeck-feed-'))
  const executable = join(dir, 'devdeck')
  try {
    const signal = new AbortController().signal
    for (const data of [
      '{',
      JSON.stringify({ version: 2, type: 'snapshot', stacks: [] }),
      JSON.stringify({ version: 1, type: 'other', stacks: [] }),
      JSON.stringify({ version: 1, type: 'snapshot', stacks: [cliRow, { ...cliRow, root: 'relative' }] }),
    ]) {
      await writeFile(executable, `#!/bin/sh\n${terminalCommand(['/usr/bin/printf', '%s\\n', data])}\n`, { mode: 0o700 })
      const client = await connect(executable)
      await assert.rejects(client.stream(() => assert.fail('not a valid frame'), signal), /Unexpected JSON/)
    }
    await writeFile(executable, '#!/bin/sh\nprintf "could not read config\\n" >&2\nexit 2\n')
    const broken = await connect(executable)
    await assert.rejects(broken.stream(() => assert.fail('not a valid frame'), signal), /could not read config/)
    await writeFile(executable, `#!/bin/sh\nprintf '%s\\n' '${JSON.stringify({ version: 1, type: 'snapshot', stacks: [] })}'\n`)
    const ended = await connect(executable)
    await assert.rejects(ended.stream((stacks) => assert.deepEqual(stacks, []), signal), /stream closed/)
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test('terminal handoff preserves quotes, slashes, shell syntax and option-like process names', () => {
  const argv = ['--all', `work tree's \\$HOME $(echo nope); #`, '"quoted"', '', '日本語']
  const command = terminalCommand(['/usr/bin/printf', '%s\\n', ...argv])
  assert.equal(execFileSync('/bin/sh', ['-c', command], { encoding: 'utf8' }), `${argv.join('\n')}\n`)
  assert.throws(() => terminalCommand(['line\nbreak']), /control characters/)
})
