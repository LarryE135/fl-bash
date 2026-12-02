# @category: param
# @exit: 0
# @platform: any
set -- a b c; echo $# $1 ${3} "${10-none}"; f(){ echo $# "$@"; }; f x "y z"; echo $0 | grep -c . >/dev/null && echo has0
