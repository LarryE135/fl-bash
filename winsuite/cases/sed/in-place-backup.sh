# @category: sed
# @exit: 0
# @platform: any
printf 'k=v\n' > c.conf; sed -i.bak 's/v/w/' c.conf; cat c.conf c.conf.bak
