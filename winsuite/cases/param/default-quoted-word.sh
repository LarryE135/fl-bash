# @category: param
# @exit: 0
# @platform: any
unset x; echo ${x:-"a  b"} "${x:-a  b}"; set -- ${x:-"p q"}; echo $#
