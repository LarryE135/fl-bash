# @category: glob
# @exit: 0
# @platform: any
shopt -s extglob; s="  trim  "; echo "[${s##+([[:space:]])}]"; f=img.JPG; echo ${f%.@(jpg|JPG)}
