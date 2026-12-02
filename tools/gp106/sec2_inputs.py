#!/usr/bin/env python3
"""GP106 SEC2 PTOP/FIFO input oracle; private emulated memory only."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    registers = {}
    # Native PF accessibility predicates; no device or OS access is performed.
    o.install(o.q(o.GPU + 0x558), lambda a: 0, replace=True)
    o.install(o.by_name['_nv030927rm'], lambda a: 1, replace=True)
    o.install(o.by_name['_nv030214rm'], lambda a: 1, replace=True)

    def read(a):
        address = a[3] & 0xffffffff
        value = registers.get(address, 0)
        o.emit(f'r {address:x} {value:x}')
        return value

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    output_dir = Path('target/gp106-sec2-inputs')
    output_dir.mkdir(parents=True, exist_ok=True)
    rows = []
    for bit in (0, 14, 22, 31):
        for runlist in (0, 3, 7):
            for with_gr in (False, True):
                o.reset(dict(registers={}, registry={}, sizes={}))
                o.wb(o.GPU + 0x915, 1)
                o.wd(o.GPU + 0xcac, 0x20)
                registers.clear()
                registers.update({0x2004: 0x10001, 0x2390: 1 << runlist})
                words = [0x80000005 | (5 << 3), 0x80000003 | (13 << 2),
                         0x3e | (bit << 9) | (11 << 15) | (runlist << 21) | (2 << 26)]
                if with_gr:
                    words = [0x80000005 | (1 << 3), 0x80000003,
                             0x3e | (12 << 9) | (runlist << 21)] + words
                registers.update({0x22700 + i * 4: word for i, word in enumerate(words)})
                output = o.allocate(8)
                lookup = o.q(o.FIFO + 0x1b8)
                assert o.call(lookup, o.GPU, o.FIFO, 0, 0x28c40800, 8, output) == 0
                assert o.d(output) == 0x2f
                assert o.call(lookup, o.GPU, o.FIFO, 8, 0x2f, 6, output) == 0
                assert o.d(output) == bit
                mc, engines, low, high = [o.allocate(n) for n in (0x2000, 0x20, 8, 8)]
                o.call('_nv006001rm', mc, o.CHIP, o.RM)
                o.wq(o.GPU + 0x1ea0, mc)
                o.call('_nv017883rm', engines, 0xb3)
                o.call('_nv017897rm', engines, 0xb3, 0x2f)
                assert o.call(o.q(mc + 0x158), o.GPU, mc, engines, 1, low, high) == 0
                assert (o.d(low), o.d(high)) == (1 << bit, 0)
                events = o.state['events']
                assert all(e.startswith('r ') for e in events), events
                index = len(rows)
                (output_dir / f'inputs-{index}.txt').write_text('\n'.join(events) + '\n')
                rows.append(dict(bit=bit, runlist=runlist, with_gr=with_gr,
                                 mc_engine=0x2f, enable_mask=o.d(low), reads=len(events)))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-inputs-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        functions=['_nv027760rm', '_nv027885rm', '_nv027886rm', '_nv040255rm', '_nv043618rm'],
        cases=rows, fixtures='Native PF accessibility predicates, CPU allocation/copy, PTOP/MMIO values',
        scope='Full native PTOP table construction, SEC2 descriptor/MC/enable-bit translation and MC mask; '
              'synthetic valid PTOP inputs, no actual-card discovery and no GPU access',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 inputs: {len(rows)} full native discovery/mask traces')


if __name__ == '__main__':
    main()
