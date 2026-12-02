# @category: exitcode
# @exit: 0
# @platform: any
f(){ local x=$(false); echo $?; local y; y=$(false); echo $?; }; f
