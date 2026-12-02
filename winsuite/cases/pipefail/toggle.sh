# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; set +o pipefail; false | true; echo $?
