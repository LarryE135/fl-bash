# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{print ("10" < "9"), (10 < 9); a="10"; b=9; print (a<b)}' 
