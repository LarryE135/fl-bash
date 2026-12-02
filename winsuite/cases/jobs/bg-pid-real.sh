# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
sleep 0.3 & p=$!; kill -0 $p && echo alive; wait $p; echo rc=$?
