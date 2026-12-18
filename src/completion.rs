//! Shell completion scripts: `orcha completion bash|zsh|fish`.
//! Session ids for `open` and `preview` come from `orcha ls`, which uses the cache.

pub const SHELLS: &str = "bash, zsh, fish";

pub fn script(shell: &str) -> Option<&'static str> {
    match shell {
        "bash" => Some(BASH),
        "zsh" => Some(ZSH),
        "fish" => Some(FISH),
        _ => None,
    }
}

const BASH: &str = r#"# orcha completion for bash. Load it with:  eval "$(orcha completion bash)"
_orcha() {
    local cur prev cmd
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    cmd="${COMP_WORDS[1]}"
    if [ "$COMP_CWORD" -eq 1 ]; then
        COMPREPLY=($(compgen -W "ls find grep preview open last here watch deploy completion help" -- "$cur"))
        return
    fi
    case "$cmd" in
        ls) COMPREPLY=($(compgen -W "-n --host --live --refresh" -- "$cur")) ;;
        open) if [[ "$cur" == -* ]]; then COMPREPLY=($(compgen -W "--force" -- "$cur")); else COMPREPLY=($(compgen -W "$(orcha ls -n 1000 2>/dev/null | awk '{print $1}')" -- "$cur")); fi ;;
        preview) COMPREPLY=($(compgen -W "$(orcha ls -n 1000 2>/dev/null | awk '{print $1}')" -- "$cur")) ;;
        here) COMPREPLY=($(compgen -W "-c" -- "$cur")) ;;
        completion) COMPREPLY=($(compgen -W "bash zsh fish" -- "$cur")) ;;
    esac
}
complete -F _orcha orcha
"#;

const ZSH: &str = r#"#compdef orcha
# orcha completion for zsh. Load it with:  eval "$(orcha completion zsh)"  (after compinit)
_orcha() {
    local -a cmds ids
    cmds=(
        'ls:list sessions'
        'find:search titles, prompts and directories'
        'grep:search inside conversations on every host'
        'preview:show the last messages of a session'
        'open:open or focus a session in Rex'
        'last:open the most recent session'
        'here:open the most recent session in this directory'
        'watch:report when a session waits for you'
        'deploy:install orcha on your Rex hosts'
        'completion:print a shell completion script'
        'help:show help'
    )
    if (( CURRENT == 2 )); then
        _describe 'command' cmds
        return
    fi
    case $words[2] in
        ls) _arguments '-n[number of sessions]:count:' '--host[only this host]:host:' '--live[only running sessions]' '--refresh[refresh remote hosts]' ;;
        open) if [[ $words[CURRENT] == -* ]]; then compadd -- --force; else ids=(${(f)"$(orcha ls -n 1000 2>/dev/null | awk '{print $1}')"}); compadd -- $ids; fi ;;
        preview) ids=(${(f)"$(orcha ls -n 1000 2>/dev/null | awk '{print $1}')"}); compadd -- $ids ;;
        here) compadd -- -c ;;
        completion) compadd -- bash zsh fish ;;
    esac
}
# Loaded from an fpath folder, zsh runs this file as the function itself.
if [ "$funcstack[1]" = "_orcha" ]; then _orcha "$@"; else compdef _orcha orcha; fi
"#;

const FISH: &str = r#"# orcha completion for fish. Load it with:  orcha completion fish | source
function __orcha_ids
    orcha ls -n 1000 2>/dev/null | awk '{print $1}'
end
complete -c orcha -f
complete -c orcha -n __fish_use_subcommand -a ls -d 'list sessions'
complete -c orcha -n __fish_use_subcommand -a find -d 'search titles, prompts and directories'
complete -c orcha -n __fish_use_subcommand -a grep -d 'search inside conversations'
complete -c orcha -n __fish_use_subcommand -a preview -d 'show the last messages of a session'
complete -c orcha -n __fish_use_subcommand -a open -d 'open or focus a session in Rex'
complete -c orcha -n __fish_use_subcommand -a last -d 'open the most recent session'
complete -c orcha -n __fish_use_subcommand -a here -d 'open the most recent session in this directory'
complete -c orcha -n __fish_use_subcommand -a watch -d 'report when a session waits for you'
complete -c orcha -n __fish_use_subcommand -a deploy -d 'install orcha on your Rex hosts'
complete -c orcha -n __fish_use_subcommand -a completion -d 'print a shell completion script'
complete -c orcha -n __fish_use_subcommand -a help -d 'show help'
complete -c orcha -n '__fish_seen_subcommand_from ls' -s n -d 'number of sessions'
complete -c orcha -n '__fish_seen_subcommand_from ls' -l host -d 'only this host'
complete -c orcha -n '__fish_seen_subcommand_from ls' -l live -d 'only running sessions'
complete -c orcha -n '__fish_seen_subcommand_from ls' -l refresh -d 'refresh remote hosts'
complete -c orcha -n '__fish_seen_subcommand_from open' -l force -d 'open a second copy'
complete -c orcha -n '__fish_seen_subcommand_from open preview' -a '(__orcha_ids)'
complete -c orcha -n '__fish_seen_subcommand_from here' -s c
complete -c orcha -n '__fish_seen_subcommand_from completion' -a 'bash zsh fish'
"#;
