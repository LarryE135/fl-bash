# @category: agent
# @exit: 0
# @platform: any
printf 'a=1\nb=2\n' > before; sed 's/b=2/b=3/' before > after; diff -u before after | grep '^[-+][^-+]' 
