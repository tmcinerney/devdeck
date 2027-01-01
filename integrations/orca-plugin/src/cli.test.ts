import { execFileSync } from 'node:child_process'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { assert, test } from 'orca/testing'
import { connect, parseStacks, terminalCommand } from './cli'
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
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test('rejects incompatible or malformed snapshots instead of rendering a partial result', () => {
  for (const bad of ['', '{', JSON.stringify({ stacks: [cliRow] }), JSON.stringify([cliRow, { ...cliRow, root: 'relative' }])]) {
    assert.throws(() => parseStacks(bad), /Unexpected JSON/)
  }
})

test('terminal handoff preserves quotes, slashes, shell syntax and option-like process names', () => {
  const argv = ['--all', `work tree's \\$HOME $(echo nope); #`, '"quoted"', '', '日本語']
  const command = terminalCommand(['/usr/bin/printf', '%s\\n', ...argv])
  assert.equal(execFileSync('/bin/sh', ['-c', command], { encoding: 'utf8' }), `${argv.join('\n')}\n`)
  assert.throws(() => terminalCommand(['line\nbreak']), /control characters/)
})
