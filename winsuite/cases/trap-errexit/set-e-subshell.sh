# @category: trap-errexit
# @exit: 1
# @platform: any
set -e; (false; echo no); echo not-reached
