function __devdeck_complete
    set -l current (commandline --current-token)
    printf '%s\0' (commandline --current-process --tokenize --cut-at-cursor) "$current" | DEVDECK_COMPLETE=fish command devdeck
end
complete --keep-order --exclusive --command devdeck --arguments '(__devdeck_complete)'
