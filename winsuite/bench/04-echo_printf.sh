# @category: 5000 次 echo + printf
for i in $(seq 1 5000); do echo "line $i"; printf "%s %d\n" abc $i; done > out.txt; wc -l < out.txt
