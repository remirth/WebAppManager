#!/bin/bash
# Generate shell completions for waman
# Usage: ./scripts/generate-completions.sh [output_directory]

set -e

OUT_DIR="${1:-completions}"
mkdir -p "$OUT_DIR"

# Build the completion generator
cargo build --release --quiet

# Use the binary to generate completions
# We need to temporarily add a completion generation feature
echo "Generating shell completions..."

# Generate bash
cargo run --release --quiet -- --help > /dev/null 2>&1 || true

# For now, create placeholder completions that reference the help output
cat > "$OUT_DIR/waman.bash" << 'EOF'
_waman() {
    local cur prev opts
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    
    opts="-v --verbose --trace-fetch --non-interactive -V --version -h --help install launch list remove"
    
    if [[ ${cur} == -* ]] ; then
        COMPREPLY=( $(compgen -W "${opts}" -- ${cur}) )
        return 0
    fi
    
    case "${prev}" in
        install|launch|remove)
            # Could complete with app names from registry
            ;;
        *)
            COMPREPLY=( $(compgen -W "install launch list remove" -- ${cur}) )
            ;;
    esac
}

complete -F _waman waman
EOF

# Generate zsh
cat > "$OUT_DIR/_waman" << 'EOF'
#compdef waman

_waman() {
    local curcontext="$curcontext" state line
    typeset -A opt_args

    _arguments -C \
        '(-v --verbose)'{-v,--verbose}'[Enable verbose output]' \
        '--trace-fetch[Trace HTTP fetches]' \
        '--non-interactive[Non-interactive mode]' \
        '(-V --version)'{-V,--version}'[Print version]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '*:: :->subcmd' && return 0

    case "$state" in
        subcmd)
            case "$line[1]" in
                install)
                    _arguments \
                        '--name[App name]:name:' \
                        '--timeout[Timeout seconds]:seconds:' \
                        '--dry-run[Show what would be done]'
                    ;;
                launch|remove)
                    # Could complete with app names
                    ;;
            esac
            ;;
    esac
}

_waman "$@"
EOF

# Generate fish
cat > "$OUT_DIR/waman.fish" << 'EOF'
complete -c waman -s v -l verbose -d "Enable verbose output"
complete -c waman -l trace-fetch -d "Trace HTTP fetches"
complete -c waman -l non-interactive -d "Non-interactive mode"
complete -c waman -s V -l version -d "Print version"
complete -c waman -s h -l help -d "Print help"

complete -c waman -n "__fish_use_subcommand" -a "install" -d "Install a web app"
complete -c waman -n "__fish_use_subcommand" -a "launch" -d "Launch a web app"
complete -c waman -n "__fish_use_subcommand" -a "list" -d "List installed apps"
complete -c waman -n "__fish_use_subcommand" -a "remove" -d "Remove a web app"

complete -c waman -n "__fish_seen_subcommand_from install" -l name -d "App name"
complete -c waman -n "__fish_seen_subcommand_from install" -l timeout -d "Timeout seconds"
complete -c waman -n "__fish_seen_subcommand_from install" -l dry-run -d "Show what would be done"
EOF

echo "Completions generated in $OUT_DIR/"
ls -la "$OUT_DIR/"
