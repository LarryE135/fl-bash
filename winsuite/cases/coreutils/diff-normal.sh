# @category: coreutils
# @exit: 1
# @platform: any
printf 'a\nb\nc\n' > p; printf 'a\nc\nd\n' > q; diff p q
