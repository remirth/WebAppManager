#!/bin/bash
# Generate shell completions for waman
# Usage: ./scripts/generate-completions.sh [output_directory]
# Update this script when CLI flags change.

set -e

OUT_DIR="${1:-completions}"
mkdir -p "$OUT_DIR"

echo "Generating shell completions..."

# Top-level flags (and subcommands repeating them for consistency)
TOP_FLAGS="-v --verbose --non-interactive -h --help -V --version"
INSTALL_FLAGS="-v --verbose --non-interactive -h --help --timeout --name --dry-run --app-url"
LAUNCH_FLAGS="-v --verbose --non-interactive -h --help"
LIST_FLAGS="-v --verbose --non-interactive -h --help"
REMOVE_FLAGS="-v --verbose --non-interactive -h --help"

# --- bash ---
cat > "$OUT_DIR/waman.bash" << 'EOF'
_waman() {
    local cur prev words cword
    _init_completion -s || return
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    local top_flags="-v --verbose --non-interactive -h --help -V --version"
    local subcmds="install launch list remove"
    local install_flags="-v --verbose --non-interactive -h --help --timeout --name --dry-run --app-url"
    local launch_flags="-v --verbose --non-interactive -h --help"
    local list_flags="-v --verbose --non-interactive -h --help"
    local remove_flags="-v --verbose --non-interactive -h --help"

    local subcmd=""
    local i
    for ((i=1; i < COMP_CWORD; i++)); do
        case "${COMP_WORDS[i]}" in
            install|launch|list|remove)
                subcmd="${COMP_WORDS[i]}"
                break
                ;;
        esac
    done

    case "$subcmd" in
        install)
            if [[ ${cur} == -* ]]; then
                COMPREPLY=( $(compgen -W "$install_flags" -- "$cur") )
            else
                COMPREPLY=( $(compgen -f -- "$cur") )
            fi
            ;;
        launch|remove)
            if [[ ${cur} == -* ]]; then
                COMPREPLY=( $(compgen -W "$launch_flags" -- "$cur") )
            fi
            ;;
        list)
            if [[ ${cur} == -* ]]; then
                COMPREPLY=( $(compgen -W "$list_flags" -- "$cur") )
            fi
            ;;
        *)
            if [[ ${cur} == -* ]]; then
                COMPREPLY=( $(compgen -W "$top_flags" -- "$cur") )
            else
                COMPREPLY=( $(compgen -W "$subcmds" -- "$cur") )
            fi
            ;;
    esac
}

complete -F _waman waman
EOF

# --- zsh ---
cat > "$OUT_DIR/_waman" << 'EOF'
#compdef waman

_waman() {
    local curcontext="$curcontext" state line
    typeset -A opt_args

    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--non-interactive[Non-interactive mode]' \
        '(-V --version)'{-V,--version}'[Print version]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '*:: :->subcmd' && return 0

    case "$state" in
        subcmd)
            _waman_subcommands
            ;;
    esac
}

_waman_subcommands() {
    local -a subcmds
    subcmds=(
        install:"Install a web app"
        launch:"Launch a web app"
        list:"List installed apps"
        remove:"Remove a web app"
    )
    _describe -t commands "subcommand" subcmds
}

_waman_install() {
    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--non-interactive[Non-interactive mode]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '--timeout[Timeout in seconds]:seconds:' \
        '--name[App name]:name:' \
        '--dry-run[Show what would be installed without making changes]' \
        '--app-url[App URL for local manifest files]:url:' \
        '*::url:_files'
}

_waman_launch() {
    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--non-interactive[Non-interactive mode]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '*::name:'
}

_waman_list() {
    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--non-interactive[Non-interactive mode]' \
        '(-h --help)'{-h,--help}'[Print help]'
}

_waman_remove() {
    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--non-interactive[Non-interactive mode]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '*::name:'
}

_waman "${@}"
EOF

# --- fish ---
cat > "$OUT_DIR/waman.fish" << 'EOF'
# Top-level flags
complete -c waman -s v -l verbose -d "Enable verbose output"
complete -c waman -l non-interactive -d "Non-interactive mode"
complete -c waman -s V -l version -d "Print version"
complete -c waman -s h -l help -d "Print help"

# Subcommands
complete -c waman -n "__fish_use_subcommand" -a "install" -d "Install a web app"
complete -c waman -n "__fish_use_subcommand" -a "launch" -d "Launch a web app"
complete -c waman -n "__fish_use_subcommand" -a "list" -d "List installed apps"
complete -c waman -n "__fish_use_subcommand" -a "remove" -d "Remove a web app"

# install flags
complete -c waman -n "__fish_seen_subcommand_from install" -s v -l verbose -d "Enable verbose output"
complete -c waman -n "__fish_seen_subcommand_from install" -l non-interactive -d "Non-interactive mode"
complete -c waman -n "__fish_seen_subcommand_from install" -s h -l help -d "Print help"
complete -c waman -n "__fish_seen_subcommand_from install" -l timeout -d "Timeout in seconds"
complete -c waman -n "__fish_seen_subcommand_from install" -l name -d "App name"
complete -c waman -n "__fish_seen_subcommand_from install" -l dry-run -d "Show what would be installed without making changes"
complete -c waman -n "__fish_seen_subcommand_from install" -l app-url -d "App URL for local manifest files"

# launch flags
complete -c waman -n "__fish_seen_subcommand_from launch" -s v -l verbose -d "Enable verbose output"
complete -c waman -n "__fish_seen_subcommand_from launch" -l non-interactive -d "Non-interactive mode"
complete -c waman -n "__fish_seen_subcommand_from launch" -s h -l help -d "Print help"

# list flags
complete -c waman -n "__fish_seen_subcommand_from list" -s v -l verbose -d "Enable verbose output"
complete -c waman -n "__fish_seen_subcommand_from list" -l non-interactive -d "Non-interactive mode"
complete -c waman -n "__fish_seen_subcommand_from list" -s h -l help -d "Print help"

# remove flags
complete -c waman -n "__fish_seen_subcommand_from remove" -s v -l verbose -d "Enable verbose output"
complete -c waman -n "__fish_seen_subcommand_from remove" -l non-interactive -d "Non-interactive mode"
complete -c waman -n "__fish_seen_subcommand_from remove" -s h -l help -d "Print help"
EOF

echo "Completions generated in $OUT_DIR/"
ls -la "$OUT_DIR/"
