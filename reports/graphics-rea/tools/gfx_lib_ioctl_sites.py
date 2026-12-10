import re,sys,collections
call=re.compile(r"call\s+[0-9a-f]+ <(ioctl|open|open64|openat|mmap|mmap64|dlopen)@plt>")
imm=re.compile(r"\$0x([0-9a-f]+),%(esi|edx|rsi|rdx)\b")
for lib in sys.argv[1:]:
    cnt=collections.Counter(); reqs=collections.Counter(); sites=[]
    win=[]
    for ln in open(f"/home/anis-abdellatif/rea/disasm/{lib}.dis",errors="ignore"):
        m=call.search(ln)
        if m:
            cnt[m[1]]+=1
            if m[1]=="ioctl":
                cands=[int(x.group(1),16) for w in win[-8:] for x in [imm.search(w)] if x]
                sites.append((ln.split(":")[0].strip(),cands[-1] if cands else None))
                for c in cands[-1:]:
                    reqs[c]+=1
        win.append(ln)
        if len(win)>16: win.pop(0)
    print("==",lib,dict(cnt))
    top=[(hex(k),v) for k,v in reqs.most_common(14)]
    print("  ioctl request immediates:",top)
    print("  ioctl call sites:",len(sites),"first:",[(a,hex(c) if c else None) for a,c in sites[:6]])
