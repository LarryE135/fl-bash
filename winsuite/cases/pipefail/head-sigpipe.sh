# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; seq 1 100000 | head -1; echo rc=$?
