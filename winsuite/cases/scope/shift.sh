# @category: scope
# @exit: 0
# @platform: any
set -- a b c d; shift; echo $1 $#; shift 2; echo $1 $#; shift 5 || echo cannot $#
