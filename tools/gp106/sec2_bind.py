#!/usr/bin/env python3
"""Execute GP106 SEC2 context binding and its full native wait helper offline."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    o.call('_nv005876rm', o.FALCON, o.CHIP, o.RM)
    o.wd(o.FALCON + 0x548, 0x87000)
    o.wd(o.FALCON + 0x550, 0x87600)
    holder, descriptor = o.allocate(0x20), o.allocate(0x100)
    o.wq(o.FALCON + 0x618, holder)
    o.wq(holder + 8, descriptor)
    o.wd(holder + 0x10, 2)  # existing owned VID instance
    o.wd(holder + 0x14, 2)
    registers, state = {}, {}

    def read(a):
        address = a[3] & 0xffffffff
        value = registers.get(address, 0)
        if address == 0x87008:
            value = 8
        if address == 0x870dc:
            delay = state['request_delay'] if state['wait'] == 1 else state['finish_delay']
            ready = state['checks'] >= delay
            value = (0x5000 if ready else 0) if state['wait'] == 1 else (0 if ready else 0x1000)
        o.emit(f'r {address:x} {value:x}')
        return value

    def write(a):
        address, value = a[3] & 0xffffffff, a[4] & 0xffffffff
        registers[address] = value
        o.emit(f'w {address:x} {value:x}')
        return 0

    def start(a):
        assert (a[2], a[3]) == (0, 0)
        state['wait'] += 1
        state['checks'] = 0
        o.emit('t 0 0')
        return 0

    def check(a):
        assert a[2] == 0x2a5
        state['checks'] += 1
        status = 0x65 if state['timeout_wait'] == state['wait'] else 0
        o.emit(f'c 2a5 {status:x}')
        return status

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    o.install(o.by_name['_nv053912rm'], write, replace=True)
    o.install(o.by_name['_nv043721rm'], lambda a: state['instance'], replace=True)
    o.install(o.by_name['_nv059509rm'], start, replace=True)
    o.install(o.by_name['_nv059505rm'], check, replace=True)
    for name in ('_nv047869rm', '_nv046745rm'):
        o.install(o.by_name[name], lambda a: 0, replace=True)
    assert o.function_at(o.q(o.FALCON + 0xa8)) == '_nv028759rm'
    output = Path('target/gp106-sec2-bind')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for instance in (0, 0x3fded000, 0x17fdec000):
        for request_delay, finish_delay, timeout_wait, skip in (
            (0, 0, 0, False), (2, 3, 0, False),
            (0, 0, 1, False), (0, 0, 2, False), (0, 0, 0, True),
        ):
            state.update(instance=instance, request_delay=request_delay, finish_delay=finish_delay,
                         timeout_wait=timeout_wait, wait=0, checks=0)
            registers.clear()
            registers.update({0x87048: 0xa5a50100, 0x87604: 0xdead00ff,
                              0x87090: 0x1234, 0x870a4: 0xff00,
                              0x87058: 0x100, 0x87004: 0x200})
            o.wb(o.FALCON + 0x3b5, int(skip))
            o.state['events'] = []
            o.call('_nv028759rm', o.GPU, o.FALCON, 1)
            events = o.state['events']
            assert all(e.startswith(('r ', 'w ', 't ', 'c ')) for e in events), events
            index = len(rows)
            (output / f'bind-{index}.txt').write_text('\n'.join(events) + '\n')
            rows.append(dict(instance=instance, request_delay=request_delay,
                             finish_delay=finish_delay, timeout_wait=timeout_wait,
                             skip_wait=skip, events=len(events)))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-bind-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        functions=['_nv028759rm', '_nv013358rm'], cases=rows,
        fixtures='VID instance descriptor/address, SEC2 apertures, MMIO values, clock status and diagnostics',
        scope='Full context-bind sequence, both native waits and timeout diagnostic reads; no GPU access',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 bind: {len(rows)} original traces')


if __name__ == '__main__':
    main()
