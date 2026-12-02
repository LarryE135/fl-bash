# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
for d in 3 1 2; do (sleep 0.$d; exit $d) & done; for i in 1 2 3; do wait -n; echo $?; done
