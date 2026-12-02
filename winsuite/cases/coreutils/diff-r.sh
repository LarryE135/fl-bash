# @category: coreutils
# @exit: 0
# @platform: any
mkdir -p d1 d2; echo 1 > d1/f; echo 2 > d2/f; echo o > d1/only; diff -r d1 d2; echo rc=$?
