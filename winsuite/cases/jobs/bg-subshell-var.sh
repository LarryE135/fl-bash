# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
x=1; { x=2; } & wait; echo $x
