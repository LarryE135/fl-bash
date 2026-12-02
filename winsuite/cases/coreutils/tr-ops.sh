# @category: coreutils
# @exit: 0
# @platform: any
echo 'Hello, World!' | tr -d '[:punct:]' | tr 'a-z' 'A-Z' | tr -s 'L' 
