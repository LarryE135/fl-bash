# @category: xargs
# @exit: 0
# @platform: any
printf 'a,b,c' | xargs -d , -n1 echo
