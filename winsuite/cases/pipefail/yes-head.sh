# @category: pipefail
# @exit: 0
# @platform: any
yes | head -3; echo ${PIPESTATUS[1]}
