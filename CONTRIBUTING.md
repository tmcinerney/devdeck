# Contributing

Bug reports and ideas are welcome as issues. For a change larger than a small fix,
open an issue first so we can agree on the approach.

To work on devdeck you need Rust (or Nix: `nix develop`) and devenv 2.4 or later to
try it against real stacks. Before opening a pull request, run:

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

Tests must not touch real stacks, the clipboard or the network. `devdeck snapshot
--demo` renders the dashboard from made-up stacks, which is handy for checking a UI
change, and `scripts/screenshots.sh` regenerates the README images.

Keep examples generic and defaults neutral: machine-specific choices belong in a
user's config. Commits on `main` must be signed, and history is kept linear.

Pull request titles use [conventional commits](https://www.conventionalcommits.org/)
(`feat: …`, `fix: …`, `docs: …`), since squash merges make the title the commit message
and Release Please builds the changelog and version bump from it.
