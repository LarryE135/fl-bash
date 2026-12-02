# @category: exitcode
# @exit: 0
# @platform: any
(false); echo $?; { false; }; echo $?
