# @category: scope
# @exit: 0
# @platform: any
f(){ declare -g G=glob; local L=loc; }; f; echo "$G [${L-}]"
