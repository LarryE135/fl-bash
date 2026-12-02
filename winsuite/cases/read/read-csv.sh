# @category: read
# @exit: 0
# @platform: any
while IFS=, read -r name age city; do echo "$name is $age in $city"; done
