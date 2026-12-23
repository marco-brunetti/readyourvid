#!/usr/bin/env bash
# software-lab: template-owned
#
# Run the checks configured in .agents/verify.json.
# Verbs: run (default), status, detect, where.
# Exit codes: 0 success, 1 verification failure, 2 setup or usage error.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# In the lab the helpers live in scripts/lib. In an attached project they live
# under .agents/bin so the project's own scripts/ folder stays clean.
LIB_DIR="$SCRIPT_DIR/lib"
if [ ! -d "$LIB_DIR" ]; then
    LIB_DIR="$SCRIPT_DIR/../.agents/bin"
fi
. "$LIB_DIR/layer.sh"
. "$LIB_DIR/detect.sh"

die() {
    printf 'verify: %s\n' "$*" >&2
    exit 2
}

usage() {
    cat <<'EOF'
Usage: scripts/verify.sh [verb] [options]

Verbs:
  run (default)   Run every configured check.
  status          Print the resolved root, stack, and checks.
  detect          Print a detected verify.json. Add --write to save it.
  where           Print the resolved root and config path.

Options:
  -p, --project <path>  Project root. Detected from the current directory by default.
      --check <name>    Run one check from the config.
      --fail-fast       Stop after the first failing check.
      --timeout <sec>   Override timeoutSeconds for this run.
      --write           With detect, write .agents/verify.json.
      --force           With detect --write, overwrite an existing config.
  -h, --help            Show this help.
EOF
}

PROJECT=''
VERB='run'
CHECK=''
FAIL_FAST=0
TIMEOUT_OVERRIDE=''
WRITE=0
FORCE=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        run|status|detect|where) VERB="$1"; shift ;;
        -p|--project)
            [ "$#" -ge 2 ] || die "--project needs a path"
            PROJECT="$2"
            shift 2
            ;;
        --check)
            [ "$#" -ge 2 ] || die "--check needs a name"
            CHECK="$2"
            shift 2
            ;;
        --fail-fast) FAIL_FAST=1; shift ;;
        --timeout)
            [ "$#" -ge 2 ] || die "--timeout needs seconds"
            TIMEOUT_OVERRIDE="$2"
            shift 2
            ;;
        --write) WRITE=1; shift ;;
        --force) FORCE=1; shift ;;
        -h|--help) usage; exit 0 ;;
        -*) die "unknown option: $1" ;;
        *)
            if [ "$VERB" = 'run' ] && [ -z "$CHECK" ]; then
                CHECK="$1"
                shift
            else
                die "unexpected argument: $1"
            fi
            ;;
    esac
done

find_root() {
    if [ -n "$PROJECT" ]; then
        [ -d "$PROJECT" ] || die "project folder not found: $PROJECT"
        (cd -- "$PROJECT" && pwd -P)
        return 0
    fi

    # The script ships at <project>/scripts/verify.sh. Prefer that project so a
    # call by absolute path from another folder still resolves the right root.
    local script_root
    script_root="$(cd "$SCRIPT_DIR/.." && pwd -P)"
    if [ -f "$script_root/.agents/verify.json" ] || [ -f "$script_root/.agents/AGENTS.md" ]; then
        printf '%s' "$script_root"
        return 0
    fi

    local dir
    dir="$(pwd -P)"
    while :; do
        if [ -f "$dir/.agents/verify.json" ] || [ -f "$dir/.agents/AGENTS.md" ]; then
            printf '%s' "$dir"
            return 0
        fi
        [ "$dir" = '/' ] && break
        dir="$(dirname -- "$dir")"
    done
    pwd -P
}

ROOT="$(find_root)"
CONFIG="$ROOT/.agents/verify.json"

if [ "$VERB" = 'where' ]; then
    printf 'Root:   %s\n' "$ROOT"
    printf 'Config: %s\n' "$CONFIG"
    exit 0
fi

if [ "$VERB" = 'detect' ]; then
    if [ -f "$CONFIG" ] && [ "$WRITE" -eq 1 ] && [ "$FORCE" -eq 0 ]; then
        die "$CONFIG exists. Pass --force to overwrite it."
    fi
    if [ "$WRITE" -eq 1 ]; then
        mkdir -p -- "$ROOT/.agents"
        verify_json "$ROOT" > "$CONFIG"
        printf 'Wrote %s\n' "$CONFIG"
        exit 0
    fi
    verify_json "$ROOT"
    exit 0
fi

if [ ! -f "$CONFIG" ]; then
    die "missing $CONFIG. Run scripts/attach.sh, or scripts/verify.sh detect --write."
fi

read_config() {
    local file="$1"
    if command -v python3 >/dev/null 2>&1; then
        python3 - "$file" <<'PY'
import json
import sys

path = sys.argv[1]
with open(path, "r", encoding="utf-8") as handle:
    data = json.load(handle)
print("stack\t" + str(data.get("stack", "unknown")))
print("timeout\t" + str(data.get("timeoutSeconds", 900)))
checks = data.get("checks") or {}
for name, command in checks.items():
    if command is None:
        command = ""
    print("check\t" + str(name) + "\t" + str(command))
PY
    elif command -v node >/dev/null 2>&1; then
        node -e '
            const fs = require("fs");
            const data = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
            process.stdout.write("stack\t" + (data.stack || "unknown") + "\n");
            process.stdout.write("timeout\t" + (data.timeoutSeconds || 900) + "\n");
            for (const [name, command] of Object.entries(data.checks || {})) {
                process.stdout.write("check\t" + name + "\t" + String(command || "") + "\n");
            }
        ' "$file"
    else
        # Flat fallback for simple configs.
        printf 'stack\t%s\n' "$(sed -n 's/.*"stack"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$file" | head -1)"
        printf 'timeout\t%s\n' "$(sed -n 's/.*"timeoutSeconds"[[:space:]]*:[[:space:]]*\([0-9]*\).*/\1/p' "$file" | head -1)"
        sed -n '/"checks"[[:space:]]*:[[:space:]]*{/,/}/p' "$file" \
            | grep -E '"[^"]+"[[:space:]]*:' \
            | grep -v '"checks"' \
            | sed -n 's/^[[:space:]]*"\([^"]*\)"[[:space:]]*:[[:space:]]*"\(.*\)"[[:space:]]*,\{0,1\}$/check\t\1\t\2/p'
    fi
}

STACK='unknown'
TIMEOUT='900'
CHECK_NAMES=()
CHECK_COMMANDS=()

if ! config_output="$(read_config "$CONFIG" 2>&1)"; then
    printf 'verify: invalid JSON in %s\n' "$CONFIG" >&2
    printf '%s\n' "$config_output" >&2
    exit 2
fi

while IFS=$'\t' read -r kind first second; do
    case "$kind" in
        stack) STACK="$first" ;;
        timeout) TIMEOUT="$first" ;;
        check)
            CHECK_NAMES+=("$first")
            CHECK_COMMANDS+=("$second")
            ;;
    esac
done <<< "$config_output"

[ -n "$TIMEOUT_OVERRIDE" ] && TIMEOUT="$TIMEOUT_OVERRIDE"

if [ "$VERB" = 'status' ]; then
    printf 'Root:    %s\n' "$ROOT"
    printf 'Config:  %s\n' "$CONFIG"
    printf 'Stack:   %s\n' "$STACK"
    printf 'Timeout: %ss\n' "$TIMEOUT"
    if [ "${#CHECK_NAMES[@]}" -eq 0 ]; then
        printf 'Checks:  none configured\n'
        exit 0
    fi
    printf 'Checks:\n'
    local_index=0
    while [ "$local_index" -lt "${#CHECK_NAMES[@]}" ]; do
        printf '  %-10s %s\n' "${CHECK_NAMES[$local_index]}" "${CHECK_COMMANDS[$local_index]}"
        local_index=$((local_index + 1))
    done
    exit 0
fi

if [ "${#CHECK_NAMES[@]}" -eq 0 ]; then
    die "no checks configured in $CONFIG. Edit the file or run scripts/verify.sh detect --write --force."
fi

if [ -n "$CHECK" ]; then
    found=0
    for name in "${CHECK_NAMES[@]}"; do
        [ "$name" = "$CHECK" ] && found=1
    done
    [ "$found" -eq 1 ] || die "unknown check: $CHECK"
fi

LOG_DIR="$ROOT/Logs/agent"
mkdir -p -- "$LOG_DIR"

printf 'VERIFY %s\n' "$ROOT"
printf 'Stack:  %s\n' "$STACK"
printf 'Checks: %s\n\n' "${#CHECK_NAMES[@]}"

FAILED=0
RAN=0
index=0
while [ "$index" -lt "${#CHECK_NAMES[@]}" ]; do
    name="${CHECK_NAMES[$index]}"
    command="${CHECK_COMMANDS[$index]}"
    index=$((index + 1))

    [ -n "$CHECK" ] && [ "$name" != "$CHECK" ] && continue
    if [ -z "$command" ]; then
        printf 'SKIP  %s (empty command)\n' "$name"
        continue
    fi

    RAN=$((RAN + 1))
    log_name="$(printf '%s' "$name" | tr '/ ' '__')"
    log="$LOG_DIR/verify-${log_name}-$(timestamp).log"
    printf 'RUN   %s: %s\n' "$name" "$command"

    set +e
    if command -v timeout >/dev/null 2>&1 && [ -n "$TIMEOUT" ] && [ "$TIMEOUT" -gt 0 ] 2>/dev/null; then
        ( cd -- "$ROOT" && timeout "$TIMEOUT" bash -c "$command" ) 2>&1 | tee -- "$log"
        code=${PIPESTATUS[0]}
    else
        ( cd -- "$ROOT" && bash -c "$command" ) 2>&1 | tee -- "$log"
        code=${PIPESTATUS[0]}
    fi
    set -e

    if [ "$code" -eq 0 ]; then
        printf 'CHECK OK %s\n\n' "$name"
    else
        FAILED=$((FAILED + 1))
        printf 'CHECK FAILED %s (exit %s)\n' "$name" "$code"
        printf 'Log: %s\n\n' "$(relpath_from "$ROOT" "$log")"
        if [ "$FAIL_FAST" -eq 1 ]; then
            break
        fi
    fi
done

if [ "$RAN" -eq 0 ]; then
    die "no check matched"
fi

printf 'SUMMARY: %s ran, %s failed\n' "$RAN" "$FAILED"
if [ "$FAILED" -gt 0 ]; then
    exit 1
fi
exit 0
