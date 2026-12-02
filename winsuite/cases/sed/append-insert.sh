# @category: sed
# @exit: 0
# @platform: any
sed -e '2a\
after-two' -e '1i\
before-one' 
