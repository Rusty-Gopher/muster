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
        setup|resume) COMPREPLY=($(compgen -W "claude codex" -- "$cur")) ;;
        worktree) COMPREPLY=($(compgen -W "list open new" -- "$cur")) ;;
        review) COMPREPLY=($(compgen -W "--staged" -- "$cur")) ;;
        -s|--session) ;;
        *) COMPREPLY=($(compgen -W "attach ls doctor git review worktree restore resume open setup kill-server -s --version --help" -- "$cur")) ;;
    esac
}
complete -F _muster muster
