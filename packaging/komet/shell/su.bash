# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Interactive Bash in a shell that was started from Komet's own: after su,
# sudo or a plain bash the prompt of Komet stays. Process names and command
# lines trigger styling, never code.
[[ $- == *i* ]] || return 0
__komet_under_su() {
    local pid=$PPID name key value
    local -a words
    while [[ $pid =~ ^[0-9]+$ ]] && (( pid > 1 )); do
        IFS= read -r name < "/proc/$pid/comm" || return 1
        case $name in
            sshd|sshd-session|login) return 1 ;;
        esac
        # The shell Komet opens with its prompt is bash --rcfile …/komet.bash.
        # With the classic style it opens a plain login shell: no ancestor
        # looks like this and the prompt of the distribution stays.
        words=()
        mapfile -d '' -t words < "/proc/$pid/cmdline" || return 1
        if [[ ${words[1]-} == --rcfile && ${words[2]-} == */komet.bash ]]; then
            return 0
        fi
        local parent=
        while read -r key value; do
            if [[ $key == PPid: ]]; then parent=$value; break; fi
        done < "/proc/$pid/status"
        [[ $pid != "$parent" ]] || return 1
        pid=$parent
    done
    return 1
}
if __komet_under_su 2>/dev/null; then
    __komet_su_prompt() {
        local status=$? sign='\[\033[0;2m\]'
        (( status == 0 )) || sign='\[\033[0;1;31m\]'
        PS1='\[\033]133;A\033\\\]\[\033[0;1;38;2;255;61;129m\]\u\[\033[0;2m\]:\[\033[0;97m\]\w'"$sign"'\$\[\033[0m\] \[\033]133;B\033\\\]'
        PS0='\033]133;C\033\\'
        export LS_COLORS='rs=0:fi=97:di=1;38;2;255;196;211:tw=1;38;2;255;196;211:ow=1;38;2;255;196;211:st=1;38;2;255;196;211:ln=36:mh=0:pi=33:so=35:do=35:bd=33;1:cd=33;1:or=1;31:mi=1;31:su=97;41:sg=30;43:ca=0:ex=1;32'
        return "$status"
    }
    case " ${PROMPT_COMMAND[*]-} " in
        *" __komet_su_prompt "*) ;;
        *) PROMPT_COMMAND+=(__komet_su_prompt) ;;
    esac
fi
unset -f __komet_under_su
