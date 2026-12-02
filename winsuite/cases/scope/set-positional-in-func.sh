# @category: scope
# @exit: 0
# @platform: any
set -- a b; f(){ set -- x; echo $1; }; f; echo $1 $#
