# @category: trap-errexit
# @exit: 9
# @platform: any
trap 'echo got-term; exit 9' TERM; kill -TERM $$; sleep 1; echo not-here
