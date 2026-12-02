# @category: trap-errexit
# @exit: 0
# @platform: any
trap 'echo t' EXIT; trap - EXIT; echo done
