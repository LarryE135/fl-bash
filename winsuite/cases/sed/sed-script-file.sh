# @category: sed
# @exit: 0
# @platform: any
printf 's/a/A/g\n/bob/d\n' > s.sed; sed -f s.sed
