# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
true | sleep 0.1 & p=$!; [[ $p =~ ^[0-9]+$ ]] && echo numeric; wait
