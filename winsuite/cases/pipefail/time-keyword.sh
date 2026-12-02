# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; time (false | true) 2>/dev/null; echo $?
