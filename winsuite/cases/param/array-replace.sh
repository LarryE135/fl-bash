# @category: param
# @exit: 0
# @platform: any
a=(apple banana cherry); echo ${a[@]/a/A} ${a[@]//a/_} ${a[@]#?} ${a[@]%y}
