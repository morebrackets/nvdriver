#!/usr/bin/env python3
"""Original GP106 LSFM image composition with only PMU and SEC2 registered.

Firmware decoding is verified separately. Prepared legacy Falcon records are
explicit fixtures; all client selection, headers, placement and writing execute
the original bodies. No GR object or physical GPU access is involved.
"""
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o
from unicorn.x86_const import UC_X86_REG_RIP, UC_X86_REG_RSI


def run(case_id, base, debug, pmu_hwcfg, sec2_hwcfg):
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={0x10ac08: debug << 20}, registry={}, sizes={}))
    # Preserve the real C++ cast for constructed objects. The GPU block alone
    # is a harness fixture without a class header.
    def cast(args):
        if args[0] == o.GPU:
            return o.GPU
        o.cpu.reg_write(UC_X86_REG_RSI, o.d(args[1] + 4))
        o.cpu.reg_write(UC_X86_REG_RIP, o.by_name['_nv049082rm'])
        return None
    o.install(o.by_name['_nv005245rm'], cast, replace=True)
    o.install(o.by_name['_nv049765rm'], lambda args: 0, replace=True)
    # This service boundary supplies already decoded, normalized firmware data.
    o.install(o.by_name['_nv028614rm'], lambda args: 0, replace=True)
    pmux, sec2, acr, lsfm = (o.allocate(0x2000) for _ in range(4))
    pmu = pmux + 8
    o.call('_nv005744rm', pmux, o.CHIP, o.RM)
    o.call('_nv005735rm', sec2, o.CHIP, o.RM)
    o.call('_nv005840rm', sec2, o.CHIP, o.RM)
    o.call('_nv005947rm', acr, o.CHIP, o.RM)
    o.call('_nv005809rm', acr, o.CHIP, o.RM)
    o.call('_nv006000rm', lsfm, o.CHIP, o.RM)
    o.call('_nv005835rm', lsfm, o.RM, o.CHIP)
    for offset, value in ((0x2120, pmu), (0x2308, sec2), (0x2318, acr), (0x2310, lsfm)):
        o.wq(o.GPU + offset, value)
    assert (o.cpu.mem_read(acr + 0x37f, 1)[0], o.cpu.mem_read(acr + 0x388, 1)[0]) == (1, 0)
    assert o.cpu.mem_read(sec2 + 0x513, 1)[0] == 0
    o.install(o.by_name['_nv028792rm'], lambda args: 0, replace=True)
    falcons = []
    for name, owner, owner_offset, instance_offset, engine, identifier in (
        ('pmu', pmu, 0xe8, 0x200, 0xf3d72200, 0),
        ('sec2', sec2, 0xe8, 0x1b8, 0x28c40800, 7),
    ):
        falcon = o.allocate(0x1000)
        o.call('_nv005876rm', falcon, o.CHIP, o.RM)
        o.call('_nv003365rm', owner + owner_offset, o.CHIP)
        assert o.cpu.mem_read(owner + owner_offset + 0x13, 1)[0] == 1
        o.wq(owner + owner_offset + 0x18, falcon)
        o.wq(owner + instance_offset, owner + owner_offset)
        o.wq(falcon + 0x5d8, owner + owner_offset)
        signature = Path(f'target/gp106-acr/ls-{name}-{0 if name == "pmu" else 0x27:x}.bin').read_bytes()
        wrapped = o.allocate(200)
        o.cpu.mem_write(wrapped, struct.pack('<Q', 0xc800010001) + signature)
        descriptor = Path(f'target/gp106-acr/ls-{name}-12.bin').read_bytes()
        if int.from_bytes(descriptor[8:12], 'little') < 4:
            descriptor = descriptor[:0x50] + bytes(4) + descriptor[0x50:]
        layout = o.allocate(len(descriptor))
        o.cpu.mem_write(layout, descriptor)
        image = Path(f'target/gp106-acr/ls-{name}-23.bin').read_bytes()
        data = o.allocate(len(image))
        o.cpu.mem_write(data, image)
        o.wq(falcon + 0x3e0, data)
        o.wq(falcon + 0x3e8, layout)
        o.wq(falcon + 0x3f0, wrapped)
        o.wd(falcon + 0x400, len(image))
        o.wb(falcon + 0x408, 1)
        o.wb(falcon + 0x3a2, int(name == 'sec2'))
        o.wd(falcon + 0x560, 0 if name == 'pmu' else 6)
        o.wd(falcon + 0x5ec, engine)
        o.wd(falcon + 0x608, identifier)
        o.wd(falcon + 0x650, 1)
        first = o.allocate(4)
        o.wd(first, 2)
        o.wq(falcon + 0x5e0, first)
        falcons.append(falcon)
    for index, falcon in enumerate(falcons):
        o.wq(o.GPU + 0x3bc8 + index * 8, falcon)
    o.wd(o.GPU + 0x3e00, len(falcons))
    o.call('_nv006032rm', pmu + 0xa00, o.CHIP, o.RM)
    o.state['case']['registers'].update({0x10a108: pmu_hwcfg, 0x87108: sec2_hwcfg})
    serial = [0]
    def service(handler):
        address = o.STOP + 0xc00 + 16 * serial[0]
        serial[0] += 1
        o.cpu.mem_write(address, b'\xc3')
        o.install(address, handler, replace=True)
        return address
    vbios, child, table = (o.allocate(0x1000) for _ in range(3))
    o.wq(o.GPU + 0x20c8, vbios)
    o.wq(vbios + 0x270, service(lambda args: 0))
    o.wq(pmu + 0xb08, child)
    o.wq(child, table)
    o.wq(table + 0x40, service(lambda args: 0))
    # SEC2's DMEM-size accessor is a hardware boundary; PMU+a00+50
    # executes its original register read using the case's HWCFG word.
    o.install(o.by_name['_nv028454rm'], lambda args: (sec2_hwcfg >> 1) & 0x1ff00, replace=True)
    region = o.allocate(0x1000)
    blob = o.allocate(0x100000)
    subs = {}
    def subdescriptor(args):
        handle = o.allocate(0x40)
        subs[handle] = (args[3] & 0xffffffff, args[4])
        o.wq(args[0], handle)
        return 0
    o.install(o.by_name['_nv043717rm'], lambda args: args[0], replace=True)
    o.install(o.by_name['_nv043696rm'], subdescriptor, replace=True)
    o.install(o.by_name['_nv043699rm'], lambda args: 0, replace=True)
    o.install(o.by_name['_nv043721rm'], lambda args: base + subs.get(args[0], (0, 0))[0], replace=True)
    o.install(o.by_name['_nv044028rm'], lambda args: blob, replace=True)
    o.install(o.by_name['_nv044029rm'], lambda args: 0, replace=True)
    status = o.call('_nv043236rm', o.GPU, lsfm)
    assert status == 0, ('init', status, o.state['events'][-12:])
    request = o.q(lsfm + 0x1a8)
    assert request
    assert struct.unpack('<5I', o.cpu.mem_read(request - 0x18, 20)) == (1, 0xa0000, 0x20000, 12, 12)
    o.wq(request + 8, region)
    status = o.call('_nv043238rm', o.GPU, lsfm)
    assert status == 0, ('load', status, o.state['events'][-12:])
    status = o.call('_nv043215rm', o.GPU, lsfm, region)
    assert status == 0, ('write', status, o.state['events'][-12:])
    assert not [event for event in o.state['events'] if event.startswith('A:')], o.state['events']
    count = int.from_bytes(o.cpu.mem_read(lsfm + 0x192, 2), 'little')
    total = o.d(lsfm + 0x194)
    assert (count, total) == (2, 0x82000)
    path = Path(f'target/gp106-acr/wpr-{case_id}.bin')
    path.write_bytes(o.cpu.mem_read(blob, total))
    return dict(file=str(path), region_base=base, debug=debug, pmu_hwcfg=pmu_hwcfg,
                sec2_hwcfg=sec2_hwcfg, count=count, total_bytes=total,
                request=list(struct.unpack('<5I', o.cpu.mem_read(request - 0x18, 20))),
                events=o.state['events'])


def main():
    cases = []
    for base in (0x40000, 0x17f000000):
        for debug in (0, 1):
            for pmu, sec2 in ((0x20000, 0x20000), (0x30000, 0x28000)):
                cases.append(run(len(cases), base, debug, pmu, sec2))
    report = dict(original_sha256=o.DIGEST, evidence='E: original instructions under Unicorn',
                  bodies=['_nv003365rm', '_nv043197rm', '_nv043236rm', '_nv043238rm',
                          '_nv043215rm', '_nv028607rm', '_nv028571rm'],
                  fixtures='Prepared PMU/SEC2 Falcon records, CPU services, register aperture; '
                           '028614 is a decoded-data boundary; SEC2 DMEM accessor is supplied',
                  scope='Two-client host WPR composition; no hardware authentication, '
                        'Falcon launch, GR initialization or PMU communication', cases=cases)
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-wpr-original.json').write_text(json.dumps(report, indent=2) + '\n')
    print(f'GP106 original WPR: {len(cases)} cases, PMU+SEC2 only, 0x82000 bytes')


if __name__ == '__main__':
    main()
