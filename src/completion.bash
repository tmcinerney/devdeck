_devdeck_complete() {
    local candidate
    COMPREPLY=()
    while IFS= read -r candidate; do
        COMPREPLY+=("$candidate")
    done < <(DEVDECK_COMPLETE=bash COMP_POINT="$COMP_POINT" command devdeck -- "$COMP_LINE" "$2")
}
complete -o filenames -o bashdefault -F _devdeck_complete devdeck
