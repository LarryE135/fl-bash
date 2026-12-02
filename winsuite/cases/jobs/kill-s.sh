# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
sleep 5 & p=$!; kill -s TERM $p; wait $p; echo $?
