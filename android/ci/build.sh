#!/usr/bin/env bash
# Bygger APK'en. Kaldes af .github/workflows/android.yml.
# Al logik ligger her, så workflow-filen sjældent skal ændres.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

# NDK: GitHub-runneren sætter ANDROID_NDK_LATEST_HOME / ANDROID_NDK_ROOT.
export ANDROID_NDK_HOME="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_HOME:-}}}"
if [ -z "$ANDROID_NDK_HOME" ]; then
  echo "Fandt ingen Android NDK" >&2; exit 1
fi
echo "NDK: $ANDROID_NDK_HOME"

rustup target add aarch64-linux-android
command -v cargo-ndk >/dev/null || cargo install cargo-ndk --locked

cd "$ROOT/android/rust"
cargo test --release
cargo ndk -t arm64-v8a --platform 28 -o ../app/src/main/jniLibs build --release

cd "$ROOT/android"
chmod +x gradlew
./gradlew --no-daemon assembleRelease
cp app/build/outputs/apk/release/app-release.apk "$ROOT/aula-overblik.apk"
echo "APK: $ROOT/aula-overblik.apk"
