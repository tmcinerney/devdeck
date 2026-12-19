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
