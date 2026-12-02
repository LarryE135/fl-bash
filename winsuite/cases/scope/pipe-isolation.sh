# @category: scope
# @exit: 0
# @platform: any
x=1; echo | x=9; echo $x; echo hi | { read v; echo got $v; }; echo "[$v]"
