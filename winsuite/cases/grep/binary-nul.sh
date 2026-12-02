# @category: grep
# @exit: 0
# @platform: any
printf 'a\0b\nmatch\n' > bin; grep -c match bin; grep -a -c match bin
