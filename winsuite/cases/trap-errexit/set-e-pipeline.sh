# @category: trap-errexit
# @exit: 0
# @platform: any
set -e; false | true; echo pipe-ok
