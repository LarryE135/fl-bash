# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
{ sleep 0.2; echo late; } & echo early; wait
