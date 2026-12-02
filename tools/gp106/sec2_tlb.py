#!/usr/bin/env python3
"""GP106 VID-root invalidate oracle; native RM/MMU/bus helpers in private RAM."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    o.wb(o.GPU + 0x915, 1)
    o.wd(o.GPU + 0xcac, 0x20)
    obus = o.allocate(0x1000)
    o.call('_nv005953rm', obus, o.CHIP, o.RM)
    o.call('_nv005997rm', obus + 0xe8, o.CHIP, o.RM)
    o.wq(o.GPU + 0x1f78, obus)
    desc = o.allocate(0x1000)
    space, base, per_gpu, walker = [o.allocate(0x1000) for _ in range(4)]
    fmt = o.q(o.q(o.MMU + 0x4b0) + 0x520)
    o.wq(space + 0x88,base)
    o.wd(base + 0x48,1)
    o.wd(space + 0xb8,0x4000000)  # _nv028420rm's ordinary Falcon space flags
    o.wq(per_gpu,fmt)
    o.wq(per_gpu + 8,walker)
    state = {}

    def read(a):
        address = a[3] & 0xffffffff
        if address == 0x100c80:
            key = 'ack_reads' if state['ack'] else 'space_reads'
            limit = state['ack_delay'] if state['ack'] else state['space_delay']
            value = (0x8000 if state['ack'] else 0x10000) if state[key] >= limit else 0
            state[key] += 1
        elif address == 0x70000:
            value = 0 if state['flush_reads'] >= state['flush_delay'] else 3
            state['flush_reads'] += 1
        else:
            value = 0
        o.emit(f'r {address:x} {value:x}')
        return value

    def write(a):
        address, value = a[3] & 0xffffffff, a[4] & 0xffffffff
        if address == 0x100cbc:
            state['ack'] = True
            state['flush_delay'] = state['post_flush_delay']
        elif address == 0x70000:
            state['flush_reads'] = 0
        o.emit(f'w {address:x} {value:x}')
        return 0

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    o.install(o.by_name['_nv053912rm'], write, replace=True)
    o.install(o.by_name['_nv043705rm'], lambda a: 2, replace=True)
    o.install(o.by_name['_nv043717rm'], lambda a: a[0], replace=True)
    o.install(o.by_name['_nv043721rm'], lambda a: state['root'], replace=True)
    o.install(o.by_name['_nv034577rm'],lambda a: per_gpu,replace=True)
    def root(a):
        assert (a[0],a[1],a[2]) == (walker,o.q(fmt + 8),0)
        o.wq(a[3],desc)
        o.wd(a[4],0)
        return 0
    o.install(o.by_name['_nv046244rm'],root,replace=True)
    o.install(o.by_name['_nv059509rm'], lambda a: (o.emit(f't {a[2]:x} {a[3]:x}'),0)[1], replace=True)
    def check(a):
        status = state['check_status']
        o.emit(f'c {a[2]:x} {status:x}')
        return status
    o.install(o.by_name['_nv059505rm'], check, replace=True)
    o.install(o.by_name['_nv059492rm'], lambda a: (o.emit('thread 0 0'),0)[1], replace=True)
    for name in ('_nv047869rm', '_nv046745rm', '_nv046747rm', '_nv046764rm'):
        o.install(o.by_name[name], lambda a: 0, replace=True)
    # The flush timeout diagnostic's GPU callback is an OS-service boundary.
    callback = o.STOP + 0xd00
    o.cpu.mem_write(callback,b'\xc3')
    o.install(callback,lambda a: (o.emit('diagnostic 0 0'),0)[1],replace=True)
    o.wq(o.GPU + 0x1a0,callback)
    output = Path('target/gp106-sec2-tlb')
    output.mkdir(parents=True,exist_ok=True)
    rows=[]
    for publication in (False, True):
        for root in (0x12345000,0x17fff0000):
            for space_delay,ack_delay,pre_delay,flush_delay,status in [
                (s,a,f,f,c) for s,a,f,c in (
                (0,0,0,0),(1,2,2,0),(1,0,0,0x65),
                (0,1,0,0x65),(0,0,1,0x65),(0,0,2,0x65),
                (1,0,0,7),(0,1,0,7),(0,0,2,7),
                )
            ] + [(0,0,2,0,0x65)]:
                state.update(root=root,ack=False,space_reads=0,ack_reads=0,flush_reads=0,
                             space_delay=space_delay,ack_delay=ack_delay,flush_delay=pre_delay,post_flush_delay=flush_delay,
                             check_status=status)
                o.state['events']=[]
                if publication:
                    o.call('_nv039391rm',o.GPU,o.BUS,3)
                o.call('_nv034591rm',space,o.GPU,1)
                events=o.state['events'];index=len(rows)
                (output/f'tlb-{index}.txt').write_text('\n'.join(events)+'\n')
                rows.append(dict(publication=publication,root=root,space_delay=space_delay,ack_delay=ack_delay,
                                 pre_flush_delay=pre_delay,flush_delay=flush_delay,check_status=status,events=len(events)))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-tlb-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST,evidence='E: original Falcon-space invalidate caller, GP106 RM wrapper and HAL helpers',
        cases=rows,fixtures='Per-GPU VM-state/root-walker and owned VID root getters, stable initialized native PF state, '
            'MMIO/clock services and flush-timeout diagnostic callback',
        scope='Ordinary Falcon flags=0x4000000, mode=1; GP106 +180 rejects routed PASID selection: '
            'actual PDB writes, trigger, waits and one post-invalidate flush; '
            'publication additionally executes KernelBus flags=3 with acc1=0 before invalidate; no GPU access',
    ),indent=2)+'\n')
    print(f'GP106 SEC2 TLB: {len(rows)} original traces')


if __name__ == '__main__':
    main()
