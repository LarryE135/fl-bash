# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
sleep 5 & p=$!; kill $p; wait $p; echo rc=$?
