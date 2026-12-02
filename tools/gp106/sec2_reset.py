#!/usr/bin/env python3
"""GP106 SEC2 reset oracle with original interface, MC and scrub helpers."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    sec2, mc = o.allocate(0x2000), o.allocate(0x2000)
    o.call('_nv005735rm', sec2, o.CHIP, o.RM)
    o.call('_nv005840rm', sec2, o.CHIP, o.RM)
    # Child allocation is a service boundary; original interface properties
    # and Falcon attachment still execute, including ordinary DMEM selection.
    o.install(o.by_name['_nv028792rm'], lambda a: 0, replace=True)
    o.call('_nv003365rm', sec2 + 0xe8, o.CHIP)
    o.call('_nv005876rm', o.FALCON, o.CHIP, o.RM)
    o.call('_nv005778rm', o.FALCON, o.CHIP)
    o.call('_nv021629rm', o.FALCON, sec2 + 0xe8)
    o.wq(sec2 + 0x100, o.FALCON)
    o.call(o.q(o.q(sec2 + 0xe8) + 0x60), o.GPU, sec2 + 0xe8, o.FALCON + 0x544)
    assert [o.d(o.FALCON + x) for x in (0x548, 0x550)] == [0x87000, 0x87600]
    assert o.cpu.mem_read(o.FALCON + 0x621, 1)[0] == 0
    o.call('_nv006001rm', mc, o.CHIP, o.RM)
    o.wq(o.GPU + 0x1ea0, mc)
    o.wd(o.GPU + 0xcac, 0x20)
    o.wd(o.FALCON + 0x5ec, 0x28c40800)
    o.wd(o.FALCON + 0x55c, o.d(o.GPU + 0xde0))
    o.wb(o.FALCON + 0x581, 1)
    registers, state = {}, {}

    def read(a):
        address = a[3] & 0xffffffff
        value = registers.get(address, 0)
        if address == 0x8710c:
            value = 6 if state['checks'] < state['scrub_delay'] else 0
        o.emit(f'r {address:x} {value:x}')
        return value

    def write(a):
        address, value = a[3] & 0xffffffff, a[4] & 0xffffffff
        registers[address] = value
        o.emit(f'w {address:x} {value:x}')
        return 0

    def start(a):
        assert (a[2], a[3]) == (0, 0)
        state['checks'] = 0
        o.emit('t 0 0')
        return 0

    def check(a):
        assert a[2] == 0x56
        state['checks'] += 1
        status = 0x65 if state['timeout'] else 0
        o.emit(f'c 56 {status:x}')
        return status

    def fifo(a):
        assert (a[2], a[4]) in ((0, 8), (8, 6))
        o.wd(a[5], 0x2f if a[2] == 0 else state['bit'])
        return 0

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    o.install(o.by_name['_nv053912rm'], write, replace=True)
    o.install(o.by_name['_nv049598rm'], lambda a: (o.emit(f'd {a[0]:x} 0'), 0)[1], replace=True)
    o.install(o.by_name['_nv059509rm'], start, replace=True)
    o.install(o.by_name['_nv059505rm'], check, replace=True)
    o.install(o.q(o.FIFO + 0x1b8), fifo, replace=True)
    for name in ('_nv047869rm', '_nv046745rm', '_nv046747rm'):
        o.install(o.by_name[name], lambda a: 0, replace=True)
    # The original interface's +58 normally finds the Falcon on a broadcast
    # GPU. The selected single GPU uses this already attached Falcon.
    o.install(o.by_name['_nv028817rm'], lambda a: o.FALCON, replace=True)
    bindings = dict(mc_mask=o.function_at(o.q(mc + 0x158)),
                    sec2_reset=o.function_at(o.q(sec2 + 0x268)))
    assert bindings == dict(mc_mask='_nv043618rm', sec2_reset='_nv055862rm')
    output = Path('target/gp106-sec2-reset')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for bit in (14, 22):
        for enable, initially_enabled, scrub_delay, timeout in (
            (True, False, 0, False), (True, True, 2, False),
            (True, True, 3, True), (False, True, 0, False),
            (False, False, 0, False),
        ):
            state.update(bit=bit, scrub_delay=scrub_delay, timeout=timeout, checks=0)
            registers.clear()
            registers.update({0x200: 0x100 | ((1 << bit) if initially_enabled else 0),
                              0x873c0: 0x200, 0x8712c: 0xca0e1136,
                              0x87040: 0x71, 0x87048: 0x103})
            o.cpu.mem_write(o.FALCON + 0x582, b'\x01\x01')
            o.wb(o.FALCON + 0x3a6, 1)
            o.state['events'] = []
            o.call('_nv028467rm', o.GPU, o.FALCON, int(enable))
            events = o.state['events']
            assert all(e.startswith(('r ', 'w ', 't ', 'c ', 'd ')) for e in events), events
            index = len(rows)
            (output / f'reset-{index}.txt').write_text('\n'.join(events) + '\n')
            rows.append(dict(bit=bit, enable=enable, initially_enabled=initially_enabled,
                             scrub_delay=scrub_delay, timeout=timeout, events=len(events),
                             fields={hex(x): o.cpu.mem_read(o.FALCON + x, 1)[0]
                                     for x in (0x3a0, 0x3ab, 0x5d4, 0x5d5, 0x582, 0x583)}))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-reset-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        bindings=bindings, cases=rows,
        fixtures='FIFO translation (MC engine 0x2f and configurable enable bit), MMIO, '
                 'clock, child allocation and single-GPU interface lookup; no full engine discovery',
        scope='Original GP106 reset and MC-mask algorithms, interface reset pulse, scrub wait and fields; '
              'enable bits 14/22 are fixture inputs, not discovered GP106 hardware facts',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 reset: {len(rows)} original traces')


if __name__ == '__main__':
    main()
