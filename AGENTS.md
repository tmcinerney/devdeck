# Working on devdeck

devdeck is a public, MIT-licensed project. Everything committed here, including commit
messages, is public and should make sense to anyone who uses devenv.

- Keep personal and company details out: no home paths, hostnames, employer or project
  names, internal URLs or secrets. Use generic examples (`shop-login/api`, `services`).
- Keep defaults neutral. Machine-specific choices (pinned stacks, editors, ports) belong
  in the user's `config.toml` or their Home Manager `programs.devdeck.settings`.
- Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` before
  committing. Tests must not touch real stacks, the clipboard or the network.
- The skill text (`devdeck skill`) and the shell completions are generated from the clap
  definitions; change those, not copies. A test fails if the skill names a flag that
  doesn't exist.
- macOS signing runs in the release workflow from the `release` environment's secrets;
  never commit certificates, keys or passwords.
- Releases come from Release Please: use conventional commit and PR titles (`feat:`,
  `fix:`), since they become the version bump and changelog. Don't edit CHANGELOG.md,
  the version in Cargo.toml or `nix/release.json` by hand; the release workflow updates
  them (the last through a pin PR that merges itself).

## UI changes: definition of done

A change to what the dashboard shows or how it reacts is done when all of these hold:

- **Render test per key or flow.** Drive the app with keys in `src/ui_render_tests.rs`
  and snapshot the frame with insta. Update snapshots in the same change
  (`cargo insta review`, or `INSTA_UPDATE=always cargo test`) and read the diff: a
  snapshot change nobody looked at is a bug waiting.
- **End-to-end test when it touches the terminal**, a child process or signals (attach,
  an editor, Ctrl-C, resize, quitting): add a case to `tests/e2e.rs`, which runs the real
  binary in tmux (in the devenv shell).
- **Footer, help (`?`), README and skill text agree** on every key.
- **Fits 80x24 and wide.** Nothing important is cut off at 80 columns, and the footer
  never loses its last hints.
- **Works with the mouse on and off.**
- **Colour is never the only signal.** A state also has a glyph or a word (`●`, `◐`,
  `✕`, `○`, "stopped").
- **Coming back keeps state.** After attach, help or full-screen logs, the selection,
  scroll and filters are where they were.
- **The terminal is always restored** on every way out, including errors and Ctrl-C.
- **Ctrl-C never stops a stack.** It leaves devdeck or a child view; it never runs
  `down`, `stop` or `kill`.
- **Show it.** Put a `devdeck snapshot --demo 120x32` frame (or a VHS recording) of the
  changed screen in the PR or commit description.

## Site changes: definition of done

`site/` is the product page, built by `scripts/build-site.mjs` with real
`devdeck snapshot --demo --html` frames. A change to it, to the build script, or to
how the dashboard renders is done when all of these hold:

- **Site tests pass.** `cargo build && node scripts/build-site.mjs`, then in `site/`:
  `npm ci && npx playwright test` (add `SITE_BROWSERS=chromium` where WebKit isn't
  installed; CI runs both). They cover iPhone SE, iPhone 15 and iPad in both
  orientations (WebKit, as on the real devices), a Pixel 7 both ways and a Galaxy Tab
  (Chromium), and 1280 and 1920 desktops in both engines: no sideways page scroll, every frame
  fits its box at 6.5px or more, the tour works by click and arrow keys, copy
  buttons, links, no console errors, and no serious axe accessibility findings.
- **Lighthouse budgets hold.** `npx lhci autorun` in `site/`: performance 0.9+,
  accessibility, SEO 1.0, best practices 0.95+, under 600 KB, LCP under 2.5 s.
- **Pixel snapshots are reviewed.** CI compares every size against
  `site/tests/__screenshots__`. When a change is meant to alter the look, run the
  "Site snapshots" workflow by hand, look at every image it pushes
  to the `site-snapshots` branch, then merge that branch. A snapshot nobody looked at
  is a bug waiting.
- **Show it.** Attach before and after screenshots at a phone and a desktop size to the
  commit or PR description.
- **Check layout changes on a real phone.** Emulation can't reproduce iOS Safari's
  text inflation or toolbar; ask the maintainer to look before calling it done.
- **Light and dark both pass.** The axe check, colour contrast included, runs in both
  colour schemes at every size.
- Nothing deploys unless "Site tests" passes: Site calls it before publishing.
- **Commit site-only work as `docs(site):`, `test(site):` or `ci(site):`**, never
  `fix:` or `feat:`, so it neither bumps the version nor lands in devdeck's changelog.
  (The homepage's release summary also skips any entry scoped `site`.)
