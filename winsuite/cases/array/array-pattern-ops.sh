# @category: array
# @exit: 0
# @platform: any
a=(x.txt y.log z.txt); echo "${a[@]%.*}"; echo "${a[@]/#/pre-}"
