# @category: trap-errexit
# @exit: 1
# @platform: any
set -u; echo "${nope:-d}" "${nope-e}"; echo ${#nope[@]} 2>/dev/null || echo fail
