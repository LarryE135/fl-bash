# @category: scope
# @exit: 0
# @platform: any
echo $( echo a$( echo b$( echo c ) ) ); x=$( (echo deep) ); echo $x
