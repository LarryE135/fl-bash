# @category: cond
# @exit: 0
# @platform: any
[ a = a ] && echo eq; [ "$x" = "" ] && echo empty; test 5 -lt 7 && echo lt; [ ! -f nope ] && echo neg; [ -n "a" -a -z "" ] && echo and
