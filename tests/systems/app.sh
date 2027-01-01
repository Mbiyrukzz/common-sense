#!/bin/sh
# Makes the game in `examples/blocks` as an app for Android, and asks Google's own tools what they think of it. They are in the folder
# that `ANDROID_TOOLS` names, or in the newest one of `ANDROID_HOME`, as on GitHub's computers. Without them, this only makes the app.
#
# This needs what `release/android.py`, `release/sdl.py` and `release/system.sh android-arm64` make, and Zig in `PATH`.
set -eu
cd "$(dirname "$0")/../.."
cns="$PWD/${1:-target/debug/cns}"
try=$(mktemp -d)
trap 'rm -rf "$try"' EXIT

# The key is only for this, and the second app has the same one.
XDG_CONFIG_HOME="$try"
export XDG_CONFIG_HOME
(cd examples/blocks && "$cns" build --native --for android-arm64 -o "$try/blocks.apk") > "$try/said"
grep -qF "made a key for your apps: $try/cns/android.pem" "$try/said"
(cd examples/blocks && "$cns" build --native --for android-arm64 -o "$try/again.apk") > "$try/said"
[ "$(cat "$try/said")" = "wrote $try/again.apk" ]

tools=${ANDROID_TOOLS:-$(find "${ANDROID_HOME:-/nowhere}/build-tools" -mindepth 1 -maxdepth 1 2> /dev/null | sort -V | tail -1)}
[ -x "$tools/aapt2" ] || { echo "android-arm64: made an app, but Google's tools are not here to look at it"; exit 0; }

verify() { java -jar "$tools/lib/apksigner.jar" verify --verbose --print-certs "$1"; }
verify "$try/blocks.apk" > "$try/signed"
grep -qF "Verified using v2 scheme (APK Signature Scheme v2): true" "$try/signed"
if grep WARNING "$try/signed"; then exit 1; fi
signer() { grep "certificate SHA-256" "$1"; }
verify "$try/again.apk" > "$try/signed-again"
[ "$(signer "$try/signed")" = "$(signer "$try/signed-again")" ]
# One other byte in the program is enough.
python3 - "$try/blocks.apk" "$try/broken.apk" <<'END'
import sys
data = bytearray(open(sys.argv[1], "rb").read())
data[data.index(b"\x7fELF") + 5000] ^= 1
open(sys.argv[2], "wb").write(data)
END
if verify "$try/broken.apk" > /dev/null 2>&1; then echo "a broken app is fine for apksigner"; exit 1; fi

"$tools/zipalign" -c -P 16 4 "$try/blocks.apk"
"$tools/aapt2" dump badging "$try/blocks.apk" > "$try/about"
for line in \
    "package: name='org.example.blocks' versionCode=" \
    "minSdkVersion:'29'" \
    "targetSdkVersion:'35'" \
    "application-label:'Blocks'" \
    "launchable-activity: name='org.libsdl.app.SDLActivity'" \
    "leanback-launchable-activity: name='org.libsdl.app.SDLActivity'" \
    "uses-feature-not-required: name='android.hardware.touchscreen'" \
    "native-code: 'arm64-v8a'"; do
    grep -qF "$line" "$try/about" || { echo "aapt2 does not find: $line"; cat "$try/about"; exit 1; }
done
if grep "uses-permission" "$try/about"; then echo "the game does not need this"; exit 1; fi
echo "android-arm64: Google's tools accept the app"
