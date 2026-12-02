# @category: coreutils
# @exit: 0
# @platform: any
echo s > x; echo s > y; diff x y; echo rc=$?
