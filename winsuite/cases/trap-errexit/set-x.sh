# @category: trap-errexit
# @exit: 0
# @platform: any
set -x; a=1; echo $a; set +x; echo quiet
