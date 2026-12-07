_muster() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]}
    case $prev in
        open)
            local dir=${XDG_CONFIG_HOME:-$HOME/.config}/muster/workspaces names=() f
            for f in "$dir"/*.toml; do
                [[ -e $f ]] && names+=("$(basename "$f" .toml)")
            done
            COMPREPLY=($(compgen -W "${names[*]}" -- "$cur"))
            ;;
        setup) COMPREPLY=($(compgen -W "claude" -- "$cur")) ;;
        -s|--session) ;;
        *) COMPREPLY=($(compgen -W "attach ls doctor open setup kill-server -s --version --help" -- "$cur")) ;;
    esac
}
complete -F _muster muster
