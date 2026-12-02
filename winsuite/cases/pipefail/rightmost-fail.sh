# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; (exit 2) | (exit 3) | true; echo $?
