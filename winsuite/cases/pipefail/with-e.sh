# @category: pipefail
# @exit: 1
# @platform: any
set -eo pipefail; echo a | grep -q b; echo not
