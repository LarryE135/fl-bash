# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 20
printf '%*s' 200000 '' | tr ' ' a | wc -c
