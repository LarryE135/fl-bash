# @category: scope
# @exit: 0
# @platform: any
a=(g); f(){ local -a a=(l1 l2); echo ${#a[@]}; }; f; echo ${a[@]}
