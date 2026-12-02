# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; true | false | true; echo $? ${PIPESTATUS[*]}
