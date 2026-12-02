# @category: trap-errexit
# @exit: 0
# @platform: any
trap 'echo x' EXIT INT; trap -p EXIT; trap - EXIT INT
