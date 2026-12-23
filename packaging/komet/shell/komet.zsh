# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Komet shell integration for zsh.
#
# Komet starts zsh with ZDOTDIR pointing to a directory whose .zshenv and
# .zshrc source this file's helpers; the user's own files are loaded
# from KOMET_USER_ZDOTDIR first and are not changed. Sets the PinkStarOS
# prompt like komet.bash.

__komet_urlencode() {
    emulate -L zsh
    local LC_ALL=C s=$1 out= c i
    for ((i = 1; i <= ${#s}; i++)); do
        c=$s[i]
        case $c in
            [a-zA-Z0-9/._~-]) out+=$c ;;
            *) out+=$(printf '%%%02X' "'$c") ;;
        esac
    done
    print -rn -- $out
}

__komet_precmd() {
    local st=$?
    print -n "\e]133;D;$st\e\\"
    print -n "\e]7;file://${HOST}$(__komet_urlencode $PWD)\e\\"
}

__komet_preexec() {
    print -n "\e]133;C\e\\"
}

autoload -Uz add-zsh-hook
add-zsh-hook precmd __komet_precmd
add-zsh-hook preexec __komet_preexec
setopt prompt_subst

() {
    local user='%B%F{#ff3d81}'
    [[ $EUID -eq 0 ]] && user='%B%F{15}%K{1}'
    local start=$'%{\e]133;A\e\\%}' end=$'%{\e]133;B\e\\%}'
    local sign='%(?.%{'$'\e[0;2m''%}.%{'$'\e[0;1;31m''%})%(0#.#.\$)%{'$'\e[0m''%}'
    local dim=$'%{\e[0;2m%}' path=$'%{\e[0;97m%}'
    PROMPT="${start}${user}%n%b%f%k${dim}:${path}%~${sign} ${end}"
}

LS_COLORS='rs=0:fi=97:di=1;38;2;255;196;211:tw=1;38;2;255;196;211:ow=1;38;2;255;196;211:st=1;38;2;255;196;211:ln=36:mh=0:pi=33:so=35:do=35:bd=33;1:cd=33;1:or=1;31:mi=1;31:su=97;41:sg=30;43:ca=0:ex=1;32'
export LS_COLORS
(( ${+aliases[ls]} )) || alias ls='ls --color=auto'
(( ${+aliases[grep]} )) || alias grep='grep --color=auto'
