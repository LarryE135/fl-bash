# @category: glob
# @exit: 0
# @platform: any
touch a.txt b.txt c.log; GLOBIGNORE='a*'; echo *
