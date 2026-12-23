# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Komet shell integration for fish, loaded with `fish --init-command`.
# The user's configuration is read by fish as usual and is not changed.
# Sets the PinkStarOS prompt like komet.bash.

function __komet_osc7 --on-variable PWD
    printf '\e]7;file://%s%s\e\\' $hostname (string escape --style=url -- $PWD)
end
__komet_osc7

function __komet_preexec --on-event fish_preexec
    printf '\e]133;C\e\\'
end

function __komet_postexec --on-event fish_postexec
    printf '\e]133;D;%s\e\\' $status
end

function fish_prompt
    set -l last $status
    set -l user (set_color --bold ff3d81)
    if fish_is_root_user
        set user (set_color --bold brwhite --background red)
    end
    set -l sign '$'
    fish_is_root_user; and set sign '#'
    set -l sign_color (set_color normal)(set_color --dim)
    test $last -ne 0; and set sign_color (set_color normal)(set_color --bold red)
    set -l dim (set_color normal)(set_color --dim)
    set -l path (set_color normal)(set_color brwhite)
    set -l where (string replace -r "^$HOME(\$|/)" '~$1' -- $PWD)
    printf '\e]133;A\e\\'
    printf '%s%s%s:%s%s%s%s%s ' $user $USER $dim $path $where $sign_color $sign (set_color normal)
    printf '\e]133;B\e\\'
end

set -gx LS_COLORS 'rs=0:fi=97:di=1;38;2;255;196;211:tw=1;38;2;255;196;211:ow=1;38;2;255;196;211:st=1;38;2;255;196;211:ln=36:mh=0:pi=33:so=35:do=35:bd=33;1:cd=33;1:or=1;31:mi=1;31:su=97;41:sg=30;43:ca=0:ex=1;32'
