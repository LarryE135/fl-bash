# @category: grep
# @exit: 0
# @platform: any
printf 'start x\nx end\nmid\n' | grep -E '^start|end$' 
