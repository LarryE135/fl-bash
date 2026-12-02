# @category: param
# @exit: 0
# @platform: any
s=hello; echo ${s^} ${s^^} ${s^^[lo]}; t=WORLD; echo ${t,} ${t,,} ${t,,[WO]}; u=aBc; echo ${u~} ${u~~}
