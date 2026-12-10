import json,re,struct,collections,sys
H="/home/anis-abdellatif/dev/wt/nvdriver/ad106-hdmi-validation/target/references/open-580.178.04/src/common/sdk/nvidia/inc/nvos.h"
txt=open(H,errors="ignore").read()
fields={}   # prefix -> (hi,lo)
vals=collections.defaultdict(dict)
for m in re.finditer(r"#define\s+(NVOS32_ATTR2?_\w+)\s+(\d+):(\d+)",txt): fields[m[1]]=(int(m[2]),int(m[3]))
for m in re.finditer(r"#define\s+(NVOS32_ATTR2?_\w+)\s+\(?(0x[0-9a-fA-F]+|\d+)[uU]?\)?",txt):
    for f in fields:
        if m[1].startswith(f+"_"): vals[f][int(m[2],0)]=m[1][len(f)+1:]
types={int(m[2],0):m[1] for m in re.finditer(r"#define\s+(NVOS32_TYPE_\w+)\s+\(?(0x[0-9a-fA-F]+|\d+)",txt)}
def dec(v,pre):
    out=[]
    for f,(hi,lo) in fields.items():
        if f.startswith(pre) and (f.startswith("NVOS32_ATTR2_")==(pre=="NVOS32_ATTR2_")):
            x=(v>>lo)&((1<<(hi-lo+1))-1)
            if x: out.append(f[len(pre):]+"="+vals[f].get(x,hex(x)))
    return " ".join(out)
for f in sys.argv[1:]:
    c=collections.Counter(); n=0
    for l in open("/home/anis-abdellatif/dev/nvdriver/captures/gfx580/"+f+".1.jsonl"):
        r=json.loads(l)
        if r["nr"]!="0x4a": continue
        p=bytes.fromhex(r["pin"]); n+=1
        func=struct.unpack_from("<I",p,8)[0]
        if func!=2 or len(p)<152: c[("func",func,len(p))]+=1; continue
        typ,flg,attr,fmt=struct.unpack_from("<IIII",p,48); a2=struct.unpack_from("<I",p,144)[0]
        size,=struct.unpack_from("<Q",p,88)
        po=bytes.fromhex(r["pout"]); st=struct.unpack_from("<I",po,20)[0]
        c[(types.get(typ,typ),hex(flg),dec(attr,"NVOS32_ATTR_"),dec(a2,"NVOS32_ATTR2_"),"st=%d"%st)]+=1
    print("==",f,n,"records")
    for k,v in c.most_common(25): print(v,k)
