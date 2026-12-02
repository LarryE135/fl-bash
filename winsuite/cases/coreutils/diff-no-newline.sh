# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\nb' > p; printf 'a\nb\n' > q; diff -u p q | tail -n +3
