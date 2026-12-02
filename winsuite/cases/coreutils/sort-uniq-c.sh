# @category: coreutils
# @exit: 0
# @platform: any
printf 'b\na\nb\nc\nb\na\n' | sort | uniq -c | sort -rn
