_devdeck_request() {
    # Through Bash 4.2 COMP_POINT counts bytes. Newer Bash counts characters
    # in its current locale. Split the line in the shell in the same units.
    if (( BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] <= 2) )); then
        local LC_ALL=C
    fi
    builtin printf '%s\0' "${COMP_LINE:0:COMP_POINT}" "${COMP_LINE:COMP_POINT}" "$1" |
        DEVDECK_COMPLETE=bash command devdeck
}

_devdeck_complete() {
    local candidate
    COMPREPLY=()
    while IFS= read -r candidate; do
        COMPREPLY+=("$candidate")
    done < <(_devdeck_request "$2")
}
complete -o bashdefault -F _devdeck_complete devdeck
