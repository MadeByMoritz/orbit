# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Komet shell integration for bash.
#
# Komet starts bash with this file as --rcfile. It first loads what a
# login shell would load, so nothing of the user's setup is lost and no
# file of the user is changed, then sets the PinkStarOS prompt: user:~$,
# without the host name. With the classic style Komet does not use this
# file at all and the prompt of the distribution stays.
# It also reports the working directory (OSC 7) and marks prompts
# (OSC 133), which new tabs and prompt navigation use.

if [ -r /etc/profile ]; then . /etc/profile; fi
for __komet_f in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
    if [ -r "$__komet_f" ]; then
        . "$__komet_f"
        break
    fi
done
unset __komet_f
# Only interactive shells get a prompt.
case $- in
    *i*) ;;
    *) return ;;
esac

__komet_urlencode() {
    local LC_ALL=C s=$1 out= c i
    for ((i = 0; i < ${#s}; i++)); do
        c=${s:i:1}
        case $c in
            [a-zA-Z0-9/._~-]) out+=$c ;;
            *) printf -v c '%%%02X' "'$c"; out+=$c ;;
        esac
    done
    printf '%s' "$out"
}

__komet_precmd() {
    local status=$?
    # End of the previous command with its exit status, then the
    # working directory.
    printf '\033]133;D;%s\033\\' "$status"
    printf '\033]7;file://%s%s\033\\' "${HOSTNAME-}" "$(__komet_urlencode "$PWD")"
    # A failed command colours the prompt sign.
    if [ "$status" -eq 0 ]; then
        __komet_sign=$__komet_sign_ok
    else
        __komet_sign=$__komet_sign_fail
    fi
    return "$status"
}

__komet_setup() {
    local reset='\[\033[0m\]' dim='\[\033[0;2m\]' path='\[\033[0;97m\]'
    local user='\[\033[0;1;38;2;255;61;129m\]'
    local start='\[\033]133;A\033\\\]' end='\[\033]133;B\033\\\]'
    # These are expanded when the prompt is printed, after bash has
    # decoded its own escapes, so they carry the raw bytes: \001 and
    # \002 tell readline that the colour takes no room.
    __komet_sign_ok=$'\001\033[0;2m\002'
    __komet_sign_fail=$'\001\033[0;1;31m\002'
    __komet_sign=$__komet_sign_ok
    PS1="${start}${user}\\u${dim}:${path}\\w\${__komet_sign}\\\$${reset} ${end}"
    PS0='\033]133;C\033\\'
    case ";${PROMPT_COMMAND-};" in
        *";__komet_precmd;"*) ;;
        *) PROMPT_COMMAND="__komet_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
    esac
}
__komet_setup
unset -f __komet_setup

# Folders in the light pink of mzed, files white. Links stay cyan, programs
# green and broken links red.
LS_COLORS='rs=0:fi=97:di=1;38;2;255;196;211:tw=1;38;2;255;196;211:ow=1;38;2;255;196;211:st=1;38;2;255;196;211:ln=36:mh=0:pi=33:so=35:do=35:bd=33;1:cd=33;1:or=1;31:mi=1;31:su=97;41:sg=30;43:ca=0:ex=1;32'
export LS_COLORS
alias ls >/dev/null 2>&1 || alias ls='ls --color=auto'
alias grep >/dev/null 2>&1 || alias grep='grep --color=auto'
