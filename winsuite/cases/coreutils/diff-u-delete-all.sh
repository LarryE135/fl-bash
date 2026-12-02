# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\nb\n' > p; : > q; diff -u p q | tail -n +3
