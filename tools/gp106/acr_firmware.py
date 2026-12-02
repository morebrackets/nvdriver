#!/usr/bin/env python3
"""Extract GP106 ACR records and execute original unpack/signature instructions.

No GPU access. Uses the existing relocated 580.178.04 instruction harness.
The output contains signed payload data, never proprietary host executable code.
"""
import hashlib
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o
from ls_firmware import collect as collect_ls


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    o.call('_nv005947rm', o.FALCON, o.CHIP, o.RM)
    o.call('_nv006035rm', o.PMUOBJ, o.CHIP, o.RM)
    getter = o.q(o.FALCON + 0x1f0)
    assert o.function_at(getter) == '_nv016888rm'
    assert o.function_at(o.q(o.PMUOBJ + 0x3d8)) == '_nv052308rm'
    pmu_bindings = {f'{slot:#x}': o.function_at(o.q(o.PMUOBJ + slot))
                    for slot in (0x2f0, 0x2f8, 0x308, 0x368, 0x370, 0x3d8)}
    assert pmu_bindings['0x2f0'] == '_nv052401rm'
    assert pmu_bindings['0x2f8'] == '_nv052406rm'
    bundle = o.call(getter, o.FALCON)
    canonical = lambda address: address - o.BASES['.rodata'] + 0x111d660
    assert canonical(bundle) == 0x1143150
    assert o.d(bundle) == 6
    # Valid sleepable process context; allocation/copy/fill are CPU fixtures.
    o.install(o.by_name['_nv049765rm'], lambda args: 0)
    records = []
    decoded = {}
    for index in range(o.d(bundle)):
        tag, address = o.d(bundle + 8 + 16 * index), o.q(bundle + 16 + 16 * index)
        size, stored, flags = o.d(address), o.d(address + 4), o.d(address + 0x10)
        payload = bytes(o.cpu.mem_read(o.q(address + 8), stored))
        target = o.allocate(size + 0x100)
        o.cpu.mem_write(target, b'\xa5' * (size + 0x100))
        assert o.call('_nv017881rm', address, target, size) == 0
        assert bytes(o.cpu.mem_read(target + size, 0x100)) == b'\xa5' * 0x100
        decoded[tag] = bytes(o.cpu.mem_read(target, size))
        records.append(dict(descriptor=canonical(address), bundle=canonical(bundle), tag=tag,
                            decoded_size=size, stored_bytes=stored, flags=flags, payload=payload))
    assert list(decoded) == [0x23, 0x18, 0x3d, 0x39, 0x3b, 0x3a]

    # SEC2's own getter supplies the HS bootstrap loader. No GR object or
    # PMU firmware image is needed to execute this data-selection path.
    sec2 = o.allocate(0x1000)
    for binder in ('_nv006010rm', '_nv006011rm'):
        o.call(binder, sec2, o.CHIP, o.RM)
    assert o.function_at(o.q(sec2 + 0x3a0)) == '_nv055663rm'
    loader_bundle = o.call(o.q(sec2 + 0x3a0), sec2)
    assert canonical(loader_bundle) == 0x11401d8
    o.call('_nv005876rm', o.SPACE, o.CHIP, o.RM)
    falcon_bindings = {f'{slot:#x}': o.function_at(o.q(o.SPACE + slot))
                      for slot in (0x98, 0xa8, 0x1c8, 0x248, 0x250, 0x260, 0x268, 0x270, 0x278)}
    assert falcon_bindings['0x250'] == '_nv028502rm'
    loader_getter = o.q(o.SPACE + 0x250)
    o.wq(o.GPU + 0x2308, sec2)
    header_out, code_out = o.allocate(8), o.allocate(8)
    assert o.call(loader_getter, o.GPU, o.SPACE, header_out, code_out) == 0
    loader = {}
    for index in range(o.d(loader_bundle)):
        tag = o.d(loader_bundle + 8 + 16 * index)
        address = o.q(loader_bundle + 16 + 16 * index)
        size, stored, flags = o.d(address), o.d(address + 4), o.d(address + 0x10)
        target = o.q(header_out if tag == 0x12 else code_out)
        loader[tag] = bytes(o.cpu.mem_read(target, size))
        records.append(dict(descriptor=canonical(address), bundle=canonical(loader_bundle),
                            tag=tag, decoded_size=size, stored_bytes=stored, flags=flags,
                            payload=bytes(o.cpu.mem_read(o.q(address + 8), stored))))
    assert set(loader) == {0x12, 0x23}
    cached = (o.q(header_out), o.q(code_out))
    header_out, code_out = o.allocate(8, 0xa5), o.allocate(8, 0x5a)
    assert o.call(loader_getter, o.GPU, o.SPACE, header_out, code_out) == 0
    assert (o.q(header_out), o.q(code_out)) == cached

    version = o.q(o.FALCON + 0x370)
    assert o.function_at(version) == '_nv016945rm'
    assert o.call(version, o.GPU, o.FALCON, 0, 0) == 0
    o.wq(o.GPU + 0x2120, o.PMUOBJ)
    output = Path('target/gp106-acr')
    output.mkdir(parents=True, exist_ok=True)
    (output / 'loader-header.bin').write_bytes(loader[0x12])
    (output / 'loader-code.bin').write_bytes(loader[0x23])
    for debug in (0, 1):
        o.state['case']['registers'] = {0x10ac08: debug << 20}
        image = o.allocate(len(decoded[0x23]))
        production, development, patch = (o.allocate(0x100) for _ in range(3))
        o.cpu.mem_write(image, decoded[0x23])
        o.cpu.mem_write(production, decoded[0x3d])
        o.cpu.mem_write(development, decoded[0x39])
        o.cpu.mem_write(patch, decoded[0x3b] + decoded[0x3a])
        assert o.call('_nv016965rm', o.GPU, o.FALCON, image, production, development, patch,
                      stack=(patch + 4, len(decoded[0x39]), 1, 0, 0, 0)) == 0
        (output / f'image-{debug}.bin').write_bytes(o.cpu.mem_read(image, len(decoded[0x23])))
    (output / 'layout.bin').write_bytes(decoded[0x18])
    assert not [event for event in o.state['events'] if event.startswith('A:')]

    ls_records, ls_signatures = collect_ls(o, canonical)
    records.extend(ls_records)
    assert not [event for event in o.state["events"] if event.startswith("A:")]

    table, payloads = bytearray(), bytearray()
    header_bytes = 48 + 64 * len(records)
    for record in records:
        while (header_bytes + len(payloads)) & 7:
            payloads.append(0)
        offset = header_bytes + len(payloads)
        table += struct.pack('<8I', *(record[name] for name in
            ('descriptor', 'bundle', 'tag', 'decoded_size', 'stored_bytes', 'flags')), offset, 0)
        table += hashlib.sha256(record['payload']).digest()
        payloads += record['payload']
    container = b'NVRSFW01' + struct.pack('<II', 1, len(records)) + bytes.fromhex(o.DIGEST)
    container += table + payloads
    pack_path = Path('target/firmware/nvidia-rs/580.178.04/gp106-acr.fw')
    pack_path.parent.mkdir(parents=True, exist_ok=True)
    pack_path.write_bytes(container)
    report = dict(original_sha256=o.DIGEST, evidence='E: original instructions under Unicorn',
                  bundle='0x1143150', getter='_nv016888rm', debug_fuse='_nv052308rm',
                  pmu_bindings=pmu_bindings, falcon_bindings=falcon_bindings,
                  pack=str(pack_path), records=[{k: v for k, v in r.items() if k != 'payload'}
                                                for r in records],
                  unpack_cases=14, signature_cases=2, loader_getter_cases=2,
                  ls_signatures=ls_signatures,
                  loader_bundle='0x11401d8',
                  fixture_supplied='CPU services, valid process context, fuse register words, '
                                   'no GPU access; original signature-version getter executes',
                  scope='GP106 HS, PMU/SEC2 LS and bootstrap loader data preparation; '
                        'no WPR authentication, Falcon launch or PMU communication')
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-acr-firmware-original.json').write_text(json.dumps(report, indent=2) + '\n')
    print('GP106 ACR: 14 unpack records, PMU/SEC2 LS assets, 2 signature and 2 loader cases')


if __name__ == '__main__':
    main()
