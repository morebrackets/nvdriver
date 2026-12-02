#!/usr/bin/env python3
"""Original mapped HS runner, native reset/bind/loader/halt, private MMIO."""
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    sec2, mc = o.allocate(0x2000), o.allocate(0x2000)
    o.call('_nv005735rm', sec2, o.CHIP, o.RM)
    o.call('_nv005840rm', sec2, o.CHIP, o.RM)
    o.install(o.by_name['_nv028792rm'], lambda a: 0, replace=True)
    o.call('_nv003365rm', sec2 + 0xe8, o.CHIP)
    o.call('_nv005876rm', o.FALCON, o.CHIP, o.RM)
    o.call('_nv005778rm', o.FALCON, o.CHIP)
    o.call('_nv021629rm', o.FALCON, sec2 + 0xe8)
    o.wq(sec2 + 0x100, o.FALCON)
    o.call(o.q(o.q(sec2 + 0xe8) + 0x60), o.GPU, sec2 + 0xe8, o.FALCON + 0x544)
    o.call('_nv006001rm', mc, o.CHIP, o.RM)
    o.wq(o.GPU + 0x1ea0, mc)
    o.wd(o.GPU + 0xcac, 0x20)
    o.wd(o.FALCON + 0x5ec, 0x28c40800)
    o.wd(o.FALCON + 0x55c, o.d(o.GPU + 0xde0))
    o.wb(o.FALCON + 0x581, 1)
    managed = o.cpu.mem_read(o.FALCON + 0x3a6, 1)[0]
    assert managed in (0, 1)
    header = Path('target/gp106-acr/loader-header.bin').read_bytes()
    size = struct.unpack_from('<I', header, 12)[0]
    code = Path('target/gp106-acr/loader-code.bin').read_bytes()[:size]
    code_at, header_at = o.allocate(size), o.allocate(16)
    o.cpu.mem_write(code_at, code)
    o.cpu.mem_write(header_at, header[:16])
    desc, image, space, table, holder, instance = [o.allocate(0x1000) for _ in range(6)]
    o.wq(space, table)
    o.wq(holder + 8, instance)
    o.wd(holder + 0x10, 2)
    o.wd(holder + 0x14, 2)
    state, registers = {}, {}

    def event(name):
        return lambda a: (o.emit(f'{name} 0 0'), 0)[1]

    def stub(offset, callback):
        address = o.STOP + offset
        o.cpu.mem_write(address, b'\xc3')
        o.install(address, callback, replace=True)
        return address

    def loader(a):
        o.wq(a[2], header_at)
        o.wq(a[3], code_at)
        return 0

    def create(a):
        o.emit(f'create 0 {state["create"]:x}')
        if not state['create']:
            o.wq(o.FALCON + 0x648, space)
            o.wq(o.FALCON + 0x618, holder)
        return state['create']

    def mapping(a):
        assert a[3] == image
        o.emit(f'map 1000 {state["map"]:x}')
        if not state['map']:
            o.wq(a[4], 0x1000)
        return state['map']

    def read(a):
        address = a[3] & 0xffffffff
        value = registers.get(address, 0)
        if address == 0x87008:
            value = 8
        if address == 0x870dc:
            value = 0x5000 if state['request'] else 0
        if address == 0x87100 and state['started']:
            value = 0x10 if state['checks'] >= state['halt_after'] else 0
        o.emit(f'r {address:x} {value:x}')
        return value

    def write(a):
        address, value = a[3] & 0xffffffff, a[4] & 0xffffffff
        o.emit(f'w {address:x} {value:x}')
        registers[address] = value
        if address == 0x870a4:
            state['request'] = True
        if address == 0x87058:
            state['request'] = False
        if address in (0x87100, 0x87130):
            state['started'] = True
        return 0

    def start(a):
        assert (a[2], a[3]) == (0, 0)
        state['checks'] = 0
        o.emit('t 0 0')
        return 0

    def check(a):
        state['checks'] += 1
        status = state['halt_status'] if a[2] == 0x76 else 0
        o.emit(f'c {a[2]:x} {status:x}')
        return status

    def fifo(a):
        assert (a[2], a[4]) in ((0, 8), (8, 6))
        o.wd(a[5], 0x2f if a[2] == 0 else 14)
        return 0

    o.wq(o.FALCON + 0x250, stub(0xe00, loader))
    o.wq(o.FALCON + 0x260, stub(0xe10, create))
    o.wq(o.FALCON + 0x270, stub(0xe20, mapping))
    o.wq(table + 0xe8, stub(0xe30, event('unpin')))
    for name, callback in (
        ('_nv053907rm', read), ('_nv053912rm', write),
        ('_nv059509rm', start), ('_nv059505rm', check),
        ('_nv049598rm', lambda a: (o.emit(f'd {a[0]:x} 0'), 0)[1]),
        ('_nv028817rm', lambda a: o.FALCON),
        ('_nv043721rm', lambda a: 0x3fded000),
        ('_nv026107rm', lambda a: (o.emit('unmap 0 0'), 0)[1]),
        ('_nv060602rm', event('destroy')), ('_nv043704rm', event('release')),
        ('_nv043699rm', event('descriptor')), ('_nv052701rm', event('free')),
    ):
        o.install(o.by_name[name], callback, replace=True)
    o.install(o.q(o.FIFO + 0x1b8), fifo, replace=True)
    for name in ('_nv047869rm', '_nv046745rm', '_nv046747rm'):
        o.install(o.by_name[name], lambda a: 0, replace=True)
    output = Path('target/gp106-sec2-run')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for mc80, cpuctl, create_status, map_status, halt_after, halt_status in (
        (0x70, 0, 0, 0, 0, 0), (0, 0x40, 0, 0, 2, 0),
        (0x70, 0, 0x51, 0, 0, 0), (0x70, 0, 0, 0x1f, 0, 0),
        (0x70, 0, 0, 0, 3, 0x65), (0x70, 0, 0, 0, 2, 7),
    ):
        state.update(create=create_status, map=map_status, request=False, started=False,
                     halt_after=halt_after, halt_status=halt_status, checks=0)
        registers.clear()
        registers.update({0x80: mc80, 0x20c: 0x20000000, 0x200: 0x100,
                          0x873c0: 0x200, 0x8712c: 0xca0e1136, 0x87040: 0x71,
                          0x87048: 0x103, 0x87004: 0x200, 0x87108: 0x100,
                          0x87100: cpuctl, 0x87604: 0xff, 0x87090: 0x1234,
                          0x870a4: 0xff00, 0x87058: 0x100})
        descriptor = bytearray(0x54)
        struct.pack_into('<I', descriptor, 0x20, 1)
        struct.pack_into('<Q', descriptor, 0x40, 0x200)
        o.cpu.mem_write(desc, bytes(descriptor))
        for off in (0x582, 0x583, 0x3b1, 0x3b5):
            o.wb(o.FALCON + off, 0)
        o.wb(o.FALCON + 0x3a7, 1)
        o.wb(o.FALCON + 0x3aa, 1)
        o.wq(o.FALCON + 0x618, 0)
        o.wq(o.FALCON + 0x648, 0)
        o.state['events'] = []
        result = o.status(o.call('_nv028470rm', o.GPU, o.FALCON, desc, 1, 2, 1,
                                 stack=(1, 1, image, 0)))
        events = o.state['events']
        index = len(rows)
        (output / f'run-{index}.txt').write_text('\n'.join(events) + '\n')
        rows.append(dict(mc80=mc80, cpuctl=cpuctl, create=create_status, map=map_status,
                         halt_after=halt_after, halt_status=halt_status, result=result,
                         events=len(events), running=o.cpu.mem_read(o.FALCON + 0x3b1, 1)[0],
                         irq=registers[0x87004]))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-run-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original instructions under Unicorn',
        interrupt_managed=managed, cases=rows,
        scope='Complete mapped synchronous _nv028470rm, actual MC/reset/bind/loader/start/halt '
              'and outer restoration; VM create/map/unmap/unpin/destroy and backing release '
              'are service fixtures. A loader getter fixture supplies retained firmware bytes '
              'to the native loader transfer. '
              'No GPU access or firmware execution.',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 mapped runner: {len(rows)} original traces; interrupt_managed={managed}')


if __name__ == '__main__':
    main()
