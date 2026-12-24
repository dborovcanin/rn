# bash completion for rn. `rn complete` lists what can come next.
_rn() {
    local word current=${COMP_WORDS[COMP_CWORD]}
    COMPREPLY=()
    while IFS=$'\t' read -r word _; do
        [[ $word == "$current"* ]] && COMPREPLY+=("$(printf %q "$word")")
    done < <(command rn complete "${COMP_WORDS[@]:1:COMP_CWORD-1}" 2>/dev/null)
    # A script's arguments can be files.
    if [[ ${COMP_WORDS[1]} == run && $COMP_CWORD -gt 2 ]]; then
        compopt -o default 2>/dev/null
    fi
}
complete -F _rn rn
