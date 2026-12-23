#!/usr/bin/env bash
# Install and check the user-level Android build toolchain for readyourvid.
# Everything lives under $HOME/.local/android-toolchain unless ANDROID_TOOLCHAIN_DIR is set.
# No sudo is required. Run "setup" once, then source env.sh or use scripts/build-android.sh.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

TOOLCHAIN_ROOT="${ANDROID_TOOLCHAIN_DIR:-$HOME/.local/android-toolchain}"
SDK_ROOT="$TOOLCHAIN_ROOT/android-sdk"
DOWNLOADS_DIR="$TOOLCHAIN_ROOT/downloads"

# Pinned toolchain versions. Update these together and re-run setup.
JDK_VERSION="17.0.21.1+2"
JDK_URL="https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1%2B2/OpenJDK17U-jdk_x64_linux_hotspot_17.0.21.1_2.tar.gz"
JDK_SHA256="0b0ac5eab6db6abaec68c9913bcddb31321e5da411c45073d520d9c125e6f7b4"

CMDLINE_TOOLS_BUILD="17093898"
CMDLINE_TOOLS_URL="https://dl.google.com/android/repository/commandlinetools-linux-${CMDLINE_TOOLS_BUILD}_latest.zip"
CMDLINE_TOOLS_SHA1="004febf4fc1c08a429c3a8bb9811ce5b48c69652"

ANDROID_PLATFORM="android-36"
ANDROID_BUILD_TOOLS="36.0.0"
ANDROID_NDK_VERSION="28.2.13676358"

PYTHON_VERSION="3.13.18"
PYTHON_BUILD_TAG="20261215"
PYTHON_URL="https://github.com/astral-sh/python-build-standalone/releases/download/${PYTHON_BUILD_TAG}/cpython-${PYTHON_VERSION}%2B${PYTHON_BUILD_TAG}-x86_64-unknown-linux-gnu-install_only.tar.gz"
PYTHON_SHA256="f047c0214cc4e037b2189b0d48be9e499bb51d8342fe981d4584b2e1414f9740"

GRADLE_VERSION="8.14.9"
GRADLE_URL="https://services.gradle.org/distributions/gradle-${GRADLE_VERSION}-bin.zip"
GRADLE_SHA256="a74b0d619ee5e00f660528209c00d653b176ff2bdd98f449573c5817c74cb8ff"

CARGO_NDK_VERSION="4.1.2"
RUST_ANDROID_TARGET="aarch64-linux-android"

log() {
    printf '[android-toolchain] %s\n' "$*"
}

die() {
    printf '[android-toolchain] error: %s\n' "$*" >&2
    exit 1
}

require_command() {
    command -v "$1" >/dev/null 2>&1 || die "missing required host command: $1"
}

download_verified() {
    local url="$1"
    local dest="$2"
    local algorithm="$3"
    local expected="$4"

    if [ -f "$dest" ]; then
        local actual
        actual="$("${algorithm}sum" "$dest" | awk '{print $1}')"
        if [ "$actual" = "$expected" ]; then
            return 0
        fi
        log "checksum mismatch for cached $(basename "$dest"), downloading again"
        rm -f "$dest"
    fi

    mkdir -p "$(dirname "$dest")"
    log "downloading $(basename "$dest")"
    local tmp="${dest}.part"
    curl -fL --retry 3 --retry-delay 2 -o "$tmp" "$url"
    local actual
    actual="$("${algorithm}sum" "$tmp" | awk '{print $1}')"
    if [ "$actual" != "$expected" ]; then
        rm -f "$tmp"
        die "checksum mismatch for $url: expected $expected, got $actual"
    fi
    mv "$tmp" "$dest"
}

install_jdk() {
    local jdk_dir="$TOOLCHAIN_ROOT/jdk"
    if [ -x "$jdk_dir/bin/javac" ]; then
        return 0
    fi
    require_command tar
    local archive="$DOWNLOADS_DIR/temurin-${JDK_VERSION}.tar.gz"
    download_verified "$JDK_URL" "$archive" sha256 "$JDK_SHA256"
    log "installing Temurin JDK $JDK_VERSION"
    rm -rf "$jdk_dir"
    mkdir -p "$jdk_dir"
    tar -xzf "$archive" -C "$jdk_dir" --strip-components=1
    [ -x "$jdk_dir/bin/javac" ] || die "JDK extraction did not produce bin/javac"
}

install_python() {
    local python_dir="$TOOLCHAIN_ROOT/python"
    local python_bin="$python_dir/bin/python3.13"
    if [ -x "$python_bin" ]; then
        return 0
    fi
    require_command tar
    local archive="$DOWNLOADS_DIR/cpython-${PYTHON_VERSION}-x86_64-unknown-linux-gnu-install_only.tar.gz"
    download_verified "$PYTHON_URL" "$archive" sha256 "$PYTHON_SHA256"
    log "installing CPython $PYTHON_VERSION (build Python for Chaquopy)"
    rm -rf "$python_dir"
    mkdir -p "$python_dir"
    tar -xzf "$archive" -C "$python_dir" --strip-components=1
    [ -x "$python_bin" ] || die "Python extraction did not produce bin/python3.13"
    if ! "$python_bin" -m pip --version >/dev/null 2>&1; then
        log "bootstrapping pip in build Python"
        "$python_bin" -m ensurepip --upgrade
    fi
}

install_gradle() {
    local gradle_dir="$TOOLCHAIN_ROOT/gradle"
    if [ -x "$gradle_dir/bin/gradle" ]; then
        return 0
    fi
    require_command unzip
    local archive="$DOWNLOADS_DIR/gradle-${GRADLE_VERSION}-bin.zip"
    download_verified "$GRADLE_URL" "$archive" sha256 "$GRADLE_SHA256"
    log "installing Gradle $GRADLE_VERSION"
    rm -rf "$gradle_dir"
    local tmp="$TOOLCHAIN_ROOT/gradle-extract"
    rm -rf "$tmp"
    mkdir -p "$tmp"
    unzip -q "$archive" -d "$tmp"
    mv "$tmp/gradle-${GRADLE_VERSION}" "$gradle_dir"
    rm -rf "$tmp"
    [ -x "$gradle_dir/bin/gradle" ] || die "Gradle extraction did not produce bin/gradle"
}

install_cmdline_tools() {
    local tools_dir="$SDK_ROOT/cmdline-tools/latest"
    if [ -x "$tools_dir/bin/sdkmanager" ]; then
        return 0
    fi
    require_command unzip
    local archive="$DOWNLOADS_DIR/commandlinetools-linux-${CMDLINE_TOOLS_BUILD}_latest.zip"
    download_verified "$CMDLINE_TOOLS_URL" "$archive" sha1 "$CMDLINE_TOOLS_SHA1"
    log "installing Android command-line tools build $CMDLINE_TOOLS_BUILD"
    mkdir -p "$SDK_ROOT/cmdline-tools"
    rm -rf "$tools_dir"
    local tmp="$TOOLCHAIN_ROOT/cmdline-tools-extract"
    rm -rf "$tmp"
    mkdir -p "$tmp"
    unzip -q "$archive" -d "$tmp"
    mv "$tmp/cmdline-tools" "$tools_dir"
    rm -rf "$tmp"
    [ -x "$tools_dir/bin/sdkmanager" ] || die "command-line tools extraction did not produce bin/sdkmanager"
}

install_sdk_packages() {
    export JAVA_HOME="$TOOLCHAIN_ROOT/jdk"
    export ANDROID_HOME="$SDK_ROOT"
    export ANDROID_SDK_ROOT="$SDK_ROOT"
    export PATH="$JAVA_HOME/bin:$SDK_ROOT/cmdline-tools/latest/bin:$PATH"

    local sdkmanager="$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager"
    [ -x "$sdkmanager" ] || die "sdkmanager not installed"

    log "accepting Android SDK licenses"
    set +o pipefail
    yes | "$sdkmanager" --sdk_root="$SDK_ROOT" --licenses >/dev/null
    set -o pipefail

    log "installing SDK packages: platform-tools, platforms;$ANDROID_PLATFORM, build-tools;$ANDROID_BUILD_TOOLS, ndk;$ANDROID_NDK_VERSION"
    "$sdkmanager" --sdk_root="$SDK_ROOT" --install \
        "platform-tools" \
        "platforms;$ANDROID_PLATFORM" \
        "build-tools;$ANDROID_BUILD_TOOLS" \
        "ndk;$ANDROID_NDK_VERSION" >/dev/null
}

install_rust_android() {
    export PATH="$HOME/.cargo/bin:$PATH"
    require_command rustup
    require_command cargo
    (
        cd "$REPO_ROOT"
        log "adding Rust target $RUST_ANDROID_TARGET"
        rustup target add "$RUST_ANDROID_TARGET"
    )
    if ! cargo ndk --version 2>/dev/null | grep -q " ${CARGO_NDK_VERSION}$"; then
        log "installing cargo-ndk $CARGO_NDK_VERSION"
        cargo install cargo-ndk --version "$CARGO_NDK_VERSION" --locked --force
    fi
}

write_env_file() {
    local env_file="$TOOLCHAIN_ROOT/env.sh"
    mkdir -p "$TOOLCHAIN_ROOT"
    cat >"$env_file" <<EOF
# Generated by scripts/android-toolchain.sh. Source this file before Android builds.
export ANDROID_TOOLCHAIN_ROOT="$TOOLCHAIN_ROOT"
export JAVA_HOME="$TOOLCHAIN_ROOT/jdk"
export ANDROID_HOME="$SDK_ROOT"
export ANDROID_SDK_ROOT="$SDK_ROOT"
export ANDROID_NDK_HOME="$SDK_ROOT/ndk/$ANDROID_NDK_VERSION"
export READYOURVID_BUILD_PYTHON="$TOOLCHAIN_ROOT/python/bin/python3.13"
export ANDROID_BUILD_TOOLS_VERSION="$ANDROID_BUILD_TOOLS"
export ANDROID_PLATFORM_VERSION="$ANDROID_PLATFORM"
export ANDROID_NDK_VERSION="$ANDROID_NDK_VERSION"
export PATH="$TOOLCHAIN_ROOT/jdk/bin:$SDK_ROOT/cmdline-tools/latest/bin:$SDK_ROOT/platform-tools:$TOOLCHAIN_ROOT/python/bin:$TOOLCHAIN_ROOT/gradle/bin:\$HOME/.cargo/bin:\$PATH"
EOF
    log "wrote $env_file"
}

write_local_properties() {
    if [ -d "$REPO_ROOT/android" ]; then
        printf 'sdk.dir=%s\n' "$SDK_ROOT" >"$REPO_ROOT/android/local.properties"
        log "wrote $REPO_ROOT/android/local.properties"
    fi
}

setup() {
    require_command curl
    require_command awk
    require_command sha256sum
    require_command sha1sum
    mkdir -p "$TOOLCHAIN_ROOT" "$DOWNLOADS_DIR"
    install_jdk
    install_python
    install_gradle
    install_cmdline_tools
    install_sdk_packages
    install_rust_android
    write_env_file
    write_local_properties
    log "setup complete"
    check
}

check() {
    local failures=0
    local env_file="$TOOLCHAIN_ROOT/env.sh"
    local jdk_bin="$TOOLCHAIN_ROOT/jdk/bin/java"
    local python_bin="$TOOLCHAIN_ROOT/python/bin/python3.13"
    local gradle_bin="$TOOLCHAIN_ROOT/gradle/bin/gradle"
    local sdkmanager="$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager"
    local platform_dir="$SDK_ROOT/platforms/$ANDROID_PLATFORM"
    local build_tools_dir="$SDK_ROOT/build-tools/$ANDROID_BUILD_TOOLS"
    local ndk_dir="$SDK_ROOT/ndk/$ANDROID_NDK_VERSION"

    report() {
        local label="$1"
        local value="$2"
        printf '%-22s %s\n' "$label" "$value"
    }

    report "toolchain root" "$TOOLCHAIN_ROOT"
    if [ -f "$env_file" ]; then
        report "env helper" "$env_file"
    else
        report "env helper" "MISSING ($env_file)"
        failures=$((failures + 1))
    fi

    if [ -x "$jdk_bin" ]; then
        report "java" "$("$jdk_bin" -version 2>&1 | head -1) ($TOOLCHAIN_ROOT/jdk)"
    else
        report "java" "MISSING ($jdk_bin)"
        failures=$((failures + 1))
    fi

    if [ -x "$python_bin" ]; then
        report "build python" "$("$python_bin" --version) ($TOOLCHAIN_ROOT/python)"
    else
        report "build python" "MISSING ($python_bin)"
        failures=$((failures + 1))
    fi

    if [ -x "$gradle_bin" ]; then
        local gradle_version
        gradle_version="$(JAVA_HOME="$TOOLCHAIN_ROOT/jdk" PATH="$TOOLCHAIN_ROOT/jdk/bin:$PATH" "$gradle_bin" --version 2>/dev/null | awk '/^Gradle / {print $1, $2; exit}')"
        report "gradle" "${gradle_version:-unknown version} ($TOOLCHAIN_ROOT/gradle)"
    else
        report "gradle" "MISSING ($gradle_bin)"
        failures=$((failures + 1))
    fi

    if [ -x "$sdkmanager" ]; then
        report "cmdline-tools" "$TOOLCHAIN_ROOT/android-sdk/cmdline-tools/latest"
    else
        report "cmdline-tools" "MISSING ($sdkmanager)"
        failures=$((failures + 1))
    fi

    for path in "$platform_dir" "$build_tools_dir" "$ndk_dir" "$SDK_ROOT/platform-tools"; do
        if [ -d "$path" ]; then
            report "sdk component" "$path"
        else
            report "sdk component" "MISSING ($path)"
            failures=$((failures + 1))
        fi
    done

    export PATH="$HOME/.cargo/bin:$PATH"
    if command -v rustup >/dev/null 2>&1 && (cd "$REPO_ROOT" && rustup target list --installed 2>/dev/null | grep -qx "$RUST_ANDROID_TARGET"); then
        report "rust target" "$RUST_ANDROID_TARGET"
    else
        report "rust target" "MISSING ($RUST_ANDROID_TARGET)"
        failures=$((failures + 1))
    fi

    if command -v cargo-ndk >/dev/null 2>&1 || cargo ndk --version >/dev/null 2>&1; then
        report "cargo-ndk" "$(cargo ndk --version 2>/dev/null)"
    else
        report "cargo-ndk" "MISSING ($CARGO_NDK_VERSION)"
        failures=$((failures + 1))
    fi

    if [ "$failures" -ne 0 ]; then
        printf '[android-toolchain] check failed: %s missing item(s)\n' "$failures" >&2
        return 1
    fi
    log "check passed"
}

usage() {
    cat <<EOF
Usage: scripts/android-toolchain.sh [setup|check]

  setup   Download and install the pinned user-level toolchain under
          \${ANDROID_TOOLCHAIN_DIR:-\$HOME/.local/android-toolchain}, write env.sh,
          and write android/local.properties. Safe to re-run.
  check   Verify the installed toolchain and print versions and paths.
EOF
}

case "${1:-setup}" in
    setup) setup ;;
    check) check ;;
    -h|--help|help) usage ;;
    *) usage >&2; exit 2 ;;
esac
