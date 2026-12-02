#!/usr/bin/env python3
"""GP106 PRAMIN copy/flags-4 visibility traces from original instructions."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    out = Path('target/gp106-upload')
    out.mkdir(parents=True, exist_ok=True)
    rows = []
    for index, address in enumerate((0x120008, 0x17ffe0004)):
        o.reset(dict(registers={}, registry={}, sizes={}))
        o.wb(o.GPU + 0x915, 1)
        raw = [0xa0000020]
        events = []
        memory = {}
        def read(args):
            at = args[3] & 0xffffffff
            value = raw[0] if at == 0x1700 else memory.get(((raw[0] & 0xffffff) << 16) + at - 0x700000, 0)
            events.append(['r', at, value])
            return value
        def write(args):
            at, value = args[3] & 0xffffffff, args[4] & 0xffffffff
            events.append(['w', at, value])
            if at == 0x1700:
                raw[0] = value
            else:
                assert 0x700000 <= at < 0x800000
                memory[((raw[0] & 0xffffff) << 16) + at - 0x700000] = value
            return 0
        o.install(o.by_name['_nv053907rm'], read, replace=True)
        o.install(o.by_name['_nv053912rm'], write, replace=True)
        o.install(o.by_name['_nv043705rm'], lambda a: 2, replace=True)
        o.install(o.by_name['_nv043721rm'], lambda a: address, replace=True)
        source, desc = o.allocate(36), o.allocate(0x1000)
        data = bytes((i * 13 + 7) & 255 for i in range(36))
        o.cpu.mem_write(source, data)
        assert o.function_at(o.q(o.BUS + 0x4a8)) == '_nv039391rm'
        assert o.call('_nv039507rm', o.GPU, o.BUS, desc, 0, source, len(data)) == 0
        assert raw[0] == 0xa0000020
        assert not [e for e in o.state['events'] if e.startswith('A:')], o.state['events']
        (out / f'write-{index}.txt').write_text(''.join(f'{op} {at:x} {value:x}\n' for op, at, value in events))
        rows.append(dict(address=address, bytes=len(data), events=len(events)))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-pramin-original.json').write_text(json.dumps(dict(
        evidence='E: original GP106-bound _nv039507rm/_nv039391rm/_nv039386rm instructions',
        original_sha256=o.DIGEST, cases=rows,
        fixtures='Native initialized single PF (GPU+915=1, reset/blocked flags clear), '
                 'owned framebuffer address, register memory model and OS services',
    ), indent=2) + '\n')
    print(f'GP106 PRAMIN: {len(rows)} original write/window/visibility traces')


if __name__ == '__main__':
    main()
