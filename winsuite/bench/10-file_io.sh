# @category: 文件 IO：逐行追加 3000 行再逐行读回
for i in $(seq 1 3000); do echo "row $i payload-payload-payload" >> data.txt; done
n=0; while IFS= read -r l; do n=$((n+${#l})); done < data.txt; echo $n
cp data.txt d2.txt; cat data.txt d2.txt > d3.txt; wc -c < d3.txt
