#!/usr/bin/env python3
"""GP106 native halt/wait and mapping teardown oracle, without GPU access."""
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
    o.wb(o.FALCON + 0x581, 1)
    space, table, holder, desc, image = [o.allocate(0x1000) for _ in range(5)]
    o.wq(space, table)
    o.wq(holder + 8, desc)
    state = {}

    def read(a):
        assert a[3] == 0x87100
        value = 0x10 if state['checks'] >= state['halt_after'] else 0
        o.emit(f'r 87100 {value:x}')
        return value

    def start(a):
        assert (a[2], a[3]) == (0, 0)
        o.emit('t 0 0')
        return 0

    def check(a):
        assert a[2] == 0x76
        status = state['statuses'][min(state['checks'], len(state['statuses']) - 1)]
        state['checks'] += 1
        o.emit(f'c 76 {status:x}')
        return status

    def unmap(a):
        assert (a[2], a[3], a[4]) == (space, 0x1000, image)
        o.emit('u 1000 0')
        return 0

    def event(name):
        return lambda a: (o.emit(f'{name} 0 0'), 0)[1]

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    o.install(o.by_name['_nv053912rm'],
              lambda a: (o.emit(f'w {a[3]:x} {a[4]:x}'), 0)[1], replace=True)
    o.install(o.by_name['_nv059509rm'], start, replace=True)
    o.install(o.by_name['_nv059505rm'], check, replace=True)
    o.install(o.by_name['_nv026107rm'], unmap, replace=True)
    o.install(o.by_name['_nv060602rm'], event('destroy'), replace=True)
    o.install(o.by_name['_nv043704rm'], event('release'), replace=True)
    o.install(o.by_name['_nv043699rm'], event('descriptor'), replace=True)
    o.install(o.by_name['_nv052701rm'], event('free'), replace=True)
    for name in ('_nv047869rm', '_nv046745rm', '_nv046747rm'):
        o.install(o.by_name[name], lambda a: 0, replace=True)
    unpin = o.STOP + 0xd00
    o.cpu.mem_write(unpin, b'\xc3')
    o.install(unpin, event('unpin'), replace=True)
    o.wq(table + 0xe8, unpin)
    output = Path('target/gp106-sec2-halt')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for running, halt_after, statuses in ((True, 0, (0,)), (True, 2, (0,)),
                                         (True, 3, (0x65,)), (True, 2, (7,)),
                                         (False, 0, (0,)), (True, 2, (7, 0))):
        state.update(checks=0, halt_after=halt_after, statuses=statuses)
        o.wb(o.FALCON + 0x3b1, int(running))
        o.wb(o.FALCON + 0x628, 1)
        o.wq(o.FALCON + 0x630, 0x1000)
        o.wb(o.FALCON + 0x638, 0)
        o.wq(o.FALCON + 0x648, space)
        o.wq(o.FALCON + 0x618, holder)
        o.state['events'] = []
        result = o.status(o.call('_nv028781rm', o.GPU, o.FALCON, image, 0))
        events = o.state['events']
        index = len(rows)
        (output / f'halt-{index}.txt').write_text('\n'.join(events) + ('\n' if events else ''))
        rows.append(dict(running=running, halt_after=halt_after, check_statuses=statuses,
                         result=result, events=len(events),
                         retained=bool(o.q(o.FALCON + 0x618)),
                         running_after=bool(o.cpu.mem_read(o.FALCON + 0x3b1, 1)[0])))
    assert rows[-1]['result'] == 0 and not rows[-1]['retained'] and not rows[-1]['running_after']
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-halt-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        functions=['_nv028781rm', '_nv028782rm', '_nv028770rm', '_nv028385rm', '_nv028537rm'],
        cases=rows, fixtures='Owned VM/VID descriptors, register/timer services, '
        'successful mapping unmap, unpin, VM destruction and memory release',
        scope='Native halt/wait, release order and timeout/status retention; no GPU access',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 halt: {len(rows)} original traces')


if __name__ == '__main__':
    main()
