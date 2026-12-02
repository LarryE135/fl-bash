# @category: quoting
# @exit: 0
# @platform: any
echo $'tab\there' $'nl\nx' $'\x41\101\u4e2d' $'\e' | od -c | head -3
