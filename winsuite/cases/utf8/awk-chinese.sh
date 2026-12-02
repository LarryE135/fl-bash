# @category: utf8
# @exit: 0
# @platform: any
printf '张三 90\n李四 85\n' | awk '{s+=$2; print $1} END{print "平均", s/NR}' 
