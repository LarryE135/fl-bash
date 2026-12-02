# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
(sleep 0.5; exit 3) & (sleep 0.1; exit 4) & wait -n; echo first=$?; wait; echo all
