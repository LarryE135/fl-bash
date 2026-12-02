# @category: xargs
# @exit: 0
# @platform: any
printf 'f1\nf2\n' | xargs -I{} echo "file {} done"
