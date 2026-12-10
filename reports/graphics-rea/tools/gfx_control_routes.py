import re,sys
R="/home/anis-abdellatif/dev/wt/nvdriver/gfx-r0/"
tab={}
for l in open(R+"src/nvidia/src/rmapi/control_table.rs"):
    m=re.match(r"\s*m\((0x[0-9a-f]+), (0x[0-9a-f]+), (0x[0-9a-f]+), (\d+), (\d+), (\d+)\),",l)
    if m: tab[int(m[2],16)]=(int(m[3],16),int(m[5]),int(m[6]))
names={}
for l in open(R+"reports/graphics-rea/R8-seed-gap-list.md"):
    p=[x.strip() for x in l.split("|")]
    if len(p)>4 and p[1]=="control": names[int(p[2],16)]=p[3]
F=[(0x1,"NO_GPUS_LOCK"),(0x2,"NO_GPUS_ACCESS"),(0x4,"PRIV"),(0x8,"NONPRIV"),(0x40,"PHYSICAL"),(0x80,"INTERNAL"),(0x100,"RO"),(0x400,"CACHEABLE"),(0x20000,"CACHE_BY_INPUT"),(0x800000,"PERSIST_CACHE")]
print("| cmd | name [S] | params B | flags | handler | executes on GSP client |\n|---|---|---|---|---|---|")
for c,n in sorted(names.items()):
    if c not in tab: print(f"| {c:#x} | {n} | | not in table | | |"); continue
    fl,sz,h=tab[c]
    fs=",".join(x for b,x in F if fl&b)
    where="GSP (RPC, ROUTE_TO_PHYSICAL)" if fl&0x40 else "CPU-RM (local handler)"
    print(f"| {c:#x} | {n} | {sz} | {fl:#x} {fs} | _nv{h:06d}rm | {where} |")
