_muster() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]}
    case $prev in
        open|show)
            local dir=${XDG_CONFIG_HOME:-$HOME/.config}/muster/workspaces names=() f name
            for f in "$dir"/*.toml; do
                name=${f##*/}
                name=${name%.toml}
                [[ -f $f && $name =~ ^[a-z0-9_][a-z0-9_-]{0,31}$ ]] && names+=("$name")
            done
            COMPREPLY=($(compgen -W "${names[*]}" -- "$cur"))
            ;;
        setup|resume) COMPREPLY=($(compgen -W "claude codex" -- "$cur")) ;;
        config) COMPREPLY=($(compgen -W "path status edit backup" -- "$cur")) ;;
        cluster) COMPREPLY=($(compgen -W "add edit kube test remove" -- "$cur")) ;;
        inventory) COMPREPLY=($(compgen -W "init path edit import validate list show" -- "$cur")) ;;
        sessions) COMPREPLY=($(compgen -W "list new" -- "$cur")) ;;
        runbook) COMPREPLY=($(compgen -W "init add edit import list pick show run" -- "$cur")) ;;
        fleet) COMPREPLY=($(compgen -W "list open dashboard health keys" -- "$cur")) ;;
        kube) COMPREPLY=($(compgen -W "plan pick run" -- "$cur")) ;;
        --layout) COMPREPLY=($(compgen -W "tabs grid horizontal vertical" -- "$cur")) ;;
        template) COMPREPLY=($(compgen -W "new show" -- "$cur")) ;;
        worktree) COMPREPLY=($(compgen -W "list pick open new" -- "$cur")) ;;
        review) COMPREPLY=($(compgen -W "--staged --view" -- "$cur")) ;;
        -s|--session) ;;
        *) COMPREPLY=($(compgen -W "attach config cluster ls sessions incident doctor inventory fleet ssh kube runbook monitor template done git review worktree restore resume open setup kill-server -s --fleet --no-fleet --version --help" -- "$cur")) ;;
    esac
}
complete -F _muster muster
