# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\n' > p; printf 'a\nb\nc\n' > q; diff -u p q | tail -n +3
