# Drive the generated zsh dispatch and capture the specs passed to _arguments.
compdef() { :; }
_arguments() {
    collected=("$@")
    local spec
    for spec in "$@"; do
        if [[ "$spec" == '*::: :->'* ]] && (( ${#route} > 0 )); then
            state=${spec##*->}
            line=("$route[1]")
            shift route
            return 1
        fi
    done
    return 0
}
source ./_ob

check_case() {
    local command="$1" flag spec found
    shift
    local -a route words collected
    route=(${=command})
    shift route
    words=(ob)
    local CURRENT=1
    _ob
    for flag in "$@"; do
        found=0
        for spec in "${collected[@]}"; do
            spec="${spec#\*}"
            if [[ "$spec" == "${flag}["* || "$spec" == "$flag="* || "$spec" == "$flag+"* ]]; then
                found=1
                break
            fi
        done
        if (( !found )); then
            print -r -u2 -- "$command lacks $flag"
            return 1
        fi
    done
}

_describe() { children=("${commands[@]%%:*}"); }
check_child() {
    local -a children
    local func="$1" child="$2" entry
    "$func"
    for entry in "${children[@]}"; do
        [[ "$entry" = "$child" ]] && return 0
    done
    print -r -u2 -- "$func lacks $child"
    return 1
}
