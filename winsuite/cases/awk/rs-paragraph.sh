# @category: awk
# @exit: 0
# @platform: any
printf 'a\nb\n\nc\nd\n' | awk 'BEGIN{RS=""} {print NR": "$1"+"$2}' 
