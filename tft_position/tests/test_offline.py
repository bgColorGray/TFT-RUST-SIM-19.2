# -*- coding: utf-8 -*-
"""离线协议与换位逻辑自测（不需要 Windows、不需要游戏）。

运行：python3 tests/test_offline.py
"""
import json
import os
import struct
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
PKG = os.path.join(os.path.dirname(HERE), 'package')
sys.path.insert(0, PKG)

from shm_channel import (
    DiaocallClient, MemBackend, pack_params,
    SLOT_SIZE, SLOT_COUNT, BLOCK_SIZE, NAME_LEN, RESULT_OFF, SIZEOFF_OFF, COUNT_OFF,
)
from snapshot import (
    KUAIZHAO_SIZE, WANJIADATA_SIZE, CHESS_STRIDE, PLAYER_STRIDE,
    parse_snapshot, parse_local_info, local_units,
)
from positioner import Positioner
from api import TftPositionBridge


class FakeBoardBackend(MemBackend):
    """模拟真实 ccc 的 diaocall 消费者 + 场上/备战棋盘状态。"""

    def __init__(self, board):
        super().__init__()
        # board: dict with units list of {'name','row','col','field','star'}
        self.board = board
        self.calls_log = []
        self.stop_flag = False
        self.consumer = threading.Thread(target=self._run_consumer, daemon=True)
        self.consumer.start()

    def _run_consumer(self):
        while not self.stop_flag:
            with self.lock:
                blk = self.blocks['diaocall']
                for i in range(SLOT_COUNT):
                    off = i * SLOT_SIZE
                    raw_name = bytes(blk[off:off + NAME_LEN]).split(b'\0', 1)[0]
                    if not raw_name:
                        continue
                    qname = raw_name.decode('ascii', errors='ignore')
                    is_query = qname.startswith('?')
                    fn = qname[1:] if is_query else qname
                    params = bytes(blk[off + 64:off + 64 + 256])
                    if is_query:
                        # 查询签名：回填结果 1 并清空名字
                        struct.pack_into('<i', blk, off + RESULT_OFF, 1)
                        struct.pack_into('<i', blk, off + SIZEOFF_OFF, 20 if fn == 'Server_MoveActor' else 0)
                        struct.pack_into('<i', blk, off + COUNT_OFF, 3 if fn == 'Server_MoveActor' else 0)
                        blk[off:off + NAME_LEN] = b'\x00' * NAME_LEN
                        continue
                    if fn == 'Server_MoveActor':
                        actor, grid, slot = struct.unpack_from('<QQi', params, 0)
                        self.calls_log.append((actor, grid, slot))
                        ok = self.board.move_actor(actor, grid, slot)
                        code = 1 if ok else -8
                    else:
                        code = 1
                    # 清空函数名 + 写结果
                    blk[off:off + NAME_LEN] = b'\x00' * NAME_LEN
                    struct.pack_into('<i', blk, off + RESULT_OFF, code)
            time.sleep(0.005)

    def read_block(self, name, size):
        with self.lock:
            if name == 'kuaizhao':
                self.blocks['kuaizhao'] = bytearray(self.board.render_kuaizhao())
            elif name == 'wanjiadata':
                self.blocks['wanjiadata'] = bytearray(self.board.render_wanjiadata())
            return super().read_block(name, size)


class SimBoard:
    FIELD_GRID = 0x1000000
    BENCH_GRID = 0x2000000
    LOCAL_PID = 7

    def __init__(self, units):
        # units: list of dict(name, row, col, on_field)
        self.units = []
        self.next_addr = 0x70000000
        for u in units:
            u = dict(u)
            u['addr'] = self.next_addr
            self.next_addr += 0x1000
            self.units.append(u)

    def slot_of(self, u):
        return u['row'] * 7 + u['col']

    def move_actor(self, actor, grid, slot):
        u = next((x for x in self.units if x['addr'] == actor), None)
        if u is None:
            return False
        if grid == self.FIELD_GRID:
            r, c = divmod(slot, 7)
            # 模拟引擎：目标格被占时会交换或失败；真实 TFT Server_MoveActor 是换位语义（与目标格单位互换）
            holder = next((x for x in self.units if x is not u and x['on_field'] and x['row'] == r and x['col'] == c), None)
            if holder is not None and u['on_field']:
                holder['row'], holder['col'] = u['row'], u['col']
            elif holder is not None and not u['on_field']:
                # 严格语义：备战席拉上场时若目标格仍被场上棋子占据，判定失败
                return False
            u['on_field'] = True
            u['row'], u['col'] = r, c
            return True
        elif grid == self.BENCH_GRID:
            if slot < 0 or slot >= 9:
                return False
            u['on_field'] = False
            u['row'], u['col'] = 4, slot
            return True
        return False

    def render_wanjiadata(self):
        b = bytearray(WANJIADATA_SIZE)
        struct.pack_into('<I', b, 0, self.LOCAL_PID)
        struct.pack_into('<Q', b, 8, self.FIELD_GRID)
        struct.pack_into('<Q', b, 16, self.BENCH_GRID)
        struct.pack_into('<Q', b, 24, 0x3000000)
        return bytes(b)

    def render_kuaizhao(self):
        b = bytearray(KUAIZHAO_SIZE)
        struct.pack_into('<i', b, 0, 6)  # 游戏状态 = 6（对局中）
        # 本地玩家放槽 0
        pb = 8
        struct.pack_into('<I', pb and b, pb + 0, self.LOCAL_PID)
        self._put_wstr(b, pb + 4, 'Me')
        struct.pack_into('<f', b, pb + 104, 80.0)
        struct.pack_into('<i', b, pb + 108, 8)
        struct.pack_into('<i', b, pb + 112, 50)

        cb_base = pb + 128
        bench_free = [1] * 9
        bench_used = set()
        # 先给备战席棋子分配真实槽号
        bslot_map = {}
        for u in self.units:
            if not u['on_field']:
                for s in range(9):
                    if s not in bench_used:
                        bench_used.add(s)
                        bslot_map[u['addr']] = s
                        break
        for i in range(9):
            bench_free[i] = 0 if i in bench_used else 1

        for i, u in enumerate(self.units):
            cb = cb_base + i * CHESS_STRIDE
            struct.pack_into('<Q', b, cb + 0, u['addr'])
            self._put_wstr(b, cb + 8, u['name'])
            struct.pack_into('<f', b, cb + 108, float(u.get('star', 2)))
            if u['on_field']:
                struct.pack_into('<i', b, cb + 112, u['row'])
                struct.pack_into('<i', b, cb + 116, u['col'])
                struct.pack_into('<Q', b, cb + 120, self.FIELD_GRID)
                self._put_wstr(b, cb + 128, '场上')
            else:
                s = bslot_map.get(u['addr'], 0)
                struct.pack_into('<i', b, cb + 112, 4)
                struct.pack_into('<i', b, cb + 116, s)
                struct.pack_into('<Q', b, cb + 120, self.BENCH_GRID)
                self._put_wstr(b, cb + 128, '备战席')
        struct.pack_into('<9i', b, 201352, *bench_free)
        return bytes(b)

    @staticmethod
    def _put_wstr(buf, off, s):
        raw = s.encode('utf-16-le')
        buf[off:off + len(raw)] = raw


def assert_plan_executes(board, target, label):
    backend = FakeBoardBackend(board)
    client = DiaocallClient(backend=backend, verbose=False)
    bridge = TftPositionBridge(client=client, verbose=False)
    res = bridge.apply_target(target, dry_run=False, verify=False)
    rep = res['执行报告']
    time.sleep(0.05)
    # 校验目标位置
    for item in target:
        name, r, c = item['名称'], item['行'], item['列']
        matches = [u for u in board.units if u['name'] == name and u['on_field'] and u['row'] == r and u['col'] == c]
        assert matches, f'{label}: 期望 {name} 在 ({r},{c})，实际场上: {[(u["name"],u["row"],u["col"]) for u in board.units if u["on_field"]]}'
        # 场上无重叠格
    occ = set()
    for u in board.units:
        if u['on_field']:
            key = (u['row'], u['col'])
            assert key not in occ, f'{label}: 棋盘重叠 {key}'
            occ.add(key)
    for r in rep['明细']:
        assert r['结果码'] == 1, f'{label}: 指令失败 {r}'
    print(f'[PASS] {label}: 下发 {rep["下发总数"]} 条指令，全部生效')
    backend.stop_flag = True


def main():
    # 1) 参数编码
    p, ptrs, name = pack_params('Server_MoveActor', (0x1234, 0x5678, 24))
    assert struct.unpack_from('<QQi', p, 0) == (0x1234, 0x5678, 24)
    assert ptrs == [0, 8] and name == b'Server_MoveActor'
    print('[PASS] pack_params 参数偏移与指针标记正确')

    # 2) 快照解析
    board = SimBoard([
        {'name': '亚索', 'row': 3, 'col': 0, 'on_field': True, 'star': 3},
        {'name': '慎', 'row': 3, 'col': 1, 'on_field': True, 'star': 2},
        {'name': '烬', 'row': 0, 'col': 6, 'on_field': True, 'star': 2},
        {'name': '永恩', 'row': 0, 'col': 0, 'on_field': False, 'star': 2},
    ])
    snap = parse_snapshot(board.render_kuaizhao())
    local = parse_local_info(board.render_wanjiadata())
    assert snap['游戏状态'] == 6 and local['场上Grid'] == SimBoard.FIELD_GRID
    us = local_units(snap, local)
    assert len(us) == 4 and sum(1 for u in us if u['在场上']) == 3
    yasuo = next(u for u in us if u['名称'] == '亚索')
    assert (yasuo['行'], yasuo['列'], yasuo['星级']) == (3, 0, 3.0)
    print('[PASS] kuaizhao / wanjiadata 解析正确')

    # 3) 直接换位：两个目标对调（含碰撞解开）
    board2 = SimBoard([
        {'name': '亚索', 'row': 3, 'col': 0, 'on_field': True},
        {'name': '慎', 'row': 3, 'col': 1, 'on_field': True},
        {'name': '烬', 'row': 0, 'col': 6, 'on_field': True},
    ])
    assert_plan_executes(board2, [
        {'名称': '亚索', '行': 3, '列': 1}, {'名称': '慎', '行': 3, '列': 0}, {'名称': '烬', '行': 0, '列': 2}
    ], '对调换位 + 单独移动')

    # 4) 从备战席拉人上场 + 挡路的非目标棋子自动腾位（腾到非保留空格）
    board3 = SimBoard([
        {'name': '亚索', 'row': 2, 'col': 3, 'on_field': True},
        {'name': '阿狸', 'row': 3, 'col': 2, 'on_field': True},   # 阿狸挡在永恩目标格 (3,2)，应被腾到非保留空格
        {'name': '永恩', 'row': 4, 'col': 0, 'on_field': False},  # 从备战席拉到 (3,2)
    ])
    backend = FakeBoardBackend(board3)
    client = DiaocallClient(backend=backend, verbose=False)
    bridge = TftPositionBridge(client=client, verbose=False)
    res = bridge.apply_home([['亚索', 3, 1, 1, []], ['永恩', 2, 3, 2, []]], dry_run=False, verify=True)
    assert not res['计划']['缺失棋子']
    pos_yasuo = [(u['row'], u['col']) for u in board3.units if u['name'] == '亚索'][0]
    pos_yone = [(u['row'], u['col'], u['on_field']) for u in board3.units if u['name'] == '永恩'][0]
    ali = next(u for u in board3.units if u['name'] == '阿狸')
    assert pos_yasuo == (1, 1), f'亚索应到 (1,1)，实际 {pos_yasuo}'
    assert pos_yone == (3, 2, True), f'永恩应到 (3,2) 且在场上，实际 {pos_yone}'
    assert (ali['row'], ali['col']) != (3, 2), '阿狸应被腾离 (3,2)'
    backend.stop_flag = True

    # 4b) 用 bench_unlisted=True 测试下放不在阵容的英雄
    board3b = SimBoard([
        {'name': '亚索', 'row': 2, 'col': 3, 'on_field': True},
        {'name': '阿狸', 'row': 1, 'col': 1, 'on_field': True},
    ])
    backend3b = FakeBoardBackend(board3b)
    pos3b = Positioner(DiaocallClient(backend=backend3b, verbose=False), verbose=False)
    plan3b = pos3b.plan_moves([{'名称': '亚索', '行': 3, '列': 0}], bench_unlisted=True)
    pos3b.apply_moves(plan3b, verify=False)
    time.sleep(0.03)
    ali_pos = next((u['row'], u['col']) for u in board3b.units if u['name'] == '阿狸')
    assert ali_pos != (1, 1), 'bench_unlisted=True 时挡在保留区外的阿狸应被腾离原站位处理'
    backend3b.stop_flag = True
    # 再测一个正确的异格目标
    board4 = SimBoard([
        {'name': '亚索', 'row': 0, 'col': 0, 'on_field': True},
        {'name': '阿狸', 'row': 2, 'col': 3, 'on_field': True},
        {'name': '永恩', 'row': 4, 'col': 0, 'on_field': False},
        {'name': '盲僧', 'row': 4, 'col': 1, 'on_field': False},
    ])
    assert_plan_executes(board4, [
        {'名称': '永恩', '行': 3, '列': 0}, {'名称': '亚索', '行': 1, '列': 4}, {'名称': '盲僧', '行': 3, '列': 6}
    ], '备战拉 2 人 + 不在阵容的 1 人自动下场')

    # 5) 大循环移位（4 棋子互相占目标格）
    board5 = SimBoard([
        {'name': 'A', 'row': 3, 'col': 0, 'on_field': True},
        {'name': 'B', 'row': 3, 'col': 1, 'on_field': True},
        {'name': 'C', 'row': 3, 'col': 2, 'on_field': True},
        {'name': 'D', 'row': 3, 'col': 3, 'on_field': True},
    ])
    assert_plan_executes(board5, [
        {'名称': 'A', '行': 3, '列': 1}, {'名称': 'B', '行': 3, '列': 2},
        {'名称': 'C', '行': 3, '列': 3}, {'名称': 'D', '行': 3, '列': 0},
    ], '4 棋子循环换位')

    # 6) 干跑与缺失报告
    backend6 = FakeBoardBackend(SimBoard([{'name': '亚索', 'row': 0, 'col': 0, 'on_field': True}]))
    bridge6 = TftPositionBridge(client=DiaocallClient(backend=backend6, verbose=False), verbose=False)
    res6 = bridge6.apply_target([{'名称': '不存在英雄', '行': 1, '列': 1}, {'名称': '亚索', '行': 0, '列': 0}], dry_run=True)
    assert res6['计划']['缺失棋子'] == ['不存在英雄']
    print('[PASS] 缺失棋子提示与 dry-run 正常')
    backend6.stop_flag = True

    # 7) 随机压力测试：100 组 9 人随机站位（含备战席换人）全部收敛到目标且不重叠
    import random
    random.seed(20261231)
    for trial in range(100):
        names = ['亚索', '慎', '烬', '永恩', '盲僧', '阿狸', '瑟庄妮', '奥恩', '霞', '洛', '劫', '卡特']
        chosen = random.sample(names, 12)
        # 初始随机摆 8 人上场，4 人在备战
        init_cells = random.sample([(r, c) for r in range(4) for c in range(7)], 8)
        init_units = []
        for i, nm in enumerate(chosen):
            if i < 8:
                r, c = init_cells[i]
                init_units.append({'name': nm, 'row': r, 'col': c, 'on_field': True})
            else:
                init_units.append({'name': nm, 'row': 4, 'col': i - 8, 'on_field': False})
        # 目标：随机抽 6 人指定到随机 6 个格子
        target_names = random.sample(chosen, 6)
        target_cells = random.sample([(r, c) for r in range(4) for c in range(7)], 6)
        target = [{'名称': nm, '行': rc[0], '列': rc[1]} for nm, rc in zip(target_names, target_cells)]
        b = SimBoard(init_units)
        bk = FakeBoardBackend(b)
        br = TftPositionBridge(client=DiaocallClient(backend=bk, verbose=False), verbose=False)
        out = br.apply_target(target, dry_run=False, verify=False)
        time.sleep(0.02)
        for nm, r, c in [(t['名称'], t['行'], t['列']) for t in target]:
            hit = any(u['name'] == nm and u['on_field'] and u['row'] == r and u['col'] == c for u in b.units)
            assert hit, f'trial {trial} 未达成 {nm}@({r},{c})'
        bk.stop_flag = True
    print('[PASS] 100 组随机站位压力测试全部通过')


if __name__ == '__main__':
    main()
