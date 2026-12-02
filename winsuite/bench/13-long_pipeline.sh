# @category: 长管道：10 级管道处理 10 万行
seq 1 100000 | sed 's/1/one/' | grep -v 7 | awk '{print $1}' | tr a-z A-Z | cut -c1-6 | sort | uniq | head -n 50000 | tail -n 100 | wc -l
