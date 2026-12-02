# @category: coreutils
# @exit: 0
# @platform: any
printf 12345 > f; stat -c %s f; wc -c < f
