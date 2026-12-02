# @category: grep
# @exit: 0
# @platform: any
echo m1 > f1; echo m2 > f2; grep m f1 f2; grep -h m f1 f2
