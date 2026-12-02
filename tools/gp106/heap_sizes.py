#!/usr/bin/env python3
"""Verify GP106 heap input producers with original instructions; no GPU access."""
import itertools
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    # Verify the selected producers before the template replaces cross-object
    # queries with fixtures. reset() restores that template for every case.
    o.call('_nv005935rm', o.MEMMGR, o.CHIP, o.RM)
    o.call('_nv005914rm', o.MMU, o.CHIP, o.RM)
    o.call('_nv005915rm', o.MMU, o.CHIP, o.RM)
    bindings = {f'MemoryManager+{slot:x}': o.function_at(o.q(o.MEMMGR + slot))
                for slot in (0x308, 0x310, 0x318, 0x1d8)}
    bindings['KernelGmmu+128'] = o.function_at(o.q(o.MMU + 0x128))
    for binder in ('_nv005883rm', '_nv005886rm', '_nv005887rm', '_nv005888rm',
                   '_nv005889rm', '_nv005890rm', '_nv005782rm'):
        o.call(binder, o.GRAPHICS, o.CHIP, o.RM)
    bindings['Graphics+d88'] = o.function_at(o.q(o.GRAPHICS + 0xd88))
    assert bindings == {
        'MemoryManager+308': '_nv043920rm', 'MemoryManager+310': '_nv043958rm',
        'MemoryManager+318': '_nv043978rm', 'MemoryManager+1d8': '_nv043943rm',
        'KernelGmmu+128': '_nv040795rm', 'Graphics+d88': '_nv031652rm',
    }, bindings
    output = Path('target/gp106-memory')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for pma, regions, attribute, fault in itertools.product(
            (0, 1), (0, 1), (0, 0x123456, 0xffffffff), (0, 0x1000, 0xffffffff)):
        o.reset(dict(registers={}, registry={}, sizes={}))
        o.wb(o.MEMMGR + 0x41b, pma)
        o.wb(o.MEMMGR + 0x41a, regions)
        sizes = (attribute, o.call('_nv043958rm'), o.call('_nv043978rm'),
                 o.call('_nv043943rm', o.GPU, o.MEMMGR), fault)
        rows.append(' '.join(f'{v:x}' for v in (attribute, pma, regions, fault)) + ';' +
                    ' '.join(f'{v:x}' for v in sizes))
    (output / 'heap-sizes.txt').write_text('\n'.join(rows) + '\n')
    fault_rows = []
    for disabled, nonreplay, replay, entries in itertools.product(
            (0, 1), range(4), range(4), (0, 1, 0x1000, 0xffffffff)):
        o.reset(dict(registers={0x2a78: entries}, registry={}, sizes={}))
        o.wb(o.MMU + 0x469, disabled)
        o.wd(o.GPU + 0x5308, nonreplay << 18)
        o.wd(o.GPU + 0x530c, replay << 10)
        size = o.call('_nv040795rm', o.GPU, o.MMU)
        fault_rows.append(' '.join(f'{v:x}' for v in (disabled, nonreplay, replay, entries, size)) +
                          ';' + ' '.join(o.state['events']))
    (output / 'fault-heap.txt').write_text('\n'.join(fault_rows) + '\n')

    # Context descriptor lookup, post-discovery values and HAL count queries are
    # explicit fixtures; the entire _nv031652rm arithmetic/cache body executes.
    descriptor_lookup = lambda a: o.state['case']['descriptor']
    o.install(o.by_name['_nv029329rm'], descriptor_lookup)
    discovery, limits, tpcs, multiplier = (o.SERVICE + 0xa00 + 16 * i for i in range(4))
    # Terminate translation blocks at virtual service entries. Unlike the
    # original .text, the freshly mapped service page otherwise contains zeros.
    for address in (discovery, limits, tpcs, multiplier):
        o.cpu.mem_write(address, b'\xc3')
    o.install(discovery, lambda a: 0)
    o.install(limits, lambda a: o.state['case']['caps'][0 if a[1] == 0x1c else 1])
    o.install(tpcs, lambda a: o.state['case']['tpcs'])
    o.install(multiplier, lambda a: o.state['case']['caps'][2])
    attributes = []
    for cached, reserve, alternate, extra, caps, count, entries, alpha in itertools.product(
            (0xffffffff, 0, 0x1234), (0, 1), (0, 1), (0, 1),
            ((1, 2, 1), (3, 5, 1), (3, 5, 2), (0xffffffff, 2, 2)),
            (0, 3, 10), (0x200, 0xffffffff), (0x80, 0xffffffff)):
        o.reset(dict(registers={}, registry={}, sizes={}, caps=caps, tpcs=count))
        descriptor = o.allocate(0x40)
        result = o.allocate(4)
        o.state['case']['descriptor'] = descriptor
        o.wd(descriptor + 8, cached)
        o.wd(descriptor + 0xc, entries)
        o.wd(descriptor + 0x18, alpha)
        o.wd(descriptor + 0x20, 0x1000)
        o.wq(o.GRAPHICS + 0xd80, discovery)
        o.wq(o.GRAPHICS + 0xc90, tpcs)
        o.wq(o.GRAPHICS + 0xc78, multiplier)
        o.wd(o.GRAPHICS + 0x1600, 0)
        o.wb(o.GRAPHICS + 0x15c0, reserve)
        o.wb(o.GRAPHICS + 0x15c1, alternate)
        o.wq(o.GPU + 0x420, limits)
        o.wq(o.GPU + 0x2018, o.FALCON)
        o.wb(o.FALCON + 0x1a8, extra)
        assert o.call('_nv031652rm', o.GPU, o.GRAPHICS, result) == 0
        assert o.d(result) == o.d(descriptor + 8)
        inputs = (cached, reserve, *caps, count, alternate, entries, 0x1000, alpha, extra)
        attributes.append(' '.join(f'{v:x}' for v in inputs) + f';{o.d(result):x}')
    (output / 'attribute-heap.txt').write_text('\n'.join(attributes) + '\n')
    report = dict(original_sha256=o.DIGEST, evidence='E: original instructions under Unicorn',
                  bindings=bindings,
                  heap_cases=len(rows), fault_cases=len(fault_rows), attribute_cases=len(attributes),
                  oracle_directory=str(output),
                  executed=['_nv043958rm', '_nv043978rm', '_nv043943rm', '_nv043942rm',
                            '_nv040795rm', '_nv040722rm', '_nv040936rm', '_nv043742rm', '_nv031652rm'],
                  fixture_supplied='Object flags, descriptor entries, post-discovery GR counts and '
                                   'metadata lookup; no hardware or GR discovery execution')
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-heap-sizes-original.json').write_text(json.dumps(report, indent=2) + '\n')
    print(f'GP106 heap producers: {len(rows)} sizes, {len(fault_rows)} fault, '
          f'{len(attributes)} attribute cases')


if __name__ == '__main__':
    main()
