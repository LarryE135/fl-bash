# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{printf "%5.2f|%-5s|%05d|%x|%c|%e\n", 3.14159, "ab", 42, 255, 65, 1234.5}' 
