# @category: find
# @exit: 0
# @platform: any
mkdir 'a dir'; touch 'a dir/f 1.txt'; find . -name '*.txt' | sort
