# @category: glob
# @exit: 2
# @platform: any
touch a.txt b.log c.sh; shopt -s extglob; echo !(*.txt)
