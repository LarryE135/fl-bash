# @category: trap-errexit
# @exit: 5
# @platform: any
trap 'echo "exiting $?"' EXIT; (exit 3); exit 5
