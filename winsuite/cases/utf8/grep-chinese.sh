# @category: utf8
# @exit: 0
# @platform: any
printf '第一行\n第二行 error\n第三行\n' > 日志.log; grep -n error 日志.log; grep -c 行 日志.log
