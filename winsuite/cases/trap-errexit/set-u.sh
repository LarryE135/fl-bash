# @category: trap-errexit
# @exit: 0
# @platform: any
set -u; x=1; echo $x; (echo $nope) 2>/dev/null; echo rc=$?
