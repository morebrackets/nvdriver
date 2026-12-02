#!/usr/bin/env python3
"""Execute original GP106 multi-region heap selection/splitting; no GPU access."""
import itertools
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def read_regions():
    return [(*row, o.cpu.mem_read(o.MEMMGR + 0x858 + n * 0x28 + 0x24, 1)[0])
            for n, row in enumerate(o.regions())]


def write_regions(rows):
    o.wd(o.MEMMGR + 0x850, len(rows))
    for n, row in enumerate(rows):
        address = o.MEMMGR + 0x858 + n * 0x28
        for offset, value in zip((0, 8, 16), row[:3]):
            o.wq(address + offset, value)
        o.wb(address + 0x18, row[3])
        o.wd(address + 0x1c, row[4])
        o.cpu.mem_write(address + 0x20, bytes(row[5:]))


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    callback = o.SERVICE + 0x900
    def sizes(args):
        for pointer, size in zip(args[2:5], o.state['case']['components']):
            o.wq(pointer, size)
        return 0
    o.install(callback, sizes)
    console_callback = o.SERVICE + 0x910
    o.install(console_callback, lambda a: o.state['case']['supports_console'])
    cases = []
    for reserved, protected, performance, iso_mask, confidential, components in itertools.product(
            (0, 1), (0, 1), ((2, 9, 6), (6, 2, 6)), range(8), (0, 1),
            ((0x10000, 0, 0), (0x200000, 0x10000, 0x40000), (0, 0, 0))):
        rows = []
        for n, (base, end) in enumerate(((0, 0x40000000), (0x40000000, 0x42000000),
                                         (0x42000000, 0x180000000))):
            rows.append((base, end - 1, 0, reserved if n == 1 else 0,
                         performance[n], 1, iso_mask >> n & 1,
                         protected if n == 1 else 0, 0, 0))
        o.reset(dict(registers={}, registry={}, sizes={}, components=components))
        write_regions(rows)
        o.wq(o.MEMMGR + 0x820, 0x180000000)
        o.wq(o.MEMMGR + 0x300, callback)
        o.wq(o.HEAPOBJ + 0x68, 0)
        o.wq(o.HEAPOBJ + 0x70, 0x180000000)
        if confidential:
            o.wq(o.GPU + 0x23c0, o.CONFIDENTIAL)
            o.wb(o.CONFIDENTIAL + 0x231, 1)
        o.call('_nv043817rm', o.GPU, o.MEMMGR)
        assertions = [int(e[2:], 16) for e in o.state['events'] if e.startswith('A:')]
        assigned = read_regions()
        if not assertions:
            o.call('_nv044072rm', o.GPU, o.MEMMGR)
        cases.append(dict(before=rows, components=components, confidential=confidential,
                          assertions=assertions, assigned=assigned, after=read_regions()))
    output = Path('target/gp106-memory/regions.txt')
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(encode(cases))
    console = []
    for size, feature, supported in itertools.product(
            (0, 0x1000, 0x40000, 0x400000, 0x4000000), (0, 1), (0, 1)):
        o.reset(dict(registers={0x100ce0: 0x6a, 0x12006c: 6}, registry={}, sizes={},
                     console_feature=feature, console=(o.MASK, size), supports_console=supported))
        o.wq(o.MEMSYS + 0xc50, console_callback)
        assert o.call('_nv043995rm', o.GPU, o.MEMMGR) == 0
        console.append(f'{size:x} {feature:x} {supported:x};' +
                       ' '.join(','.join(f'{v:x}' for v in row) for row in read_regions()))
    output.with_name('console.txt').write_text('\n'.join(console) + '\n')
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-regions-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        cases=len(cases), asserting_cases=sum(bool(c['assertions']) for c in cases),
        console_cases=len(console), console_oracle=str(output.with_name('console.txt')),
        oracle=str(output), executed=['_nv043817rm', '_nv044072rm', '_nv044000rm'],
        fixture_supplied='Three heap-size outputs, region descriptors, normal physical heap bounds; '
                         'no onlining or heap-limit override; no hardware access',
    ), indent=2) + '\n')
    print(f'GP106: {len(cases)} original multi-region cases; {output}')


def encode(cases):
    def regions(rows):
        return ' '.join(','.join(f'{v:x}' for v in row) for row in rows)
    return ''.join(';'.join((
        ' '.join(f'{v:x}' for v in (*case['components'], case['confidential'])),
        regions(case['before']), ' '.join(f'{v:x}' for v in case['assertions']),
        regions(case['assigned']), regions(case['after']),
    )) + '\n' for case in cases)


if __name__ == '__main__':
    main()
