# @category: trap-errexit
# @exit: 1
# @platform: any
set -e; x=$(false); echo not-reached
