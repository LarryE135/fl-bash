# @category: function
# @exit: 0
# @platform: any
echo(){ builtin echo wrapped "$@"; }; echo a; command echo b; unset -f echo; echo c
