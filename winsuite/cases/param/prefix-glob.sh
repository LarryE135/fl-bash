# @category: param
# @exit: 0
# @platform: any
f=file.tar.gz; echo ${f%.*} ${f%%.*} ${f#*.} ${f##*.} ${f%[.]gz}
