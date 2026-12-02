# @category: cond
# @exit: 0
# @platform: any
touch f; chmod 644 f; [[ -r f ]] && echo r; [[ -w f ]] && echo w; [[ -x f ]] || echo nx; chmod +x f; [[ -x f ]] && echo x
