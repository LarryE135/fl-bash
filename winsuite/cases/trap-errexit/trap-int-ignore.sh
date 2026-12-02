# @category: trap-errexit
# @exit: 0
# @platform: any
trap '' INT; kill -INT $$; echo survived
