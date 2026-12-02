# @category: awk
# @exit: 0
# @platform: any
awk '{print $1 > "names.txt"} END{close("names.txt")}' && cat names.txt
