#!/usr/bin/env bash
# Regenerate docs/*.png from made-up stacks (`devdeck snapshot --demo`), so no real
# project ever appears. Needs Node 22+ and Google Chrome (or CHROME=/path/to/chrome).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q
tmp=$(mktemp -d)
./target/debug/devdeck snapshot 124x26 --demo --keys A --html >"$tmp/hero.frag"
./target/debug/devdeck snapshot 124x22 --demo --keys ']' --html >"$tmp/failing.frag"
node scripts/render-screenshots.mjs \
  "$tmp/hero.frag" docs/hero.png \
  "$tmp/failing.frag" docs/failing-stack.png
rm -rf "$tmp"
