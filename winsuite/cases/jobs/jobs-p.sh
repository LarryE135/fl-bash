# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
sleep 5 & p=$!; [ "$(jobs -p)" = "$p" ] && echo same; kill $p; wait 2>/dev/null; true
