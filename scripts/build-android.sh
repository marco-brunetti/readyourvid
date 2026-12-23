#!/usr/bin/env bash
# Build the Read Your Vid Android debug APK.
# Sources the user-level toolchain env, builds the Rust cdylib with cargo-ndk,
# runs the Gradle debug build, and prints the APK path.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
TOOLCHAIN_ROOT="${ANDROID_TOOLCHAIN_DIR:-$HOME/.local/android-toolchain}"
ENV_FILE="$TOOLCHAIN_ROOT/env.sh"

RUST_ABI="arm64-v8a"
RUST_API_LEVEL="24"
JNI_LIBS_RELATIVE="android/app/src/main/jniLibs"
GRADLE_DIR="$REPO_ROOT/android"
APK_PATH="$GRADLE_DIR/app/build/outputs/apk/debug/app-debug.apk"

log() {
    printf '[build-android] %s\n' "$*"
}

die() {
    printf '[build-android] error: %s\n' "$*" >&2
    exit 2
}

if [ ! -f "$ENV_FILE" ]; then
    die "toolchain env not found at $ENV_FILE. Run scripts/android-toolchain.sh setup first."
fi
# shellcheck disable=SC1090
source "$ENV_FILE"

for command in cargo cargo-ndk java; do
    command -v "$command" >/dev/null 2>&1 || die "missing tool: $command. Run scripts/android-toolchain.sh setup and source $ENV_FILE."
done

[ -n "${ANDROID_NDK_HOME:-}" ] && [ -d "$ANDROID_NDK_HOME" ] || die "ANDROID_NDK_HOME is not set or missing: ${ANDROID_NDK_HOME:-unset}"
[ -x "$GRADLE_DIR/gradlew" ] || die "Gradle wrapper not found at $GRADLE_DIR/gradlew"
[ -f "$GRADLE_DIR/app/build.gradle.kts" ] || die "Gradle app build file not found at $GRADLE_DIR/app/build.gradle.kts"

cd "$REPO_ROOT"

log "building Rust cdylib for $RUST_ABI (API $RUST_API_LEVEL)"
cargo ndk \
    -t "$RUST_ABI" \
    -P "$RUST_API_LEVEL" \
    -o "$JNI_LIBS_RELATIVE" \
    build --locked --release --lib

RUST_LIB="$REPO_ROOT/$JNI_LIBS_RELATIVE/$RUST_ABI/libreadyourvid.so"
if [ ! -f "$RUST_LIB" ]; then
    die "Rust build did not produce $RUST_LIB"
fi
log "Rust library: $RUST_LIB"

log "running Gradle assembleDebug"
cd "$GRADLE_DIR"
./gradlew --no-daemon assembleDebug -PskipRustAndroid=true

if [ ! -f "$APK_PATH" ]; then
    die "Gradle finished without producing $APK_PATH"
fi

log "APK: $APK_PATH"
ls -lh "$APK_PATH"
