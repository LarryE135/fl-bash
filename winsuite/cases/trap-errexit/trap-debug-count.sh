# @category: trap-errexit
# @exit: 0
# @platform: any
n=0; trap 'n=$((n+1))' DEBUG; a=1; b=2; trap - DEBUG; echo $((n>=2))
