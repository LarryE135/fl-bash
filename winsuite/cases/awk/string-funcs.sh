# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{s="Hello World"; print substr(s,1,5), index(s,"World"), tolower(s), length(s)}' 
