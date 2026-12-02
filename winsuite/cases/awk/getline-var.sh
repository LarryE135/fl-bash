# @category: awk
# @exit: 0
# @platform: any
printf 'a\nb\nc\n' | awk 'NR==1{getline x; print "cur=" $0, "next=" x}' 
