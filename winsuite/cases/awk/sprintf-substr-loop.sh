# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{for(i=1;i<=3;i++){s=sprintf("%s[%02d]", s, i)}; print s, substr(s, 5)}' 
