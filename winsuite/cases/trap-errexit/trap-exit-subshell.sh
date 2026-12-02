# @category: trap-errexit
# @exit: 0
# @platform: any
( trap 'echo sub-exit' EXIT; echo in-sub ); echo after
