#!/usr/bin/env python3
"""GP106 ordinary valid framebuffer PTE policy, original mapping instructions."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    space, table, holder, descriptor, attrs, source, state, node, output, count = (
        o.allocate(n) for n in (0x1000, 0x1000, 0x100, 0x1000, 0x28, 0x100, 0x100, 0x40, 0x1000, 8))
    fmt = o.q(o.q(o.MMU + 0x4b0) + 0x520)
    o.wq(holder, fmt)
    o.wq(space, table)
    serial = [0]
    def service(handler):
        at = o.STOP + 0xc00 + serial[0] * 16
        serial[0] += 1
        o.cpu.mem_write(at, b'\xc3')
        o.install(at, handler, replace=True)
        return at
    o.wq(table + 0xa0, service(lambda a: 0x10000))
    o.wq(table + 0x1d8, service(lambda a: 0))
    o.wq(o.BUS + 0x4a8, service(lambda a: 0))
    o.install(o.by_name['_nv034577rm'], lambda a: holder, replace=True)
    captured = []
    def map_range(args):
        spec = args[4]
        captured.append([o.q(spec), bytes(o.cpu.mem_read(o.q(spec + 8), 0x88))])
        return 0
    o.wq(table + 0x160, service(map_range))
    o.wd(source + 0xc, 1)
    # Ordinary pitch kind, no compression metadata. The original mapper
    # generates the valid/aperture/volatility/protection/atomic template.
    o.cpu.mem_write(attrs, bytes(0x28))
    args = (o.GPU, o.GMMU, space, descriptor, 0, 0x1000)
    stack = (0x5fff, 0x7ff, source, 0, attrs, 0, 1, 1, 0, 0, 0xffffffffffffffff, 0, 0, 4096)
    assert o.call('_nv026124rm', *args, stack=stack) == 0
    assert len(captured) == 1
    level, raw_state = captured[0]
    o.cpu.mem_write(state, raw_state)
    template = o.q(state + 0x60)
    assert template == 1, hex(template)
    o.wq(state + 0x80, output)
    o.wq(node, level)
    o.wq(node + 8, state)
    o.wq(node + 0x18, 4096)
    context = o.allocate(0x40)
    o.wq(context + 8, o.GPU)
    physical = [0]
    o.install(o.by_name['_nv026114rm'], lambda a: physical[0] + a[1] * 4096, replace=True)
    out = Path('target/gp106-pte-policy')
    out.mkdir(parents=True, exist_ok=True)
    rows = []
    for index, address in enumerate((0x180000, 0x17fff0000, (1 << 37) - 0x5000)):
        physical[0] = address
        o.wd(state + 0x18, 0)
        o.call('_nv013508rm', context, node, 1, 5, count)
        data = bytes(o.cpu.mem_read(output, 40))
        assert [int.from_bytes(data[i:i+8], 'little') for i in range(0, 40, 8)] == [((address + i * 4096) >> 12) << 8 | 1 for i in range(5)]
        (out / f'ptes-{index}.bin').write_bytes(data)
        rows.append(dict(address=address, entries=5))
    assert not [e for e in o.state['events'] if e.startswith('A:')], o.state['events']
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-pte-policy-original.json').write_text(json.dumps(dict(
        evidence='E: original _nv026124rm template construction and _nv013508rm address insertion',
        original_sha256=o.DIGEST, template=template, cases=rows,
        inputs=dict(flags='0x7ff', valid=1, aperture=1, volatile=0, kind=0, page_bytes=4096),
        fixtures='Address-space format getters and walker boundary; native single PF, ordinary '
                 'valid contiguous VID mapping; _nv026096rm allocation policy is outside this oracle',
    ), indent=2) + '\n')
    print('GP106 PTE policy: original template and 15 final PTEs')


if __name__ == '__main__':
    main()
