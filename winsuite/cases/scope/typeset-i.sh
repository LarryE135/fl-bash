# @category: scope
# @exit: 0
# @platform: any
declare -i n; n="2+3"; echo $n; n+=1; echo $n; declare -l lo=ABC; declare -u up=abc; echo $lo $up
