#!/usr/bin/env python3
"""Random scripts: one input source (pipe / heredoc / here-string / file redirect / exec fd /
dup'ed fd), a random sequence of consumers that each take an exact amount (read variants,
child sh read, $(read), ( read ), function, eval, source, pipeline stage, background job with
explicit stdin, while-read-break, head -n on seekable files, exec dup + read -u, whitelist
builtins, applets that do not read stdin), then a final consumer that drains the rest.
Every step is deterministic under bash (no buffered mid-stream readers on pipes).
usage: gen_fuzz.py N SEED > cases.txt
"""
import random, sys

N = int(sys.argv[1]); SEED = int(sys.argv[2])
R = random.Random(SEED)


def data_cmd(r):
    kind = r.choice(["seq", "seq_big", "printf_mixed", "long", "crlf", "noeol", "awk_var"])
    if kind == "seq":
        return f"seq 1 {r.randint(5, 60)}", True
    if kind == "seq_big":
        return f"seq 1 {r.choice([3000, 20000, 70000])}", True
    if kind == "printf_mixed":
        return "printf 'a b\\n\\nc\\\\d\\n e \\n f\\tg\\n1\\n2\\n3\\n4\\n5\\n6\\n7\\n8\\n9\\n10\\n'", True
    if kind == "long":
        n = r.choice([400, 600, 5000, 70000])
        return f"awk 'BEGIN{{for(i=1;i<=30;i++){{s=\"\"; while(length(s)<{n}*(i%3)) s=s \"y\"; print i \":\" length(s) \":\" s}}}}'", True
    if kind == "crlf":
        return "printf 'l1\\r\\nl2\\r\\nl3\\r\\nl4\\r\\nl5\\r\\nl6\\r\\nl7\\r\\nl8\\r\\n'", True
    if kind == "noeol":
        return "printf '1\\n2\\n3\\n4\\n5\\n6\\nlast'", True
    return f"awk 'BEGIN{{for(i=1;i<=40;i++){{s=\"\"; for(j=0;j<(i*37)%700;j++) s=s \"z\"; print i, s}}}}'", True


V = [0]


def var():
    V[0] += 1
    return f"v{V[0]}"


def short(v):
    # print a compact fingerprint of a variable (long lines would make diffs unreadable)
    return f'"${{#{v}}}:${{{v}:0:12}}"'


def step(r, src, fd_extra):
    seekable = src in ("file", "execfd")
    choices = ["read", "read", "read", "readopt", "sh", "cmdsub", "subshell", "func", "eval", "stage",
               "bg", "loopbreak", "whitelist", "applet_noinput", "readu", "src", "group", "cmdsub_sh",
               "timeout_sh", "awk_system", "find_exec", "readt"]
    if seekable:
        choices += ["head", "head", "ext_head"]
    c = r.choice(choices)
    v = var()
    if c == "read":
        return f"read -r {v}; echo {short(v)}"
    if c == "readopt":
        o = r.choice(["-n 3", "-N 2", "-d :", "-d ''", "", "-n 1"])
        ifs = r.choice(["", "IFS= ", "IFS=: "])
        return f"{ifs}read {o} -r {v}; echo \"rc=$? \"{short(v)}"
    if c == "readt":
        return f"read -r -t 5 {v}; echo \"t=$? \"{short(v)}"
    if c == "sh":
        return f"/bin/sh -c 'read -r q; echo \"sh=${{#q}}\"'"
    if c == "cmdsub":
        return f"{v}=$(read -r q; echo \"${{#q}}\"); echo \"cs=${v}\""
    if c == "cmdsub_sh":
        return f"{v}=$(/bin/sh -c 'read -r q; echo ${{#q}}'); echo \"css=${v}\""
    if c == "subshell":
        return f"( read -r q; echo \"sub=${{#q}}\" )"
    if c == "func":
        return f"fn_r; echo \"fn=${{#FV}}\""
    if c == "eval":
        return f"eval 'read -r {v}'; echo \"ev=${{#{v}}}\""
    if c == "src":
        return f". \"$D/src\"; echo \"src=${{#SV}}\""
    if c == "stage":
        return r.choice([f"read -r q | cat", f"{{ read -r q; echo \"st=${{#q}}\"; }} | cat", f"exec 7<&0; echo x | {{ read -r -u 7 q; echo \"st7=${{#q}}\"; }}; exec 7<&-"])
    if c == "bg":
        return f"{{ read -r q; echo \"bg=${{#q}}\"; }} <&0 & wait"
    if c == "loopbreak":
        k = r.randint(1, 4)
        return f"n=0; while read -r {v}; do n=$((n+1)); [ $n -ge {k} ] && break; done; echo \"lb=$n \"{short(v)}"
    if c == "whitelist":
        return r.choice([":", "true", "printf -v PV %s x", "test 1", "let LX=1", "declare DX=1", "export EX=1",
                         "set -- a b", "shift", "cd .", "OPTIND=1; getopts a o -a", "echo -n", "[ 1 ]", "unset UX"])
    if c == "applet_noinput":
        return r.choice(["seq 1 2 >/dev/null", "basename /a/b >/dev/null", "echo x | cat >/dev/null", "printf 'k\\n' | wc -l >/dev/null",
                         "dirname /a/b >/dev/null", "true | true", "ls / >/dev/null"])
    if c == "readu":
        return f"exec 8<&0; read -r -u 8 {v}; exec 8<&-; echo \"u=\"{short(v)}"
    if c == "group":
        return f"{{ read -r {v}; }}; echo \"g=${{#{v}}}\""
    if c == "timeout_sh":
        return "timeout 5 /bin/sh -c 'read -r q; echo \"to=${#q}\"'"
    if c == "awk_system":
        return "awk 'BEGIN{system(\"read -r q; echo aw=${#q}\")}'"
    if c == "find_exec":
        return "find \"$D/one\" -exec /bin/sh -c 'read -r q; echo \"fe=${#q}\"' \\;"
    if c == "head":
        return f"head -n {r.randint(1, 3)} | wc -c | tr -d ' '"
    if c == "ext_head":
        return f"/usr/bin/head -n {r.randint(1, 3)} | wc -l | tr -d ' '"
    raise AssertionError(c)


def final(r):
    return r.choice(["cat | wc -lc | tr -s ' ' | sed 's/^ //'", "cat | cksum", "mapfile -t rest; echo \"rest=${#rest[@]}\"",
                     "while read -r z; do :; done; echo \"lastz=${#z}\"", "awk 'END{print \"awkNR=\" NR}'", "wc -l | tr -d ' '"])


def case(i):
    r = random.Random(SEED * 100003 + i)
    V[0] = 0
    dc, _ = data_cmd(r)
    src = r.choice(["pipe", "pipe", "heredoc", "herestring", "file", "execfd"])
    steps = [step(r, src, None) for _ in range(r.randint(3, 9))]
    body = "\n".join(steps + [final(r)])
    pre = ("D=$(mktemp -d); touch \"$D/one\"; printf 'read -r SV\\n' > \"$D/src\"\n"
           "fn_r(){ read -r FV; }\n")
    post = "\nrm -rf \"$D\""
    if src == "pipe":
        s = f"{dc} | {{\n{body}\n}}"
    elif src == "heredoc":
        s = f"{{\n{body}\n}} <<EOT\n$({dc})\nEOT"
    elif src == "herestring":
        s = f"{{\n{body}\n}} <<< \"$({dc})\""
    elif src == "file":
        s = f"{dc} > \"$D/in\"\n{{\n{body}\n}} < \"$D/in\""
    else:
        s = f"{dc} > \"$D/in\"\nexec 0< \"$D/in\"\n{body}"
    return f"### fuzz-{SEED}-{i}-{src}\n{pre}{s}{post}\n"


for i in range(N):
    sys.stdout.write(case(i))
