#!/usr/bin/env python3
"""GP106 PMU/SEC2 LS record selection in the original CPU instruction harness.

No GR object is constructed. Falcon architecture 1 is a fixture of the already
verified legacy Falcon configuration; LSFM properties and getters execute.
"""
from pathlib import Path
import struct


def collect(o, canonical):
    pmux = o.allocate(0x2000)
    pmu = pmux + 8
    o.call('_nv005744rm', pmux, o.CHIP, o.RM)
    o.call('_nv005852rm', pmu, o.RM, o.CHIP)
    falcon = o.allocate(0x1000)
    o.call('_nv005876rm', falcon, o.CHIP, o.RM)
    o.wq(o.q(pmu + 0x200) + 0x18, falcon)
    o.wd(falcon + 0x650, 1)
    lsfm = o.allocate(0x1000)
    o.call('_nv006000rm', lsfm, o.CHIP, o.RM)
    o.call('_nv005835rm', lsfm, o.RM, o.CHIP)
    assert o.cpu.mem_read(lsfm + 0x190, 1)[0] == 0
    o.wq(o.GPU + 0x2310, lsfm)
    # Clear Falcon+3a9 selects the regular bundle when ACR is present too.
    o.wb(falcon + 0x3a9, 0)
    pmu_bundle = o.call('_nv052119rm', o.GPU, pmu)
    assert canonical(pmu_bundle) == 0x1143768
    assert o.function_at(o.q(pmu + 0x318)) == '_nv052098rm'
    signature = o.call('_nv052142rm', o.GPU, pmu)
    assert o.function_at(o.q(pmu + 0x378)) == '_nv052124rm'
    assert canonical(signature) == 0x114b120

    sec2 = o.allocate(0x2000)
    o.call('_nv005735rm', sec2, o.CHIP, o.RM)
    o.call('_nv005840rm', sec2, o.CHIP, o.RM)
    assert o.function_at(o.q(sec2 + 0x2d8)) == '_nv055720rm'
    sec2_bundle = o.call(o.q(sec2 + 0x2d8), sec2)
    assert canonical(sec2_bundle) == 0x11404c8
    records, decoded, inventory = [], {}, []

    def record(name, address, bundle=0, tag=0):
        size, stored, flags = o.d(address), o.d(address + 4), o.d(address + 0x10)
        target = o.allocate(size + 64)
        o.cpu.mem_write(target + size, b'\xa5' * 64)
        assert o.call('_nv017881rm', address, target, size) == 0
        assert bytes(o.cpu.mem_read(target + size, 64)) == b'\xa5' * 64
        data = bytes(o.cpu.mem_read(target, size))
        decoded[(name, tag)] = data
        records.append(dict(descriptor=canonical(address), bundle=canonical(bundle) if bundle else 0,
                            tag=tag, decoded_size=size, stored_bytes=stored, flags=flags,
                            payload=bytes(o.cpu.mem_read(o.q(address + 8), stored))))
        if tag == 0x27 or address == signature:
            count = int.from_bytes(data[84:88], 'little')
            assert count <= 11
            inventory.append(dict(client=name, descriptor=f'{canonical(address):#x}',
                falcon_id=int.from_bytes(data[72:76], 'little'),
                version=int.from_bytes(data[80:84], 'little'),
                dependencies=[struct.unpack_from('<II', data, 88 + 8 * i) for i in range(count)],
                production_present=any(data[:32]), debug_present=any(data[32:64])))
        return data

    for name, bundle in (('pmu', pmu_bundle), ('sec2', sec2_bundle)):
        for index in range(o.d(bundle)):
            tag = o.d(bundle + 8 + 16 * index)
            record(name, o.q(bundle + 16 + 16 * index), bundle, tag)
    record('pmu', signature)
    output = Path('target/gp106-acr')
    output.mkdir(parents=True, exist_ok=True)
    for (name, tag), data in decoded.items():
        (output / f'ls-{name}-{tag:x}.bin').write_bytes(data)
    assert [entry['falcon_id'] for entry in inventory] == [7, 0]
    return records, inventory
