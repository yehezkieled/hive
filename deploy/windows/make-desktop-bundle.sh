#!/usr/bin/env bash
# Builds hive-desktop.exe and its net helper for Windows on this host and puts them, the
# installer script and the settings in one folder for the captain's sitting at the PC
# (docs/desktop/install.md).
#
#   deploy/windows/make-desktop-bundle.sh <out-dir> [origin]
#
# origin: the desk's https origin, the one the iPad opens (default: $HIVE_GATEWAY_ORIGIN).
# The settings' rp_id is its host name. Nothing is run or installed on Windows: the folder
# can be on the Windows side (/mnt/c/...) only so the captain can reach it there.
set -euo pipefail

out=${1:?usage: make-desktop-bundle.sh <out-dir> [origin]}
origin=${2:-${HIVE_GATEWAY_ORIGIN:-}}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
target=x86_64-pc-windows-msvc

if [[ ! $origin =~ ^https://([a-z0-9.-]+)(:[0-9]{1,5})?$ ]]; then
  echo "make-desktop-bundle: origin must be https://<host>[:port], got '$origin'" >&2
  exit 2
fi
host=${BASH_REMATCH[1]}

# The release build, default features only: never insecure-dev (protocol.md 13). The net
# helper (protocol.md, the net helper rights) is built with it once its crate is in the workspace.
packages=(-p hive-desktop-agent)
programs=(hive-desktop.exe)
if [[ -f "$root/desktop/crates/net/Cargo.toml" ]]; then
  packages+=(-p hive-desktop-net)
  programs+=(hive-desktop-net.exe)
else
  echo "make-desktop-bundle: no net helper crate yet: the bundle installs, but cannot open a session" >&2
fi
(cd "$root/desktop" && cargo xwin build --release --locked "${packages[@]}" --target "$target")

mkdir -p "$out"
rm -f "$out/hive-desktop-net.exe"
for p in "${programs[@]}"; do cp "$root/desktop/target/$target/release/$p" "$out/$p"; done
cp "$here/HiveDesktop.ps1" "$out/HiveDesktop.ps1"
python3 - "$here/desktop-settings.json" "$out/desktop-settings.json" "$origin" "$host" <<'PY'
import json, sys
src, dst, origin, host = sys.argv[1:]
s = json.load(open(src, encoding="utf-8"))
s["origin"], s["rp_id"] = origin, host
with open(dst, "w", encoding="utf-8", newline="\r\n") as f:
    json.dump(s, f, indent=2)
    f.write("\n")
PY
(cd "$out" && sha256sum "${programs[@]}" HiveDesktop.ps1 desktop-settings.json > SHA256SUMS)
echo "bundle: $out"
cat "$out/SHA256SUMS"
