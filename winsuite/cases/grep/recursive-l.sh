# @category: grep
# @exit: 0
# @platform: any
mkdir -p p/q; echo hit > p/1; echo hit > p/q/2; echo no > p/3; grep -rl hit p | sort
