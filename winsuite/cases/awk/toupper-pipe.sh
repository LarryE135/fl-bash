# @category: awk
# @exit: 0
# @platform: any
printf 'x y\n' | awk '{print toupper($0)}' | awk '{print length($0)}' 
