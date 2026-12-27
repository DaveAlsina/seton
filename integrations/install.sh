#!/bin/sh
# Packages Seton's browser extension and Zotero plugin, and registers
# `seton native-host` with Zen, Firefox, Chrome and Chromium (current user only).
# Usage: integrations/install.sh [path/to/seton]
set -eu

chrome_id=idnmbbnlpjcabhamclogalembkldammm
here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}/seton-integrations
config=${XDG_CONFIG_HOME:-$HOME/.config}
seton=$(realpath -e "${1:-$(command -v seton)}")
[ -x "$seton" ] || { echo "not executable: $seton" >&2; exit 1; }

# Build beside the old copy, so a failure leaves a working install in place.
mkdir -p "$(dirname "$data")"
stage=$(mktemp -d "$data.XXXXXX")
trap 'rm -rf "$stage"' EXIT
chmod 755 "$stage"

python3 -I - "$here" "$stage" "$data" "$config" "$seton" "$chrome_id" <<'PY'
import json, pathlib, shlex, shutil, sys, zipfile

here, stage, data, config = map(pathlib.Path, sys.argv[1:5])
seton, chrome_id = sys.argv[5:]


def pack(root, out):
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(p for p in root.rglob("*") if p.is_file()):
            archive.write(path, path.relative_to(root))


for target in ("chrome", "firefox"):
    root = stage / target
    shutil.copytree(here / "browser", root, ignore=shutil.ignore_patterns("manifest.*"))
    shutil.copy(here / "browser" / f"manifest.{target}.json", root / "manifest.json")
pack(stage / "firefox", stage / "seton-capture.xpi")
shutil.rmtree(stage / "firefox")
pack(here / "zotero", stage / "seton-zotero.xpi")

# Browsers run a manifest's path without arguments, so give them a launcher.
launcher = stage / "native-host"
launcher.write_text(f"#!/bin/sh\nexec {shlex.quote(seton)} native-host\n")
launcher.chmod(0o755)

if data.exists():
    shutil.rmtree(data)
shutil.copytree(stage, data)


def register(directory, key, caller):
    directory.mkdir(parents=True, exist_ok=True)
    manifest = {
        "name": "com.seton.capture",
        "description": "Links highlighted text to Seton notes",
        "path": str(data / "native-host"),
        "type": "stdio",
        key: [caller],
    }
    (directory / "com.seton.capture.json").write_text(json.dumps(manifest, indent=2) + "\n")


home = pathlib.Path.home()
register(home / ".mozilla/native-messaging-hosts", "allowed_extensions", "capture@seton.app")
for browser in ("google-chrome", "chromium"):
    if (config / browser).is_dir():
        origin = f"chrome-extension://{chrome_id}/"
        register(config / browser / "NativeMessagingHosts", "allowed_origins", origin)
PY

cat <<DONE
Registered the native host for $seton. To finish:

  Zen/Firefox  open $data/seton-capture.xpi in the browser and accept
  Chrome       chrome://extensions > Developer mode > Load unpacked > $data/chrome
  Zotero       Tools > Plugins > gear > Install Plugin From File > $data/seton-zotero.xpi
DONE
