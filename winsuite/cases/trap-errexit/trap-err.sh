# @category: trap-errexit
# @exit: 0
# @platform: any
trap 'echo "err at $LINENO rc=$?"' ERR; false; echo cont
