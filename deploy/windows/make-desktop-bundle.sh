#!/usr/bin/env bash
# Builds hive-desktop.exe and its net helper for Windows on this host and puts them, the
# installer script and the settings in one folder for the captain's sitting at the PC
# (docs/desktop/install.md).
#
#   deploy/windows/make-desktop-bundle.sh <out-dir> [origin]
#
# origin: the desk's https origin, the one the iPad opens (default: $HIVE_GATEWAY_ORIGIN).
# The settings' rp_id is its host name. A desktop-settings.json already in the folder is
# kept (the captain may have edited its app list there): only its origin and rp_id are
# set. The shipped settings are written only when the folder has none. Nothing is run or
# installed on Windows: the folder can be on the Windows side (/mnt/c/...) only so the
# captain can reach it there.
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

mkdir -p "$out"
out=$(cd "$out" && pwd)
programs=(hive-desktop.exe hive-desktop-net.exe)

# The release build, default features only: never insecure-dev (protocol.md 13). Both
# programs or no bundle: the agent cannot open a session without its net helper
# (protocol.md, the net helper rights).
(
  cd "$root/desktop"
  cargo xwin build --release --locked -p hive-desktop-agent -p hive-desktop-net --target "$target"
  for p in "${programs[@]}"; do cp "${CARGO_TARGET_DIR:-target}/$target/release/$p" "$out/$p"; done
)
cp "$here/HiveDesktop.ps1" "$out/HiveDesktop.ps1"
python3 - "$here/desktop-settings.json" "$out/desktop-settings.json" "$origin" "$host" <<'PY'
import json, os, sys
shipped, dst, origin, host = sys.argv[1:]
src = dst if os.path.exists(dst) else shipped
with open(src, encoding="utf-8-sig") as f:
    s = json.load(f)
if not isinstance(s, dict):
    sys.exit(f"make-desktop-bundle: {src} is not a JSON object")
s["origin"], s["rp_id"] = origin, host
with open(dst, "w", encoding="utf-8", newline="\r\n") as f:
    json.dump(s, f, indent=2)
    f.write("\n")
PY
(cd "$out" && sha256sum "${programs[@]}" HiveDesktop.ps1 desktop-settings.json > SHA256SUMS)
echo "bundle: $out"
cat "$out/SHA256SUMS"
