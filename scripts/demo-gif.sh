#!/usr/bin/env bash
# Regenerate docs/demo.gif: a short tour of the dashboard over made-up stacks
# (`devdeck snapshot --demo`). Needs Node 22+, Google Chrome and ffmpeg.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# keys pressed from a fresh start, and how long the frame stays up (seconds)
frames=(
  ""                 2.2
  "A"                2.2
  "A]"               2.6
  "]"                1.6
  $']\n\n'           0.8
  $']\n\nk'          0.35
  $']\n\nkk'         0.35
  $']\n\nkkk'        1.4
  $']\n\nkkkV'       0.5
  $']\n\nkkkVj'      0.35
  $']\n\nkkkVjj'     1.8
  "?"                2.6
)
args=()
: >"$tmp/list.txt"
for ((i = 0; i < ${#frames[@]}; i += 2)); do
  n=$((i / 2))
  ./target/debug/devdeck snapshot 124x26 --demo --keys "${frames[i]}" --html >"$tmp/$n.frag"
  args+=("$tmp/$n.frag" "$tmp/$n.png")
  printf "file '%s'\nduration %s\n" "$tmp/$n.png" "${frames[i + 1]}" >>"$tmp/list.txt"
done
# The concat demuxer ignores the last duration unless the last file repeats.
printf "file '%s'\n" "$tmp/$n.png" >>"$tmp/list.txt"
node scripts/render-screenshots.mjs "${args[@]}" >/dev/null
ffmpeg -loglevel error -y -f concat -safe 0 -i "$tmp/list.txt" \
  -vf "scale=1100:-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none" \
  -loop 0 docs/demo.gif
ls -la docs/demo.gif
