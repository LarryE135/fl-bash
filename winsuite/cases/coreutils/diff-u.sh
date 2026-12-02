# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\nb\nc\nd\n' > x; printf 'a\nB\nc\nd\ne\n' > y; diff -u x y | tail -n +3; echo rc=${PIPESTATUS[0]}
