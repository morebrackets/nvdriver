#!/usr/bin/env python3
"""Execute GP106 ACR region/HS parameter construction on CPU fixtures."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    output = Path('target/gp106-hs-wpr')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for index, (debug, primary, shadow, attributes) in enumerate(
        (debug, primary, primary - 0xa0000, attributes)
        for debug in (0, 1) for primary in (0x100000, 0x17fe00000)
        for attributes in (12, 8)
    ):
        o.reset(dict(registers={}, registry={}, sizes={}))
        acr, regions, request, pdesc, sdesc = (o.allocate(0x1000) for _ in range(5))
        desc = o.allocate(0x78, 0xa5)
        payload = bytes((i * 13 + 7) & 255 for i in range(0xa0000))
        cpu_primary, cpu_shadow = o.allocate(len(payload)), o.allocate(len(payload))
        o.cpu.mem_write(cpu_primary, payload)
        o.call('_nv005947rm', acr, o.CHIP, o.RM)
        o.call('_nv005809rm', acr, o.CHIP, o.RM)
        assert o.function_at(o.q(acr + 0x110)) == '_nv016753rm'
        assert o.function_at(o.q(acr + 0x368)) == '_nv016963rm'
        o.wb(acr + 0x385, 0)  # original CPU shadow-copy branch
        o.wd(acr + 0x394, 2)
        o.wd(acr + 0x398, 1)
        o.wq(acr + 0x3a0, regions)
        o.wq(acr + 0x3a8, request)
        at = regions + 56
        for offset, value in ((0, attributes), (4, attributes), (0x10, 2)):
            o.wd(at + offset, value)
        o.wq(at + 0x18, pdesc)
        o.wq(at + 0x20, sdesc)
        o.wq(pdesc + 0x30, len(payload))
        o.wq(sdesc + 0x30, len(payload))
        for offset, value in ((8, 1), (0x20, 1), (0x30, 1)):
            o.wd(request + offset, value)
        o.wq(request + 0x28, pdesc)
        addresses = {pdesc: primary, sdesc: shadow}
        o.install(o.by_name['_nv043721rm'], lambda a: addresses[a[0]] + a[2], replace=True)
        maps = []
        def mapping(args):
            maps.append(['map', addresses[args[1]]])
            return cpu_primary if args[1] == pdesc else cpu_shadow
        def unmap(args):
            assert args[2] == 0x10
            maps.append(['unmap', addresses[args[1]]])
            return 0
        o.install(o.by_name['_nv043739rm'], mapping, replace=True)
        o.install(o.by_name['_nv043773rm'], unmap, replace=True)
        assert o.call('_nv016753rm', o.GPU, acr, desc) == 0
        assert bytes(o.cpu.mem_read(cpu_shadow, len(payload))) == payload
        expected = [['map', primary], ['unmap', primary], ['map', shadow], ['unmap', shadow]]
        assert maps == expected, maps
        assert not [e for e in o.state['events'] if e.startswith('A:')], o.state['events']
        (output / f'descriptor-{index}.bin').write_bytes(o.cpu.mem_read(desc, 0x78))
        # Run the complete HS host runner with the real +110 callback. The
        # prepared signed payload and the CPU descriptor/mapping boundaries
        # are fixtures; capture stops at Falcon+248 before hardware launch.
        source = Path(f'target/gp106-acr/image-{debug}.bin').read_bytes()
        layout_bytes = Path('target/gp106-acr/layout.bin').read_bytes()
        image, layout, uploaded, hs_desc = (o.allocate(n) for n in (len(source), 0x100, len(source), 0x1000))
        o.cpu.mem_write(image, source)
        o.cpu.mem_write(layout, layout_bytes)
        sec2, interface, falcon, lpwr, misc = (o.allocate(0x2000) for _ in range(5))
        o.wq(o.GPU + 0x22c8, lpwr)
        o.wq(o.GPU + 0x1e70, misc)
        o.wq(o.GPU + 0x2308, sec2)
        o.wq(sec2 + 0x1b8, interface)
        o.wq(interface + 0x18, falcon)
        def stub(offset, handler):
            address = o.STOP + offset
            o.cpu.mem_write(address, b'\xc3')
            o.install(address, handler, replace=True)
            return address
        o.wq(acr + 0x1c0, stub(0xe00, lambda a: 0))
        o.wq(acr + 0x158, stub(0xe10, lambda a: 0))
        launched = []
        def launch_arguments(args):
            stack = o.cpu.reg_read(o.UC_X86_REG_RSP)
            launched.append(dict(registers=[args[3], args[4], args[5]], stack=[o.q(stack + i * 8) for i in range(1, 5)]))
            return 0
        o.wq(falcon + 0x248, stub(0xe20, launch_arguments))
        def prepared(args):
            o.wd(args[3], len(source))
            o.wq(args[3] + 8, image)
            o.wq(args[3] + 0x30, layout)
            return 0
        def create(args):
            o.wq(args[0], hs_desc)
            return 0
        o.install(o.by_name['_nv016905rm'], prepared, replace=True)
        for name in ('_nv016965rm', '_nv016748rm', '_nv043691rm', '_nv043704rm', '_nv043699rm'):
            o.install(o.by_name[name], lambda a: 0, replace=True)
        o.install(o.by_name['_nv043694rm'], create, replace=True)
        o.install(o.by_name['_nv043739rm'], lambda a: uploaded if a[1] == hs_desc else mapping(a), replace=True)
        o.install(o.by_name['_nv043773rm'], lambda a: 0 if a[1] == hs_desc else unmap(a), replace=True)
        assert o.call('_nv016741rm', o.GPU, acr, 1, 0) == 0
        assert len(launched) == 1
        assert not [e for e in o.state['events'] if e.startswith('A:')], o.state['events']
        (output / f'hs-{index}.bin').write_bytes(o.cpu.mem_read(uploaded, len(source)))
        rows.append(dict(debug=debug, primary=primary, shadow=shadow, bytes=len(payload),
                         attributes=attributes, mappings=maps, launch=launched[0]))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-hs-wpr-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 _nv016741rm/_nv016753rm/_nv016932rm under Unicorn',
        cases=rows, fixtures='Prepared WPR payload; ordinary framebuffer addresses, CPU mapping, '
                            'allocation/copy and single-GPU sections; original CPU shadow-copy branch',
    ), indent=2) + '\n')
    print(f'GP106 HS WPR: {len(rows)} parameter records and CPU shadow copies')


if __name__ == '__main__':
    main()
