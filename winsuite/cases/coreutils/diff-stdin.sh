# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\nb\n' > p; printf 'a\nc\n' | diff -u p - | tail -n +3
