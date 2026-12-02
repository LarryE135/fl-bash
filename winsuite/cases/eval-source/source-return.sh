# @category: eval-source
# @exit: 0
# @platform: any
printf 'echo before\nreturn 3\necho after\n' > r.sh; . ./r.sh; echo rc=$?
