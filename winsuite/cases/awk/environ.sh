# @category: awk
# @exit: 0
# @platform: any
FOO=bar awk 'BEGIN{print ENVIRON["FOO"]}' 
