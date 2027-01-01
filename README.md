# devdeck

One terminal view across every running [devenv](https://devenv.sh) stack on a machine:
one per project or git worktree, plus any shared stack they all use (a common Postgres,
say). It shows each stack's processes, phase, ports and live logs; restarts, stops and
starts processes and whole stacks; and searches logs. It is a view over devenv, with no
daemon or state of its own; a config file is optional.

It needs devenv 2.4 or later with its native process manager
(`process.manager.implementation = "native";` in `devenv.nix`), whose socket it reads.
It runs on macOS and Linux.

Screenshots, a tour and the install options are at [devdeck.trav.sh](https://devdeck.trav.sh).

![A tour of devdeck: stacks, the whole-stack log, a failing worker, selecting log lines, and the key help](docs/demo.gif)

When something breaks, the stack and process turn red and the log shows why:

![A worker that gave up after five restarts, with its traceback](docs/failing-stack.png)

The images use made-up stacks; `scripts/screenshots.sh` and `scripts/demo-gif.sh`
regenerate them.

## Install

With Homebrew:

```sh
brew install tmcinerney/tap/devdeck
```

With Nix, run it once or install it from the flake:

```sh
nix run github:tmcinerney/devdeck
nix profile install github:tmcinerney/devdeck
```

Both install the prebuilt release binary (signed and notarized on macOS), so nothing is
compiled. `nix build github:tmcinerney/devdeck#from-source` builds from source instead.
CI pushes builds from `main` to the public [devdeck.cachix.org](https://devdeck.cachix.org)
cache, which the flake offers as a substituter (key
`devdeck.cachix.org-1:YylXdrzBG+//sREgYQRltbw0at1k8SYcnbtjJ3EpQVw=`).

With Home Manager, add the flake as an input and import its module:

```nix
# flake.nix inputs
devdeck = { url = "github:tmcinerney/devdeck"; inputs.nixpkgs.follows = "nixpkgs"; };

# home.nix
imports = [ inputs.devdeck.homeManagerModules.default ];
programs.devdeck = {
  enable = true;
  skillDirs = [ ".claude/skills" ];   # agent skill, see "For AI agents"
  settings = {                        # optional; written to ~/.config/devdeck/config.toml
    pins = [ "~/code/shared-services" ];
    http.path = "/health";
  };
};
```

Every key in `settings` is a typed option, so a typo or a wrong type fails the build,
and the generated file is checked with `devdeck config --check`. Leave `settings` empty
to keep editing the file by hand. `programs.devdeck.package` defaults to the prebuilt release
binary; set it to `inputs.devdeck.packages.${pkgs.system}.from-source` to build from source.

Bash, Zsh and Fish complete commands, flags, stack ids (`--stack <Tab>`) and process
names (`devdeck logs <Tab>`). Process suggestions follow `--stack` or the current
stack's folder. In Fish, put `--stack` before the cursor. Outside a stack, suggestions
are names unique to an answering stack. An offline manager offers no process names.
`up` and `tasks` also complete known stopped stacks.

The Nix package installs the scripts. For other installations, load the script
from your shell startup file so it matches the installed binary. Reload saved
completion scripts after upgrading.

| Shell | Startup command |
|---|---|
| Bash | `eval "$(devdeck completions bash)"` |
| Zsh | `source <(devdeck completions zsh)` (after `compinit`) |
| Fish | `devdeck completions fish \| source` |

From source: `cargo install --path .` (or `devenv shell -- cargo build --release`).
Then run `devdeck` for the dashboard, or `devdeck demo` to try it over made-up stacks
(`nix run github:tmcinerney/devdeck -- demo` without installing anything).

## Commands

The command line follows Docker Compose (a stack is a project, a process a service), so it works for scripts and agents as well as
people. Every listing takes `--json`. Exit status 1 is an answer (no match, a process
gave up, a port clash, a broken config under `--check`); 2 is an error (no such stack,
no manager answering).

| Command | Does |
|---|---|
| `devdeck` / `devdeck ui` | The dashboard |
| `devdeck demo` | The dashboard over made-up stacks, to try it without devenv; keys that would act on a stack only say what they would do |
| `devdeck ls [-a]` | Stacks and their state; `-a` (`--all`, also `--available`) adds startable stopped stacks and shows disk use in text output |
| `devdeck du` | Disk use of running and stopped stacks, one row per worktree, largest first |
| `devdeck ports [-a]` | Ports of every running stack's processes, with clashes; exits 1 if there is one |
| `devdeck worktrees` | Every worktree of each repo with a stack: branch against main, last commit, merged/idle/changes/in-use flags, stacks |
| `devdeck tasks [-a]` | Tasks a stack declares, running or not (cached until its devenv files change) |
| `devdeck run TASK` | `devenv tasks run TASK` in the stack's folder; `--dry-run` prints the command (so do `up` and `down`) |
| `devdeck shell [-s STACK] [-- CMD…]` | `devenv shell` in the stack's folder (behind its group's launch prefix), or one command in its environment |
| `devdeck mcp` | A Model Context Protocol server on stdin/stdout (see [For AI agents](#for-ai-agents)) |
| `devdeck edit [-s STACK]` | Open the stack's folder in the editor (`editor` setting, else `$VISUAL`/`$EDITOR`) |
| `devdeck ps [-s STACK] [-u]` | Processes with phase, restarts and ports; `-u` adds CPU and memory per process and per stack |
| `devdeck logs [PROCESS...] [-n 100] [-f] [-g REGEX] [-i] [-v] [-C N] [--json]` | Recent output, filtered; `-f` follows. No process means the whole stack |
| `devdeck start\|stop\|restart PROCESS...\|-a` | Control processes, or `-a` for every process in the stack; `stop` leaves the stack's manager running |
| `devdeck wait [-s STACK] [--timeout 120]` | Block until the stack settles; exit 1 if anything gave up |
| `devdeck attach [STACK]` | Hand off to `devenv processes attach`; with no stack, choose one |
| `devdeck up [STACK\|PATH...] [--wait]` / `devdeck down [STACK...]` | Start or shut down whole stacks, several at once; `--wait` blocks until they settle |
| `devdeck port PROCESS [NAME]` | Print a process's port (`devdeck port server` → `5000`) |
| `devdeck watch [--notify] [--json]` | Print (and with `--notify`, notify) whenever a process gives up or crash-loops (3 restarts in 2 minutes) |
| `devdeck events [--json]` | Stream phase changes (`server starting -> ready`) from every running stack |
| `devdeck completions bash\|zsh\|fish` | Print a completion script (the Nix package installs all three) |
| `devdeck config [--init\|--path\|--check [FILE]] [--json]` | Settings in effect and where each came from; `--check` exits 1 on a bad file |

`devdeck du --json` lists `path`, `stacks`, and `disk_bytes` per worktree (or stack
folder outside Git). `devdeck ls --all --json` does not measure disk use. Add `--disk`
to opt in: `devdeck ls --all --json --disk` repeats the same `disk_bytes` on each stack
row in that worktree; don't sum those rows. A missing or unreadable worktree has no
total (`null` in JSON), and unreadable entries within a worktree are skipped.

Disk use is allocated space in `.devenv` (including local database state), `.direnv`,
`node_modules`, `.venv`, `target`, `pgdata` and `postgres-data` directories within the
worktree. Nested checkouts are separate and hard links count once per worktree.
The scan stays on the worktree's filesystem and skips symlinks and other devices
mounted beneath it. Source files outside those directories, external state and
the Nix store are not counted. This isn't a forecast of space you'll free: other
checkouts or filesystem snapshots may share the same data.

Every flag has a long name; the short ones are `-a` `--all`, `-s` `--stack`, `-n`
`--tail`, `-f` `--follow`, `-g` `--grep`, `-i` `--ignore-case`, `-v` `--invert`, `-C`
`--context`. `devdeck COMMAND --help` explains each.

**Which stack?** A stack's id is its worktree name plus its subfolder, as `ls` prints
it: `services`, `admin-ui`, `shop-login/api`. Two checkouts that would share an
id get their branch added: `shop/api:main`. `-s` takes that id, the name, the
folder, or any unique part (`-s login`). Without `-s`, process commands use the stack
whose folder you're in, then the only running stack with a process of that name, and
stop with the choices when it's ambiguous. `up` and `down` never guess from a process
name.

```sh
devdeck logs server --tail 50                   # the only stack with "server"
devdeck restart worker --stack login
devdeck restart --all --stack login         # every process in the stack
devdeck wait --stack shop-login/api && curl localhost:5000/health
devdeck ps --json | jq '.[] | select(.phase == "gave_up")'
devdeck logs --stack login --grep 'error|traceback' --ignore-case --context 3
devdeck logs server --grep 'Booting worker' --follow   # wait for a line
devdeck ls --available                          # include stopped stacks devdeck can start
devdeck up shop/api:main --wait             # start one and block until ready
curl "localhost:$(devdeck port server)/health"
devdeck events --json | jq 'select(.phase == "gave_up")'
```

**Log search** is grep-like: `-g` takes a regular expression, matched with colour codes
removed; `-i`, `-v` and `-C` work as in grep, and a search that matches nothing exits 1.
`--json` prints one object per line (`stack`, `process`, `stream`, `line`). Both streams
print to stdout, as with `docker compose logs`; `--stdout` and `--stderr` pick one.
devenv keeps a process's stdout and stderr apart and without timestamps, so the backlog
shows each stream in turn; followed lines arrive in order. `--tail N` keeps the last N
lines of each process. In the dashboard, `/` filters the visible log by plain text.

Health comes from the phase, not the log: many servers (Postgres among them) write
everything to stderr, including old `FATAL` lines, so the dashboard colours error-looking
stderr lines but never marks a `ready` process as failing because of them.


It runs anywhere a terminal does: Ghostty, a narrow split, tmux, or `ssh host devdeck`.
Below 100 columns the stacks become a tab strip.

## For AI agents

`devdeck skill` prints a SKILL.md: when to use devdeck, a short workflow, safety rules,
and a reference of every command and flag. The reference is generated from the same
definitions that parse the command line, and a test fails if any command or flag lacks
help text, so it can't drift from the binary.

`devdeck skill --install ~/.claude/skills` writes a small `devdeck/SKILL.md` with the
trigger description and one instruction: run `devdeck skill`. The installed file never
needs updating; what the agent reads always comes from the installed devdeck.

For agents without a shell, or that prefer tools, `devdeck mcp` is a Model Context
Protocol server on stdin/stdout. Its tools mirror the commands (`list_stacks`,
`list_processes`, `read_logs`, `restart_processes`, `stop_processes`,
`start_processes`, `wait_until_ready`, `start_stack`, `stop_stack`, `list_tasks`,
`run_task`, `list_ports`, `list_worktrees`) and run them with `--json`, so they behave
exactly as documented. Only the two `stop_` tools are marked destructive.

```sh
claude mcp add devdeck -- devdeck mcp
codex mcp add devdeck -- devdeck mcp
```

## Keys

Vim motions and arrow keys both work, and so does the mouse.

| Key | Action |
| --- | --- |
| `j` `k` (`↓` `↑`) | Move up and down in the focused pane |
| `h` `l` (`←` `→`, `Tab`) | Previous / next pane: stacks, processes, logs |
| `Enter` | Drill in: stack → its processes → that process's logs → full screen |
| `1`-`9`, `[` `]` | Jump to a stack; previous / next stack |
| In the logs: `j` `k` | Move a highlighted line (hold to repeat); the view stops following until `G` |
| `gg` / `G` | Oldest line / newest line, following again |
| `Ctrl-d` `Ctrl-u` | Half a screen down / up |
| `V`, then `y` | Select lines from the highlighted one and copy them; `y` alone copies the highlighted line |
| `r` / `s` / `S` | Restart / stop / start the selected process |
| `S` on a stopped stack | `devenv up -d` (asks first) |
| `R` | Restart every started process in the stack (asks first; never-started ones stay so) |
| `x` | Stop every other stack's running processes, keeping their managers up so `S` starts them again; pinned stacks keep running (asks first) |
| `D` | `devenv processes down` for the stack; for a hung manager or one whose folder is gone, SIGTERM to the manager instead (asks first) |
| `o` / `y` | Open / copy the process's URL (over SSH, `o` copies with OSC 52); in the logs pane `y` copies log lines instead |
| `u` | [Service URLs](#service-urls) for the selected stack. `j`/`k` or click to select, `o` or click `open URL` to open, `Esc` to close |
| `f` / `L` | Full-screen logs / stdout, stderr or both |
| `A` | Logs of every process in the stack together, interleaved in arrival order with coloured names, like `docker compose logs` |
| `T` | Show when devdeck received each line; lines from before it opened stay blank, since devenv keeps no times |
| `c` / `C` | Clear the logs pane (the selected process, or the stack with `A`) / every stack's logs; devenv keeps the log, so `devdeck logs` still shows it |
| `E` | Minimum level: every line, warnings and errors, or errors only. A line's level comes from a JSON `level` field or the first level word in it (`ERROR`, `WARNING:`, `level=debug`); tracebacks and panics count as errors |
| Log colours | Each line takes its level's colour on either stream: errors red, warnings amber, debug dimmed. JSON lines show as `LEVEL message  key=value`, without their timestamp |
| Colour | Text uses your terminal's own foreground, so light themes work; the selection in the focused pane is reverse video. With `NO_COLOR` set, the dashboard draws no colour at all: states still show as glyphs and words (`●` ready, `✕` gave up, `○` off), dim and bold |
| `w` | Wrap long log lines (on by default; breaks between words, continuation rows start with `↳`) or cut them at the pane edge, where `←` `→` scroll sideways |
| `y` / `Y` in the logs | `y` copies the `V` selection, else the highlighted line, else the lines on screen; `Y` copies every line that passes the filter. The footer says which (`y copy line`, `y copy 12 lines`, `Y copy all 1,834`) and the status line how many were copied |
| `m` | Mouse on or off. Off, the terminal selects text normally; on, hold Shift (Option in some terminals) to select |
| `PgUp` `PgDn` | A screen up / down in the logs |
| `/` | Filter the log (case-insensitive, matches highlighted); `Esc` clears. In the stack list, find a stack by name, branch or process; `n`/`N` jump to the next match |
| `z` | Sort stacks: problems first, name, most running |
| `e` | Edit settings (`config.toml`) in `$VISUAL`/`$EDITOR`; they reload when you close it. A file Home Manager manages is read-only, so `e` says to change `programs.devdeck.settings` instead |
| `O` | Open the process's ports one after another |
| `W` | Wait until every process in the stack settles, then summarise (`3 ready, 1 gave_up`) |
| `t` | Show or hide stopped stacks (folders devenv is allowed in, other worktrees of the same repos), so `S` can start one. With nothing running they are always shown |
| `b` | The stack's tasks (`devenv tasks list`, cached until its devenv files change): `enter` picks one and `enter` again runs it and shows its output, `x` stops it (devdeck also stops a task still running when it quits), `r` re-reads, `a` adds devenv's own |
| `B` | Every worktree of each repo with a stack, grouped by repo: branch against main (`+3 −12`), last commit, disk use, flags (`merged`, `idle 21d`, `changes`, `in use`) and stacks. `r` refreshes the view, including disk use; `enter` goes to its stack, `S` starts it |
| `P` | Every port of every running stack, sorted by port: clashes (two processes on one port) and stopped processes whose port is taken. `enter` goes to the process, `o` opens it |
| `U` | CPU and memory of every running process and stack, refreshed every 2 s. A process counts every process it started |
| `a` | Open `devenv processes attach` for that stack; Ctrl-C there detaches and returns to the dashboard, leaving the processes running |
| `!` | A shell in the stack's environment (`devenv shell` in its folder); `exit` returns to the dashboard as it was |
| `i` | Open the stack's folder in the editor: the `editor` setting (a GUI app, started on its own), else `$VISUAL`/`$EDITOR` in this terminal |
| `?`, `q` | Help, quit (stacks keep running). `Esc` only backs out (a search, full-screen logs, a selection) and never quits. Dialogs that ask first take `Enter` to confirm; any other key cancels |
| Footer | Lists the keys for the focused pane that can act now, ending with `? help` and `q quit`. A key that can't act (`o` on a process with no port or that isn't running, `s` on a stopped one, `S` on a running one) is left out, and pressing it says why |
| Mouse | Click a stack, tab, process or pane to select it; the wheel scrolls logs and moves through lists. Drag over log lines to copy them (whole lines, without the other panes). Hold Shift (Option in some terminals) for the terminal's own selection |

## How it works

- **Discovery.** Each running stack has `/tmp/devenv-<hash>/processes/native.sock`.
  A stack counts as live when `native-manager.pid` names a running process and the
  socket answers `list`; the project folder is that process's working directory.
  Stale `/tmp/devenv-*` folders are ignored.
- **Reads** go over the socket: `list` every two seconds and one `attach` stream per
  stack for status changes and log lines.
- **Process actions** (restart, stop, start) go straight to the stack's socket, so they
  reach the exact manager on screen even when two devenv profiles share a folder.
  `down`, `up -d` and attach run the devenv CLI in the stack's folder, so when two
  profiles share a folder devdeck refuses them (the CLI would pick a profile itself)
  and says to run `devenv -P <profile> …` there. Repeated keys don't
  queue duplicate actions, and a CLI action that runs past two minutes is reported as
  "outcome unknown" rather than failed.
- **Stack health.** Green when every started process is ready, amber while some are
  still starting or waiting, red when one has exited, given up or the manager is hung.
  Processes never started (optional ones, `start.enable = false`) or stopped on purpose don't count: they are dimmed, the stack row says how many are off (`2 off`), so
  a stack with its required services up is green.
- **Names.** A stack is named by its worktree, with the devenv folder beside it when
  that is a subfolder (`api` + `py`). A stack nested deeper (`stacks/web`) is named by
  its own folder.
- **Stack states.** A stack is identified by its runtime folder. It is *hung* when its
  manager is alive but the socket doesn't answer within 1.5 seconds (devdeck keeps the
  last processes it saw), and *folder gone* when the manager's project folder no longer
  exists. Sockets are asked in parallel, so one hung stack doesn't slow the rest.
- **Phases** show how long a process has been starting, waiting, stopping or failed;
  `≥` means the phase began before devdeck started. Over a minute in a transient phase
  is highlighted. `exited` is a warning, not a failure: the socket has no exit code, so a
  finished one-shot job looks the same as a crash.
- **HTTP checks.** Every 10 seconds, ports named `http`, `ui` or `web` on ready
  processes get one `GET /` on localhost. The status code shows next to the port; 5xx,
  refused or no reply is red, so "ready but broken" stands out.
- **Notifications.** When a process gives up while devdeck is open, macOS shows a
  notification (the terminal bell over SSH).
- **Logs** come from the attach stream, keep 2,000 lines per process across reconnects
  (devenv replays only the last 50 per stream, so a marker shows where lines may repeat),
  and cut lines longer than 2,000 characters.
- **Pinned stacks** are shared services other stacks use (a common Postgres, tracing).
  They always show, even when stopped, carry a `pinned` label, are named by their own
  folder, and are never stopped by `x`. Set them with `pins` or `DEVDECK_PIN` (a colon-separated list
  of devenv roots); there are none by default.

The socket protocol is internal to devenv and unversioned. devdeck was written against
devenv 2.4 (`devenv-processes/src/manager.rs`) and tolerates unknown phases and fields.
If a devenv upgrade changes it, `devdeck ls` shows the error on the affected stack.

## Configuration

Settings come from `~/.config/devdeck/config.toml` (or `$XDG_CONFIG_HOME`, or
`$DEVDECK_CONFIG`), and `DEVDECK_*` environment variables override the file. Nothing is
required. `devdeck config --init` writes a commented file with every setting, and
`devdeck config` shows what is in effect and where each value came from. Unknown keys
are an error, so a typo is reported instead of silently ignored; a broken file is
reported and the defaults are used. `devdeck config --check` validates the file and
exits 1 if it is broken.

```toml
pins = ["~/code/shared-services"]            # always listed, never stopped by x
stuck_after_secs = 60                       # flag slow starts after this long
open_ports = ["http", "https", "ui", "web"] # which port o and y prefer

[http]
enabled = true
interval_secs = 10
ports = ["http", "ui", "web"]               # port names that get a GET
path = "/"                                  # e.g. "/health"

[logs]
history = 2000                              # lines per process loaded on open
keep = 10000                                # lines per process kept in memory

[groups.work]                               # stacks whose git remote owner is acme
owners = ["acme"]
launch_prefix = ["secrets-tool", "exec", "--"]  # put in front of devenv for up and tasks
[groups.personal]
owners = ["my-github-name"]
```

**Groups** sort stacks by the owner in their checkout's git remote. `devdeck ls --group
work` lists one group, `x` stops only stacks in the selected stack's group, and a
group's `launch_prefix` goes in front of `devenv` whenever devdeck starts one of its
stacks or runs a task, so each group starts under its own credentials.

| Key | Variable | Default |
| --- | --- | --- |
| `pins` | `DEVDECK_PIN` (colon-separated) | none |
| `runtime_dirs` | `DEVDECK_RUNTIME_DIRS` | `/tmp` and `$XDG_RUNTIME_DIR` |
| `devenv` | `DEVDECK_DEVENV` | `devenv` |
| `notify` | `DEVDECK_NOTIFY` | `true` |
| `editor` | `DEVDECK_EDITOR` | empty: `$VISUAL`/`$EDITOR` in the terminal. A command such as `code` or `zed` is started on its own with the folder |
| `notify_via` | `DEVDECK_NOTIFY_VIA` | `auto` (OSC 9 in terminals that show it and over SSH, else the OS; or `osc9`, `system`, `bell`) |
| `worktrees` | `DEVDECK_WORKTREES` | `true` |
| `available` | `DEVDECK_AVAILABLE` | `true` |
| `http.enabled` | `DEVDECK_HTTP` | `true` |
| `stuck_after_secs`, `open_ports`, `http.*`, `logs.*` | | as above |

### Service URLs

Put an optional `devdeck.targets.toml` in the stack's folder, beside `devenv.nix` (or in the
folder bound with `devenv allow`). Each worktree and stack subfolder can have a different
file; profiles in the same folder share it. This doesn't change what your stack or client
connects to. It just shows the destinations you've documented.

```toml
[[targets]]
label = "Backend"
url = "http://localhost:8000/api"

[[targets]]
label = "Sign-in"
url = "https://login.example.test/sign-in"
```

Select a stack and press `u` or click `u URLs`. The list works for stopped stacks too.
Select a row with `j`/`k`, the arrows, or the mouse. Press `o` or click `open URL` to send
that destination to your browser (over SSH, it copies with OSC 52 instead). Selecting a row
doesn't open it. `Esc` closes the list and leaves the dashboard as it was.

Only literal `http://` and `https://` URLs with a host are accepted. Usernames, passwords,
query strings and fragments aren't allowed. Don't put secrets in labels or URL paths.
devdeck reads only this file (a standalone regular file, at most 16 KiB) when you ask for
the list. It doesn't follow file links, expand variables, run project code, probe these
URLs or open them automatically. Invalid entries are skipped; a malformed file is reported
without showing its contents. Check the destination before opening links from repositories
you don't trust.

## Checks

```sh
devenv shell -- cargo test
devenv shell -- cargo clippy --all-targets
devdeck snapshot 118x30             # render one frame as text, read-only
devdeck snapshot 80x16 --picker
```

## Releases

Releases are cut by [Release Please](https://github.com/googleapis/release-please). It keeps a
release pull request open on `main` that bumps the version and writes `CHANGELOG.md` from
[conventional commit](https://www.conventionalcommits.org/) messages (`feat:` bumps the minor
version while devdeck is 0.x, `fix:` the patch). Merging that pull request tags the release,
publishes it, and builds macOS and Linux binaries for it. macOS builds are signed and notarized
when the repository has the signing secrets (`DEVELOPER_ID_P12_BASE64`, `DEVELOPER_ID_P12_PASSWORD`,
`APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `DEVELOPER_TEAM_ID`); without them the binaries are unsigned.

## License

MIT
