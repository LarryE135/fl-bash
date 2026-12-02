# @category: sed
# @exit: 0
# @platform: any
printf 'x=1 # c\n# full\ny=2\n' | sed -e 's/#.*//' -e '/^ *$/d' 
