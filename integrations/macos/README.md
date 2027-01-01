# devdeck menu bar for macOS

An opt-in menu-bar companion. It doesn't change how `devdeck` is installed, start at login, or start or stop stacks.

## Build and run

Requirements: macOS 13 or newer, Swift 6 (Xcode 16 or newer or the corresponding Command Line Tools), and a `devdeck` build with `stream --json` (#34) and `stack-action` (#32) for live use. The Swift package has no third-party dependencies. From the repo root:

```sh
swift build --package-path integrations/macos
swift test --package-path integrations/macos
swift run --package-path integrations/macos DevdeckMenu --demo
```

Click the stack or warning icon in the macOS menu bar. Add `--show` after `--demo` to open the popover on launch. Demo mode uses fixed sample stacks and simulates actions: no CLI child, real stacks, clipboard, or browser. Quit from the popover or press Ctrl-C in the launching terminal.

For live use, launch it from a terminal that has `devdeck` on `PATH`:

```sh
swift run --package-path integrations/macos DevdeckMenu
```

Or select a specific build (also useful if the desired binary is not on `PATH`):

```sh
DEVDECK_BIN=/absolute/path/to/devdeck swift run --package-path integrations/macos DevdeckMenu
```

## Actions and connection

- **Restart** asks for confirmation and sends the current manager's root, runtime path and PID to `devdeck stack-action restart`. If any changed, choose the process again. There is no fallback to name-based restart on older binaries.
- **Copy Logs** puts up to 100 recent lines from the selected process on the clipboard. It only updates the clipboard after a successful, bounded read from `devdeck logs` scoped to the runtime path.
- **Open URL** opens an advertised port of a ready process at `http://localhost:<port>` in the default browser.
- The warning triangle and “gave up” label mean a process stopped retrying. Stopped stacks and cleanly exited processes aren't failures.

The companion reads complete version 1 snapshots from `devdeck stream --json`, including empty ones. If the stream drops, the last view can remain visible, but its actions are disabled until a fresh snapshot arrives. Transient failures retry with backoff. A missing/old binary or incompatible version gives an error with next steps. The app doesn't read devdeck's sockets, fetch anything, or run commands through a shell. Quitting cancels and reaps its CLI children without stopping stacks.
