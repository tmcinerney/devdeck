#compdef devdeck
_devdeck_complete() {
    local -a completions dirs values
    completions=("${(@f)$(
        printf '%s\0' "${(@Q)words}" |
            DEVDECK_COMPLETE=zsh _CLAP_COMPLETE_INDEX=$((CURRENT - 1)) _CLAP_IFS=$'\n' command devdeck
    )}")
    local completion
    for completion in "${completions[@]}"; do
        if [[ $completion == */ ]]; then
            dirs+=("${completion%/}")
        elif [[ -n $completion ]]; then
            values+=("$completion")
        fi
    done
    if (( $#dirs )); then _describe -V 'values' dirs -S '/' -r '/'; fi
    if (( $#values )); then _describe -V 'values' values; fi
}

compdef _devdeck_complete devdeck
# An autoloaded _devdeck must complete this first Tab as well as registering.
if [[ ${funcstack[1]} == _devdeck ]]; then _devdeck_complete "$@"; fi
