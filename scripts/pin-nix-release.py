#!/usr/bin/env python3
"""Point nix/release.json at a devdeck release: its version and each archive's hash.

    scripts/pin-nix-release.py v0.2.0

Reads the .sha256 files published with the release, so nothing is downloaded twice.
Releases from v0.2.0 ship one universal macOS archive; older ones had one per arch.
"""
import base64
import json
import pathlib
import sys
import urllib.request

tag = sys.argv[1]
if not tag.startswith("v"):
    sys.exit(f"expected a tag like v0.2.0, got {tag!r}")
path = pathlib.Path(__file__).resolve().parent.parent / "nix" / "release.json"
release = json.loads(path.read_text())
base = f"https://github.com/tmcinerney/devdeck/releases/download/{tag}"
TARGETS = {
    "aarch64-darwin": "universal-apple-darwin",
    "x86_64-darwin": "universal-apple-darwin",
    "x86_64-linux": "x86_64-unknown-linux-gnu",
    "aarch64-linux": "aarch64-unknown-linux-gnu",
}


def fetch(url):
    return urllib.request.urlopen(url).read().decode().split()[0]


hashes = {}
for system, target in TARGETS.items():
    url = f"{base}/devdeck-{tag}-{target}.tar.gz.sha256"
    hex_digest = fetch(url)
    if len(hex_digest) != 64:
        sys.exit(f"bad checksum at {url}")
    hashes[system] = "sha256-" + base64.b64encode(bytes.fromhex(hex_digest)).decode()
release["version"] = tag[1:]
release["targets"] = TARGETS
release["hashes"] = hashes
path.write_text(json.dumps(release, indent=2) + "\n")
print(f"nix/release.json -> {tag}")
