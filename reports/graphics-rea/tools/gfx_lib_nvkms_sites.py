import re,sys,collections
lib=sys.argv[1]
call=re.compile(r"^\s*([0-9a-f]+):\s+call\s+[0-9a-f]+ <ioctl@plt>")
req=re.compile(r"\$0x((?:40|80|c0|c1|00)[0-9a-f]{6}),%(?:e|r)\w+")
cmd=re.compile(r"movabs \$0x([0-9a-f]+),%rax")
cmdl=re.compile(r"movl\s+\$0x([0-9a-f]+),(?:0x)?[0-9a-fx]*\(%rsp\)")
rows=[];win=[]
for ln in open(f"/home/anis-abdellatif/rea/disasm/{lib}.dis",errors="ignore"):
    m=call.match(ln)
    if m:
        r=None;c=None
        for w in reversed(win[-70:]):
            x=req.search(w)
            if x and r is None: r=int(x.group(1),16)
            y=cmd.search(w)
            if y and c is None: c=int(y.group(1),16)
        rows.append((m[1],r,c))
    win.append(ln)
    if len(win)>80: win.pop(0)
tp=collections.Counter(); nvkms=collections.Counter()
for a,r,c in rows:
    t=chr((r>>8)&0xff) if r else "?"
    tp[(t,hex(r) if r else None)]+=1
    if r and ((r>>8)&0xff)==0x6d and c is not None: nvkms[c&0xffffffff]+=1
print(lib,"sites",len(rows)); print(" by request:",sorted(tp.items(),key=lambda x:-x[1])[:20]); print(" NVKMS cmd(low32 of nearby movabs):",sorted(nvkms.items()))
