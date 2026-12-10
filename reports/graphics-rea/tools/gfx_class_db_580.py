#!/usr/bin/env python3
"""Extract the 580.178.04 CPU-RM class DB for AD10x from nv-kernel.o_binary and rebuild the stock
NV0080_CTRL_GPU_GET_CLASSLIST_V2 answer. Offsets are for the stock-580-kmods nv-kernel.o_binary
(SHA below); located via gpuGetEngClassDescriptorList (_nv030488rm: movl $0x4e,(%rsi); .rodata+0x1fbe0),
the 11-entry noEng list (_nv030648rm, .rodata+0x1fba0) and the 54-entry generic list (.rodata+0x21de0).
Usage: gfx_class_db_580.py NV_KERNEL.o_binary STOCK_CAPTURE.jsonl [SEQ]   (verifies order and set)"""
import struct, json, sys, hashlib
RO = 0x101d6a0                       # file offset of .rodata
GEN, NOENG, ENG = RO + 0x21de0, RO + 0x1fba0, RO + 0x1fbe0
N_GEN, N_NOENG, N_ENG = 54, 11, 78
ENG_INVALID = 0xB33B1500
# engdescs removed by the CPU-RM before the list is read, for a GSP client on a GeForce AD10x (see R11)
# engdesc = NVOC class id << 8 | instance. Removal pass (gpu.c, gpuCheckEngineWithOrderList_KERNEL, bCheckEngineOrder=FALSE):
# default branch (unlisted engine classes) is unsupported -> deleted; PMU is an explicit FALSE.
HDACODEC = 0xA576E200                             # OBJHDACODEC
NVJPEG = {0x2B3A5400 + i for i in range(4)}       # OBJNVJPG: kept only when in GSP static-info engine caps (absent on AD106M)
NO_CPU_ENGINE = {0xDA3DE400, 0xDF891800}          # Gsp (0xcbcc,0xc310), OBJVMMU (0xc58b): default branch -> deleted
READDED_IF_GSP_HAS = (0x85B6, 0xF3D72200)         # class id 0xf3d722 = Pmu (explicit FALSE -> deleted); _nv042134rm: GSP list has class -> _nv013518rm moves it to the end
GRID_DISPLAYLESS = 0xA083

def tables(b):
    gen = list(struct.unpack_from('<%dI' % N_GEN, b, GEN))
    noeng = list(struct.unpack_from('<%dI' % N_NOENG, b, NOENG))
    eng = [struct.unpack_from('<II', b, ENG + 8 * i) for i in range(N_ENG)]
    return gen, noeng, eng

def class_list(b, jpeg_in_caps=False, gsp_has_85b6=True):
    gen, noeng, eng = tables(b)
    rows = [(c, 0) for c in gen + noeng] + eng
    out, last = [], None
    pending = None
    for c, e in rows:
        if e == ENG_INVALID or e == HDACODEC or e in NO_CPU_ENGINE or c == GRID_DISPLAYLESS: continue
        if e in NVJPEG and not jpeg_in_caps: continue
        if (c, e) == READDED_IF_GSP_HAS:
            pending = c; continue
        if c == last: continue
        out.append(c); last = c
    if pending is not None and gsp_has_85b6: out.append(pending)
    return out

if __name__ == '__main__':
    b = open(sys.argv[1], 'rb').read()
    print('nv-kernel.o_binary sha256', hashlib.sha256(b).hexdigest())
    seq = int(sys.argv[3]) if len(sys.argv) > 3 else 49
    r = json.loads(open(sys.argv[2]).readlines()[seq])
    p = bytes.fromhex(r.get('pout') or r['out']); n = struct.unpack_from('<I', p, 0)[0]
    stock = list(struct.unpack_from('<%dI' % n, p, 4))
    mine = class_list(b)
    print(len(mine), len(stock), 'IDENTICAL' if mine == stock else 'DIFFERENT')
    assert mine == stock
