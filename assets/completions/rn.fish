# fish completion for rn. `rn complete` lists what can come next.
function __rn_complete
    set -l words (commandline -opc)
    command rn complete $words[2..-1] 2>/dev/null
end

complete -c rn -f -k -a '(__rn_complete)'
# A script's arguments can be files.
complete -c rn -n '__fish_seen_subcommand_from run; and test (count (commandline -opc)) -gt 2' -F
