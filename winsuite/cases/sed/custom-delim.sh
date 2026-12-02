# @category: sed
# @exit: 0
# @platform: any
echo /usr/local/bin | sed 's#/usr/local#/opt#; s|bin|sbin|' 
