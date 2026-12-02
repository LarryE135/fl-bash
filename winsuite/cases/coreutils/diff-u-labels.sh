# @category: coreutils
# @exit: 1
# @platform: any
printf 'one\ntwo\n' > a; printf 'one\nthree\n' > b; diff -u --label old --label new a b
