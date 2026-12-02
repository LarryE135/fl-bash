# @category: trap-errexit
# @exit: 0
# @platform: any
set -e; while false; do :; done; until true; do :; done; echo ok
