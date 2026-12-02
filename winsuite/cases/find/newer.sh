# @category: find
# @exit: 0
# @platform: any
touch -d 2020-01-01 old; sleep 0.01; touch ref; touch new; find . -newer old -type f | sort
