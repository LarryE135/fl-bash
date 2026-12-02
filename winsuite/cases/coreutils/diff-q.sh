# @category: coreutils
# @exit: 0
# @platform: any
echo 1 > x; echo 2 > y; diff -q x y >/dev/null; echo rc=$?
