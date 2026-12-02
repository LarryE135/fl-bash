# @category: printf
# @exit: 0
# @platform: any
s=; for i in 1 2 3; do printf -v s '%s%02d,' "$s" $i; done; echo "$s"
