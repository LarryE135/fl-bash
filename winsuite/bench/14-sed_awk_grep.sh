# @category: sed/awk/grep 各处理 5 万行文件
seq 1 50000 > n.txt; sed -n '/99/p' n.txt | wc -l; awk '{s+=$1} END{print s}' n.txt; grep -c 5 n.txt; grep -q 49999 n.txt && echo hit
