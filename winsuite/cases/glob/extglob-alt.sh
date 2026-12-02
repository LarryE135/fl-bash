# @category: glob
# @exit: 2
# @platform: any
touch a.jpg b.png c.gif; shopt -s extglob; echo *.@(jpg|png); echo +(a|b).*
