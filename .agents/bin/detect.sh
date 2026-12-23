#!/usr/bin/env bash
# Detect a project's stack and propose verification commands.
# Source this file. Every function is read-only except write_verify_config.

json_escape() {
    printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g'
}

has_file() {
    [ -f "$1" ]
}

pkg_manager() {
    local root="$1"
    if [ -f "$root/pnpm-lock.yaml" ]; then
        printf 'pnpm'
    elif [ -f "$root/yarn.lock" ]; then
        printf 'yarn'
    elif [ -f "$root/bun.lockb" ] || [ -f "$root/bun.lock" ]; then
        printf 'bun'
    else
        printf 'npm'
    fi
}

pkg_field() {
    # pkg_field <root> <scripts|dependencies|devDependencies> <name>
    # Prints the value, or __MISSING__ when absent.
    local root="$1" section="$2" name="$3"
    if command -v node >/dev/null 2>&1; then
        node -e '
            const fs = require("fs");
            const p = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
            const v = (p[process.argv[2]] || {})[process.argv[3]];
            process.stdout.write(typeof v === "string" ? v : "__MISSING__");
        ' "$root/package.json" "$section" "$name" 2>/dev/null
    else
        # Fallback: enough for simple package.json files.
        local value
        value="$(grep -A200 "\"$section\"" "$root/package.json" 2>/dev/null \
            | grep -m1 "\"$name\"[[:space:]]*:" \
            | sed -e 's/^[^:]*:[[:space:]]*"//' -e 's/",\{0,1\}[[:space:]]*$//')"
        if [ -n "$value" ]; then
            printf '%s' "$value"
        else
            printf '__MISSING__'
        fi
    fi
}

pkg_has_dep() {
    local root="$1" name="$2" section
    for section in dependencies devDependencies peerDependencies optionalDependencies; do
        if [ "$(pkg_field "$root" "$section" "$name")" != '__MISSING__' ]; then
            return 0
        fi
    done
    return 1
}

py_has() {
    local root="$1" needle="$2"
    local files=("$root/pyproject.toml" "$root/requirements.txt" "$root/requirements-dev.txt" "$root/setup.cfg" "$root/tox.ini")
    local file
    for file in "${files[@]}"; do
        if [ -f "$file" ] && grep -Eiq -- "$needle" "$file"; then
            return 0
        fi
    done
    return 1
}

make_has_target() {
    local root="$1" target="$2"
    [ -f "$root/Makefile" ] && grep -Eq "^${target}[[:space:]]*:" "$root/Makefile"
}

detect_stack() {
    local root="$1"
    if [ -n "${SLAB_STACK:-}" ]; then
        printf '%s' "$SLAB_STACK"
        return 0
    fi
    if [ -f "$root/package.json" ]; then
        printf 'node'
    elif [ -f "$root/pyproject.toml" ] || [ -f "$root/setup.py" ] || [ -f "$root/requirements.txt" ]; then
        printf 'python'
    elif [ -f "$root/go.mod" ]; then
        printf 'go'
    elif [ -f "$root/Cargo.toml" ]; then
        printf 'rust'
    elif ls "$root"/*.sln >/dev/null 2>&1 || ls "$root"/*.csproj >/dev/null 2>&1; then
        printf 'dotnet'
    elif [ -f "$root/Makefile" ]; then
        printf 'make'
    else
        printf 'unknown'
    fi
}

has_dotnet_tests() {
    local root="$1"
    grep -RIlq 'Microsoft.NET.Test.Sdk' "$root" --include='*.csproj' 2>/dev/null
}

detect_checks() {
    # Prints name<TAB>command for checks that apply. Empty commands are omitted.
    local root="$1" stack
    stack="$(detect_stack "$root")"

    case "$stack" in
        node)
            local pm build typecheck lint format test
            pm="$(pkg_manager "$root")"

            build=''
            local script
            script="$(pkg_field "$root" scripts build)"
            if [ "$script" != '__MISSING__' ] && [ -n "$script" ]; then
                build="$pm run build"
            elif [ -f "$root/tsconfig.json" ] && pkg_has_dep "$root" typescript; then
                build='npx --no-install tsc --noEmit'
            fi

            typecheck=''
            script="$(pkg_field "$root" scripts typecheck)"
            if [ "$script" != '__MISSING__' ] && [ -n "$script" ]; then
                typecheck="$pm run typecheck"
            fi

            lint=''
            script="$(pkg_field "$root" scripts lint)"
            if [ "$script" != '__MISSING__' ] && [ -n "$script" ]; then
                lint="$pm run lint"
            elif pkg_has_dep "$root" eslint; then
                lint='npx --no-install eslint .'
            elif pkg_has_dep "$root" '@biomejs/biome'; then
                lint='npx --no-install biome check .'
            fi

            format=''
            script="$(pkg_field "$root" scripts 'format:check')"
            if [ "$script" != '__MISSING__' ] && [ -n "$script" ]; then
                format="$pm run format:check"
            elif pkg_has_dep "$root" prettier; then
                format='npx --no-install prettier --check .'
            fi

            test=''
            script="$(pkg_field "$root" scripts test)"
            if [ "$script" != '__MISSING__' ] && [ -n "$script" ] && ! printf '%s' "$script" | grep -qi 'no test specified'; then
                test="$pm run test"
            elif pkg_has_dep "$root" vitest; then
                test='npx --no-install vitest run'
            elif pkg_has_dep "$root" jest; then
                test='npx --no-install jest'
            fi

            printf 'build\t%s\n' "$build"
            printf 'typecheck\t%s\n' "$typecheck"
            printf 'lint\t%s\n' "$lint"
            printf 'format\t%s\n' "$format"
            printf 'test\t%s\n' "$test"
            ;;
        python)
            local py build test lint typecheck format
            if command -v python3 >/dev/null 2>&1; then py='python3'; else py='python'; fi

            build=''
            if [ -f "$root/pyproject.toml" ] && grep -q '^\[build-system\]' "$root/pyproject.toml"; then
                build="$py -m build"
            else
                build="$py -m compileall -q -x '(^|/)(\\.git|\\.venv|venv|build|dist|__pycache__)/' ."
            fi

            test=''
            if py_has "$root" 'pytest'; then
                test="$py -m pytest -q"
            elif [ -d "$root/tests" ] || compgen -G "$root/test_*.py" >/dev/null 2>&1; then
                test="$py -m unittest discover -v"
            fi

            lint=''
            if py_has "$root" 'ruff'; then
                lint="$py -m ruff check ."
            elif py_has "$root" 'flake8'; then
                lint="$py -m flake8"
            fi

            typecheck=''
            if py_has "$root" 'mypy'; then
                typecheck="$py -m mypy ."
            fi

            format=''
            if py_has "$root" 'ruff'; then
                format="$py -m ruff format --check ."
            elif py_has "$root" 'black'; then
                format="$py -m black --check ."
            fi

            printf 'build\t%s\n' "$build"
            printf 'typecheck\t%s\n' "$typecheck"
            printf 'lint\t%s\n' "$lint"
            printf 'format\t%s\n' "$format"
            printf 'test\t%s\n' "$test"
            ;;
        go)
            printf 'build\tgo build ./...\n'
            printf 'lint\tgo vet ./...\n'
            printf 'test\tgo test ./...\n'
            ;;
        rust)
            printf 'build\tcargo build --all-targets\n'
            printf 'lint\tcargo clippy --all-targets\n'
            printf 'format\tcargo fmt --check\n'
            printf 'test\tcargo test --all-targets\n'
            ;;
        dotnet)
            printf 'build\tdotnet build --nologo\n'
            if has_dotnet_tests "$root"; then
                printf 'test\tdotnet test --nologo\n'
            fi
            ;;
        make)
            printf 'build\tmake\n'
            if make_has_target "$root" lint; then printf 'lint\tmake lint\n'; fi
            if make_has_target "$root" test; then printf 'test\tmake test\n'; fi
            ;;
        *)
            ;;
    esac
}

verify_json() {
    local root="$1" stack first=1 name command
    stack="$(detect_stack "$root")"
    printf '{\n'
    printf '  "version": 1,\n'
    printf '  "stack": "%s",\n' "$(json_escape "$stack")"
    printf '  "timeoutSeconds": 900,\n'
    printf '  "checks": {\n'
    while IFS=$'\t' read -r name command; do
        [ -z "$name" ] && continue
        [ -z "$command" ] && continue
        if [ "$first" -eq 0 ]; then
            printf ',\n'
        fi
        first=0
        printf '    "%s": "%s"' "$(json_escape "$name")" "$(json_escape "$command")"
    done < <(detect_checks "$root")
    printf '\n  }\n'
    printf '}\n'
}

check_command() {
    # check_command <root> <name>
    local root="$1" want="$2" name command
    while IFS=$'\t' read -r name command; do
        if [ "$name" = "$want" ]; then
            printf '%s' "$command"
            return 0
        fi
    done < <(detect_checks "$root")
    return 1
}
