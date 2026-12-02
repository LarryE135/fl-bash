# @category: xargs
# @exit: 0
# @platform: any
true | xargs echo ran; true | xargs -r echo norun; echo end
