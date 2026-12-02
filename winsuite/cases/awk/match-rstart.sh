# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{if (match("foo123bar", /[0-9]+/)) print RSTART, RLENGTH}' 
