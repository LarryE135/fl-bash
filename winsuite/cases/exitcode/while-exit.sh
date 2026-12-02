# @category: exitcode
# @exit: 0
# @platform: any
while false; do :; done; echo $?; i=0; while ((i<2)); do ((i++)); (exit 3); done; echo $?
