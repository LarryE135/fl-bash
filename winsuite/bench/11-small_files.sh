# @category: 大量小文件：建 500 个、读、grep、删
mkdir -p many; for i in $(seq 1 500); do printf 'id=%d\n' $i > many/f$i.txt; done
cat many/*.txt | wc -l; grep -l 'id=4' many/*.txt | wc -l; find many -name '*.txt' | wc -l; rm -rf many
