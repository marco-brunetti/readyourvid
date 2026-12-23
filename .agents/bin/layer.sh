#!/usr/bin/env bash
# Single source of truth for what attach.sh and sync.sh copy into a project.
# Source this file. It never writes anything by itself.

# Layer entries are tab separated: kind, source, target.
#   file  template-owned single file, copied and overwritten by sync
#   dir   template-owned tree, copied and overwritten by sync
#   seed  written only when the target is missing, never overwritten
#   merge marked block merged into an existing hash-comment file (.gitignore)
#   merge-html marked block merged into an existing HTML-comment file (AGENTS.md)
layer_entries() {
    cat <<'EOF'
file	.agents/AGENTS.md	.agents/AGENTS.md
dir	.agents/skills	.agents/skills
file	.agents/planning/TEMPLATE.md	.agents/planning/TEMPLATE.md
dir	.agents/docs	.agents/docs
dir	scripts/lib	.agents/bin
dir	.opencode/agents	.opencode/agents
dir	.opencode/commands	.opencode/commands
file	scripts/verify.sh	scripts/verify.sh
seed	opencode.jsonc	opencode.jsonc
merge	templates/software.gitignore	.gitignore
merge	templates/software.gitattributes	.gitattributes
merge-html	templates/AGENTS-pointer.md	AGENTS.md
EOF
}

lab_root() {
    local lib_dir
    lib_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    (cd "$lib_dir/../.." && pwd)
}

abspath() {
    # Resolve a path that may not exist yet.
    realpath -m -- "$1"
}

relpath_from() {
    local root="$1"
    local path="$2"
    if realpath --help >/dev/null 2>&1; then
        realpath -m --relative-to="$root" -- "$path"
    else
        printf '%s' "$path"
    fi
}

within_root() {
    local root path
    root="$(abspath "$1")"
    path="$(abspath "$2")"
    [ "$path" = "$root" ] || [[ "$path" == "$root"/* ]]
}

same_file() {
    local left="$1" right="$2"
    [ -f "$left" ] && [ -f "$right" ] && cmp -s -- "$left" "$right"
}

ensure_parent_dir() {
    local target="$1" parent
    parent="$(dirname -- "$target")"
    if [ -e "$parent" ] && [ ! -d "$parent" ]; then
        printf 'Path is a file, not a folder: %s\n' "$parent" >&2
        return 2
    fi
    mkdir -p -- "$parent"
}

copy_layer_file() {
    local source="$1" target="$2"
    ensure_parent_dir "$target" || return $?
    cp -- "$source" "$target"
}

# Expand one entry into concrete source/target file pairs.
# Prints: kind<TAB>source<TAB>target
expand_entry() {
    local kind="$1" source_rel="$2" target_rel="$3" root source
    root="$(lab_root)"
    source="$root/$source_rel"

    if [ ! -e "$source" ]; then
        return 0
    fi

    if [ -d "$source" ]; then
        local file rel
        while IFS= read -r -d '' file; do
            rel="${file#"$source"/}"
            printf '%s\t%s\t%s\n' "$kind" "$file" "$target_rel/$rel"
        done < <(find "$source" -type f -not -name '.DS_Store' -print0 | sort -z)
    else
        printf '%s\t%s\t%s\n' "$kind" "$source" "$target_rel"
    fi
}

# Print every file/dir/seed entry as kind, absolute source, absolute target.
layer_file_plan() {
    local kind source_rel target_rel
    while IFS=$'\t' read -r kind source_rel target_rel; do
        case "$kind" in
            file|dir|seed)
                expand_entry "$kind" "$source_rel" "$target_rel"
                ;;
        esac
    done < <(layer_entries)
}

# Print every merge entry: kind, template source, target.
layer_merge_plan() {
    local kind source_rel target_rel
    while IFS=$'\t' read -r kind source_rel target_rel; do
        case "$kind" in
            merge|merge-html)
                printf '%s\t%s\t%s\n' "$kind" "$(lab_root)/$source_rel" "$target_rel"
                ;;
        esac
    done < <(layer_entries)
}

# Render a marked block into outfile from an existing target.
# Prints one of: Added, Changed, Unchanged.
# Returns 2 on unbalanced markers.
merge_marked_block() {
    local target="$1" template="$2" start="$3" end="$4" outfile="$5"
    local block normalized merged_tmp action

    if [ ! -f "$template" ]; then
        printf 'Missing merge template: %s\n' "$template" >&2
        return 2
    fi

    block="$(mktemp "${TMPDIR:-/tmp}/slab-block.XXXXXX")" || return 2
    merged_tmp="$(mktemp "${TMPDIR:-/tmp}/slab-merged.XXXXXX")" || { rm -f "$block"; return 2; }

    # Normalise the template to LF and drop trailing blank lines.
    awk '{ sub(/\r$/, ""); print }' "$template" | awk 'BEGIN{blank=0} { if ($0 == "") { blank++ } else { while (blank > 0) { print ""; blank-- } print } }' > "$block"
    {
        printf '%s\n' "$start"
        cat -- "$block"
        printf '%s\n' "$end"
    } > "$block.wrapped"
    mv -- "$block.wrapped" "$block"

    if [ -f "$target" ]; then
        normalized="$(mktemp "${TMPDIR:-/tmp}/slab-target.XXXXXX")" || { rm -f "$block" "$merged_tmp"; return 2; }
        awk '{ sub(/\r$/, ""); print }' "$target" > "$normalized"

        local start_count end_count start_line end_line
        start_count="$(grep -Fxc -- "$start" "$normalized" || true)"
        end_count="$(grep -Fxc -- "$end" "$normalized" || true)"
        start_line="$(grep -Fxn -- "$start" "$normalized" | head -1 | cut -d: -f1)"
        end_line="$(grep -Fxn -- "$end" "$normalized" | head -1 | cut -d: -f1)"
        if [ "$start_count" -ne "$end_count" ] || [ "$start_count" -gt 1 ] || { [ "$start_count" -eq 1 ] && [ "$end_line" -le "$start_line" ]; }; then
            printf 'Unbalanced or repeated software-lab markers in %s. Fix the markers, then retry.\n' "$target" >&2
            rm -f "$block" "$merged_tmp" "$normalized"
            return 2
        fi

        if [ "$start_count" -eq 1 ]; then
            awk -v start="$start" -v end="$end" -v blockfile="$block" '
                BEGIN { inblock = 0 }
                $0 == start {
                    inblock = 1
                    while ((getline line < blockfile) > 0) { print line }
                    close(blockfile)
                    next
                }
                inblock && $0 == end { inblock = 0; next }
                !inblock { print }
            ' "$normalized" > "$merged_tmp"
        else
            cat -- "$normalized" > "$merged_tmp"
            cat -- "$block" >> "$merged_tmp"
        fi
        rm -f "$normalized"
    else
        cat -- "$block" > "$merged_tmp"
    fi

    if [ -f "$target" ] && cmp -s -- "$target" "$merged_tmp"; then
        action='Unchanged'
    elif [ -f "$target" ]; then
        action='Changed'
    else
        action='Added'
    fi

    cp -- "$merged_tmp" "$outfile"
    rm -f "$block" "$merged_tmp"
    printf '%s\n' "$action"
}

# True when sync may prune a path because the layer owns it.
is_template_owned_target() {
    local rel="$1"
    case "$rel" in
        .agents/skills/*|.agents/docs/*|.agents/bin/*|.agents/planning/TEMPLATE.md|scripts/verify.sh)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

# True when a file carries the template-owned marker used for opencode files.
has_layer_marker() {
    local file="$1"
    [ -f "$file" ] && grep -q 'software-lab: template-owned' "$file" 2>/dev/null
}

timestamp() {
    date '+%Y%m%d-%H%M%S'
}

note() {
    printf '%s\n' "$*"
}

warn() {
    printf 'WARNING: %s\n' "$*" >&2
}
