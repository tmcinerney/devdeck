# Devdeck for Orca

See the active local workspace's devenv stacks in Orca's **right sidebar**. The
panel follows worktree switches and lists each matching folder separately. It
shows process phases, restart counts and exposed ports without depending on
colour. Orca's SDK does not support attaching cards to the worktree rows in its
left sidebar.

## Install

Use Orca 1.4.328 or later on macOS or Linux, with devdeck installed on the same
host. Stack controls, Wait and Tasks need a devdeck build that provides
`devdeck stack-action --help`. Released 0.6.2 can still show state but does not
provide this command. Until a release includes it, build devdeck from this
checkout and point **Devdeck executable** to the built binary. The plugin never
falls back to unguarded mutations on an older binary.

From a checkout of this repository:

```sh
orca plugin inspect ./integrations/orca-plugin --json
orca plugin install ./integrations/orca-plugin --json
```

Review Orca's approval prompt and use the exact approval command it prints if
you want to grant the requested access. Open **Devdeck** from the right sidebar's
activity bar. If GUI-launched Orca can't find `devdeck`, set **Devdeck executable**
in Orca's Devdeck plugin settings to the binary's absolute path. Starting a stack
still uses devdeck's configuration, including saved devenv bindings, profiles
and launch prefixes. If devdeck can't find `devenv`, configure its executable in
devdeck rather than adding a shell command to the plugin.

## Use

- Start a stopped stack, start/stop/restart a process, restart every previously
  started process, or shut down a stack. Each mutation requires confirmation
  naming the target and folder. A pinned stack also warns about shared use.
- **Wait**, **Tasks**, and **Run task…** open a terminal tab for the selected
  stack. Wait reports readiness; Tasks lists declared tasks; Run task asks for
  the exact task name and confirmation before running it.
- **Logs** and **Attach** open the selected stack's output or devenv's stack
  view in its workspace. **Dashboard** opens the machine-wide devdeck TUI.
- Port buttons open localhost in the desktop browser. A port is a binding, not a
  health check. Buttons for stopped, never-started, exited and failed processes
  are disabled.
- The visible panel follows `devdeck stream --json`, which publishes a complete
  snapshot when stack state changes. Hiding or closing the panel stops the feed.
  **Refresh stacks** reconnects for a fresh snapshot and can retry after a feed
  error. Older devdeck binaries without `stream` use `devdeck ls --all --json`
  every five seconds while the panel is visible instead.

The feed and the older listing use the same discovery, including stopped stacks
known to `devenv allow` or related running worktrees. The panel doesn't scan for
undeclared folders or look up stacks in SSH, remote or WSL workspaces. A folder
workspace does not absorb nested Git checkouts or linked worktrees. Attach is
unavailable when multiple managers share a folder; exact process actions and
shutdown can still target the selected manager.

Stack actions always run a fresh `devdeck ls --all --json` preflight; the
display feed never authorizes a command.

**Shut down** and **Terminate manager** send only SIGTERM to the confirmed
manager, not to other stacks, with no forced kill or automatic retry. Terminate
is available only for a hung manager. If devdeck can't verify the runtime,
PID and socket peer, it refuses the action. Refresh to see the outcome rather
than treating a signal receipt as proof the stack exited. For a stopped stack,
**Start stack** refuses if discovery now finds a manager. Startup itself is
delegated to `devenv up -d`, which may use a manager started concurrently in
that same folder.

## Access and development

The trusted worker runs devdeck as the local user, without a shell for discovery
and direct stack controls. It doesn't connect to devenv sockets itself. Orca grants
`workspace:read` for active workspace identity, `settings:own` for the optional
executable path, and `terminal:send` for opening terminal tabs with a command;
no typing into existing terminals, settings writes, or secret APIs are used.
Terminal handoff supports POSIX shells and fish.

From the repository root, without installing the plugin:

```sh
orca plugin validate ./integrations/orca-plugin --json
orca plugin test ./integrations/orca-plugin --json
orca plugin check ./integrations/orca-plugin --json
```

The tests use temporary fixtures and the installed Orca SDK's stand-in host; no
live stacks or user settings are touched. To also test a real stream, set
`DEVDECK_ORCA_TEST_STREAM` to the absolute path of a built devdeck with
`stream --json` when running `plugin test`. The test gives that process an
isolated runtime directory, empty config and temporary devenv allow list.

For a desktop-rendered fixture replay,
run the following with Orca's window hidden or minimized:

```sh
orca plugin shot ./integrations/orca-plugin --scenario workspace-dark --width 320 --theme dark --out /tmp/devdeck-orca.png --json
```
