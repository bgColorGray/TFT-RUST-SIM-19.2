# -*- coding: utf-8 -*-
"""mock_selftest.py — 在无真实对局的情况下，用合成共享内存 + 真实语义 Server_MoveActor 模拟器
完整自测 gwen_bilateral.py 的：
  1. 快照解析（棋子/装备/海克斯/对手 ID/等级/血量）
  2. 名称与装备映射（中文装备名、_HeroAugment_Override 后缀棋子名归一）
  3. solve_once 单次搜索 + 按 Actor 地址换位执行（同名棋子不混淆、格子不冲突）
  4. AutoPositionLoop 在备战最后一秒触发精算并落子（用加速时钟压缩 10 秒回合到 ~3 秒）
"""
import json
import os
import struct
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gwen_bilateral import GwenBilateral


def _pack_u16(s, n_chars):
    b = str(s).encode('utf-16-le')[:n_chars * 2]
    return b.ljust(n_chars * 2, b'\x00')


class MockShmClient:
    """模拟 DLL 的 kuaizhao / wanjiadata / haikesi / duizhanjilu + diaocall Server_MoveActor。"""
    def __init__(self):
        self.FIELD_GRID = 0xF100000000
        self.BENCH_GRID = 0xB200000000
        self.bench_avail = [1] * 9
        # players[pid] = dict
        self.players = []
        self.local_id = 3
        self.phase = 5
        # (addr, grid, slot) move log
        self.move_log = []
        self.hk_block = bytearray(820)
        self.dz_block = bytearray(240)
        self.d2_block = bytearray(73984)
        self.d2_calls = []
        self.mock_remaining = 27.5
        self.mock_stage = 4
        self.mock_round = 2
        self.time_scale = 1.0  # 加速因子，仅测试用
        # 模拟器时钟：返回 thread-safe 的时间偏移
        self.clock_offset = 0.0

    def set_player_units(self, pid, units_on_field, bench_units=()):
        self._units_map = getattr(self, '_units_map', {})
        self._units_map[pid] = (list(units_on_field), list(bench_units))

    def pack_kuaizhao(self):
        b = bytearray(201392)
        struct.pack_into('<i', b, 0, self.phase)
        for pi, p in enumerate(self.players[:8]):
            base = 8 + pi * 25168
            struct.pack_into('<I', b, base, p['id'])
            b[base + 4:base + 104] = _pack_u16(p.get('name', f'玩家{p["id"]}'), 50)
            struct.pack_into('<f', b, base + 104, float(p['hp']))
            struct.pack_into('<iiii', b, base + 108, p['level'], p.get('gold', 50), p.get('elim', 0), p.get('rank', 1))
            ufield, ubench = getattr(self, '_units_map', {}).get(p['id'], ([], []))
            all_u = ufield + ubench
            for ci, u in enumerate(all_u[:38]):
                cb = base + 128 + ci * 568
                struct.pack_into('<Q', b, cb, u['addr'])
                b[cb + 8:cb + 108] = _pack_u16(u['name'], 50)
                struct.pack_into('<f', b, cb + 108, float(u['star']))
                if u.get('on_field', True):
                    struct.pack_into('<ii', b, cb + 112, u['r'], u['c'])
                    struct.pack_into('<Q', b, cb + 120, self.FIELD_GRID)
                    b[cb + 128:cb + 168] = _pack_u16('场上', 20)
                else:
                    struct.pack_into('<ii', b, cb + 112, u.get('bslot', 0), u.get('bslot', 0))
                    struct.pack_into('<Q', b, cb + 120, self.BENCH_GRID)
                    b[cb + 128:cb + 168] = _pack_u16('备战', 20)
                for ei, eq in enumerate(u.get('equips', [])[:4]):
                    b[cb + 168 + ei * 100:cb + 268 + ei * 100] = _pack_u16(eq, 50)
        struct.pack_into('<9i', b, 201352, *self.bench_avail)
        return bytes(b)

    def read_block(self, name, size):
        if name == 'kuaizhao':
            return self.pack_kuaizhao()
        if name == 'wanjiadata':
            return struct.pack('<I4xQQQ', self.local_id, self.FIELD_GRID, self.BENCH_GRID, 0x7001)
        if name == 'haikesi':
            return bytes(self.hk_block)
        if name == 'duizhanjilu':
            return bytes(self.dz_block)
        if name == 'diaocall2':
            # process any pending slots (函数名非空 且 结果==0)
            for i in range(32):
                base = i * 2312
                fn = bytes(self.d2_block[base:base+64]).split(b'\x00')[0].decode('utf-8', 'ignore')
                res = struct.unpack_from('<i', self.d2_block, base + 1512)[0]
                if fn and res == 0:
                    self.d2_calls.append(fn)
                    if fn == 'GetRemainingTime':
                        val = self.mock_remaining
                    elif fn == 'GetCurrentStageNumber':
                        val = self.mock_stage
                    elif fn == 'GetCurrentRoundNumber':
                        val = self.mock_round
                    elif fn == 'IsPlanningPhase':
                        val = 1 if self.phase in (4, 5, 6, 7) else 0
                    else:
                        val = 0
                    if fn == 'IsPlanningPhase':
                        self.d2_block[base + 1528] = int(val)
                    elif fn == 'GetRemainingTime':
                        struct.pack_into('<d', self.d2_block, base + 1528, float(val))
                    else:
                        struct.pack_into('<i', self.d2_block, base + 1528, int(val))
                    struct.pack_into('<i', self.d2_block, base + 1512, 1)  # 结果=1 已调用
            return bytes(self.d2_block)
        return None

    def write_locked(self, name, offset, data, timeout_ms=300):
        if name == 'diaocall2':
            self.d2_block[offset:offset + len(data)] = data
            return True
        return False

    def call(self, fn_name, args=(), timeout=3.0):
        assert fn_name == 'Server_MoveActor', f'unexpected call {fn_name}'
        addr, grid, slot = int(args[0]), int(args[1]), int(args[2])
        self.move_log.append((addr, grid, slot, time.time()))
        ufield, ubench = self._units_map[self.local_id]
        all_u = ufield + ubench
        target = next((u for u in all_u if u['addr'] == addr), None)
        if target is None:
            return {'结果': 0, '说明': 'actor not found'}
        if grid == self.FIELD_GRID:
            r, c = divmod(slot, 7)
            holder = next((u for u in ufield if u.get('on_field', True) and u['r'] == r and u['c'] == c and u['addr'] != addr), None)
            if holder is not None:
                # swap positions like engine MoveActor on occupied slot
                holder['r'], holder['c'] = target.get('r', r), target.get('c', c)
                target['r'], target['c'] = r, c
            else:
                target['r'], target['c'] = r, c
                target['on_field'] = True
        else:
            target['on_field'] = False
            target['bslot'] = slot
        time.sleep(0.01)  # 模拟引擎帧间隔
        return {'结果': 1, '说明': '已调用'}


def build_mock_client():
    mc = MockShmClient()
    # 我方（玩家 id=3）：真实 S19 常见阵容，带中文装备名和 HeroAugment 后缀名测试映射
    home_field = [
        {'addr': 0xA001, 'name': 'DA_Yasuo19', 'star': 2, 'r': 3, 'c': 3, 'on_field': True,
         'equips': ['无尽之刃', '饮血剑', 'DA_Quicksilver']},
        {'addr': 0xA002, 'name': 'DA_Jhin19', 'star': 2, 'r': 0, 'c': 3, 'on_field': True,
         'equips': ['鬼索的狂暴之刃', '最后的轻语']},
        {'addr': 0xA003, 'name': 'DA_Ahri19', 'star': 2, 'r': 0, 'c': 3 + 0, 'on_field': False, 'bslot': 0, 'equips': []},
        {'addr': 0xA004, 'name': 'DA_Sett19', 'star': 2, 'r': 3, 'c': 3, 'on_field': False, 'bslot': 1, 'equips': []},
        {'addr': 0xA005, 'name': 'DA_Ahri19', 'star': 2, 'r': 1, 'c': 2, 'on_field': True, 'equips': ['蓝霸符']},
        {'addr': 0xA006, 'name': 'DA_AkaliKDA19_HeroAugment_Override', 'star': 2, 'r': 2, 'c': 6, 'on_field': True, 'equips': []},
        {'addr': 0xA007, 'name': 'DA_Sett19', 'star': 2, 'r': 3, 'c': 5, 'on_field': True, 'equips': ['狂徒铠甲']},
        {'addr': 0xA008, 'name': 'DA_Golem', 'star': 1, 'r': 3, 'c': 6, 'on_field': True, 'equips': []},  # 非棋子召唤物应被过滤
    ]
    # 调整不重叠初始位置
    occupied = set()
    clean_home = []
    for u in home_field:
        r, c = u['r'], u['c']
        if u.get('on_field', True):
            while (r, c) in occupied and c < 6:
                c += 1
            if (r, c) in occupied:
                r, c = 0, next(cc for cc in range(7) if (0, cc) not in occupied)
            u['r'], u['c'] = r, c
            occupied.add((r, c))
        clean_home.append(u)
    bench = [
        {'addr': 0xA003, 'name': 'DA_Ahri19', 'star': 1, 'on_field': False, 'bslot': 0, 'equips': []},
        {'addr': 0xA004, 'name': 'DA_Sett19', 'star': 1, 'on_field': False, 'bslot': 1, 'equips': []},
    ]
    # remove duplicate addr A003/A004 from on_field list
    clean_home = [u for u in clean_home if u['addr'] not in (0xA003, 0xA004)]

    mc.players = [
        {'id': 1, 'name': '对手A', 'hp': 82, 'level': 6, 'gold': 40},
        {'id': 3, 'name': '我自己', 'hp': 55, 'level': 7, 'gold': 50},
        {'id': 5, 'name': '对手B', 'hp': 34, 'level': 6, 'gold': 30},
        {'id': 7, 'name': '已淘汰', 'hp': 0, 'level': 5, 'gold': 0, 'elim': 1},
    ]
    mc.set_player_units(1, [
        {'addr': 0xB001, 'name': 'DA_Jhin19', 'star': 3, 'r': 0, 'c': 4, 'on_field': True, 'equips': ['DA_InfinityEdge']},
        {'addr': 0xB002, 'name': 'DA_Sett19', 'star': 2, 'r': 3, 'c': 4, 'on_field': True, 'equips': ['狂徒铠甲']},
        {'addr': 0xB003, 'name': 'DA_Ahri19', 'star': 2, 'r': 0, 'c': 1, 'on_field': True, 'equips': []},
        {'addr': 0xB004, 'name': 'DA_Vayne19', 'star': 2, 'r': 0, 'c': 6, 'on_field': True, 'equips': []},
    ])
    mc.set_player_units(3, clean_home, bench)
    mc.set_player_units(5, [
        {'addr': 0xC001, 'name': 'DA_Kayle19', 'star': 2, 'r': 0, 'c': 3, 'on_field': True, 'equips': ['鬼索的狂暴之刃']},
        {'addr': 0xC002, 'name': 'DA_Amumu19', 'star': 2, 'r': 3, 'c': 3, 'on_field': True, 'equips': []},
    ])
    # haikesi 已拥有：416 写有效标志 1，420 起写 4 项：1 个战斗海克斯 + 1 个纯经济海克斯
    struct.pack_into('<i', mc.hk_block, 416, 1)
    mc.hk_block[420:520] = _pack_u16('DA_StandUnited', 50)       # 同仇敌忾（战斗类）
    mc.hk_block[520:620] = _pack_u16('DA_ComponentBuffet', 50)   # 部分可能带经济描述，由过滤器决定
    # duizhanjilu：历史对手 -> 最后一个非零 = 1
    struct.pack_into('<10I', mc.dz_block, 0, 5, 0, 0, 5, 0, 1, 0, 0, 0, 0)
    return mc


def run_mock_selftest(home_dir=None, threads=4):
    mc = build_mock_client()
    g = GwenBilateral(client=mc, home_dir=home_dir, threads=threads, verbose=True)
    try:
        g.ensure_solver()
        # 测试 0：DiaoCall2Client 二进制协议（GetRemainingTime / 阶段 / 回合）
        from gwen_bilateral import DiaoCall2Client
        d2 = DiaoCall2Client(mc)
        rem = d2.call('TFTRoundSubsystem', 'GetRemainingTime', 'double')
        st = d2.call('TFTRoundSubsystem', 'GetCurrentStageNumber', 'int')
        rd = d2.call('TFTRoundSubsystem', 'GetCurrentRoundNumber', 'int')
        assert rem is not None and abs(rem - 27.5) < 1e-6, f'diaocall2 GetRemainingTime 读取失败: {rem}'
        assert st == 4 and rd == 2, f'diaocall2 阶段/回合读取失败: st={st} rd={rd}'
        timer_info = g.read_round_timer(max_age=0.0)
        assert timer_info['remaining'] is not None and timer_info['stage'] == 4, f'read_round_timer 失败: {timer_info}'
        print(f'[TEST0] DiaoCall2 协议 OK: remaining={rem}, stage={st}, round={rd}', flush=True)

        # 测试 1：棋子 & 装备 & 海克斯归一
        assert g.normalize_unit('DA_AkaliKDA19_HeroAugment_Override') == 'DA_AkaliKDA19'
        assert g.normalize_unit('DA_Yasuo19') == 'DA_Yasuo19'
        assert g.normalize_unit('DA_Golem') is None, '召唤物 DA_Golem 不应进站位'
        assert g.normalize_item('鬼索的狂暴之刃') in g._items, '中文装备名映射失败'
        assert g.normalize_item('狂徒铠甲') in g._items, '中文狂徒铠甲映射失败'
        print('[TEST1] 名称/装备/召唤物过滤 OK', flush=True)

        # 测试 2：单次 solve_once + apply=True 真实换位（通过 Mock Server_MoveActor）
        res = g.solve_once(mode='hp', seconds=6.0, apply=True, verify=True, opponent_id=1)
        assert res['ok']
        after = [(u['名称'], u['行'], u['列']) for u in res['exec_report'].get('after_board', [])]
        # 验证场上站位无坐标重复（排除召唤物 Golem 在 3,6 但需检查实际）
        ufield, _ = mc._units_map[3]
        pos_list = [(u['r'], u['c']) for u in ufield]
        assert len(pos_list) == len(set(pos_list)), f'执行后场上出现站位重叠: {pos_list}'
        print(f"[TEST2] solve_once 耗时 {res['solver_wall_ms']:.0f}ms，落子成功 {res['exec_report']['ok']}/{res['exec_report']['planned']}，执行后无重叠 OK", flush=True)
        print('  推荐指标:', res.get('best_candidate_predicted'), '基线:', res.get('current_baseline'), flush=True)

        # 测试 3：AutoPositionLoop 最后一秒触发（先禁用 d2 模拟回退学习估算模式）
        g.diaocall2 = None
        g._d2_cache = {}  # （模拟一个 10 秒备战，lead=0.8s，最后触发精算落子）
        mc.phase = 5
        g._last_phase = 5
        g._round_started_at = time.monotonic()
        g._prev_planned_length = [10.0, 10.0, 10.0, 10.0]  # 学习到的回合备战时长 = 10s
        events = []

        # 在后台 5.5s 时让对手 B 或 A 换一次站位（测试最后一秒精算是否针对最新棋盘）
        def opp_swap():
            time.sleep(5.5)
            ufield_opp, _ = mc._units_map[1]
            # 交换对手主C与辅助的位置
            ufield_opp[0]['r'], ufield_opp[1]['r'] = ufield_opp[1]['r'], ufield_opp[0]['r']
            ufield_opp[0]['c'], ufield_opp[1]['c'] = ufield_opp[1]['c'], ufield_opp[0]['c']
            print('[MOCK] 对手在回合第 5.5 秒临场换位！', flush=True)

        import threading
        threading.Thread(target=opp_swap, daemon=True).start()

        # 用短的预搜索预算加速测试
        loop = g.start_auto(
            mode='hp', apply=True, lead_seconds=0.8,
            explore_seconds=1.5, mid_seconds=1.2, final_budget=1.8,
            on_event=lambda ev: events.append(ev),
        )
        # 等待到第 12 秒（已过回合结束时刻）
        time.sleep(12.5)
        g.stop_auto()

        applied = [e for e in events if e['event'] == 'applied']
        assert applied, f'AutoLoop 未触发最后一秒落子！事件列表: {[e["event"] for e in events]}'
        ap_ev = applied[-1]
        print(f"[TEST3] AutoLoop 在估算剩余 {ap_ev.get('remain_est')}s 时触发最终精算并自动落子 OK", flush=True)
        print(f"        落子次数统计: 预搜索预览 {sum(1 for e in events if e['event']=='preview')} 次，最后落子 {len(applied)} 次，总引擎调用 {len(mc.move_log)} 次", flush=True)
        print(f"        最终精算预测: {ap_ev.get('predicted')}", flush=True)

        # 测试 4：survive 模式（玩家 12 滴血）
        mc.players[1]['hp'] = 12
        res_s = g.solve_once(mode='survive', seconds=4.0, apply=False, opponent_id=5)
        assert res_s['ok'] and res_s['mode'] == 'survive'
        print(f"[TEST4] survive 模式 OK: predicted={res_s['predicted']}", flush=True)

        # 测试 5：AutoLoop 使用 diaocall2 精确剩余秒数在「最后 1 秒」精准落子（不依赖时长估算）
        g.diaocall2 = DiaoCall2Client(mc)
        mc.phase = 5
        mc.mock_remaining = 12.0
        g._d2_cache_t = 0.0
        g._d2_cache.clear()
        events2 = []
        t_loop0 = time.monotonic()
        class TimerSim:
            def run(self):
                while time.monotonic() - t_loop0 < 15.0:
                    dt = time.monotonic() - t_loop0
                    mc.mock_remaining = max(0.0, 12.0 - dt)
                    time.sleep(0.05)
        threading.Thread(target=TimerSim().run, daemon=True).start()
        loop2 = g.start_auto(
            mode='hp', apply=True, lead_seconds=0.6,
            explore_seconds=2.0, mid_seconds=1.5, final_budget=1.6,
            on_event=lambda ev: events2.append((time.monotonic() - t_loop0, ev)),
        )
        time.sleep(13.5)
        g.stop_auto()
        applied2 = [(dt, ev) for dt, ev in events2 if ev['event'] == 'applied']
        assert applied2, f'精确计时模式 AutoLoop 未触发落子: {events2}'
        ap_dt, ap_ev2 = applied2[-1]
        # 12s 回合，final_budget=1.6s, lead=0.6s -> 应在 t ≈ 9.8s 左右触发，且 actual 落子时间在回合结束（12s）前
        print(f"[TEST5] 精确倒计时 AutoLoop OK: 在模拟时钟第 {ap_dt:.2f}s 完成最终精算与落子（回合总长 12s，目标提前 0.6s 落子）", flush=True)
        if not (7.0 <= ap_dt <= 12.2):
            raise AssertionError(f'落子时机偏离预期: {ap_dt:.2f}s')


        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'mock_result.json'), 'w', encoding='utf-8') as f:
            json.dump({'ok': True, 'applied_events': applied, 't4': res_s['predicted']}, f, ensure_ascii=False, indent=1, default=str)
        print('ALL_MOCK_SELFTEST_PASSED', flush=True)
        return True
    except Exception as e:
        import traceback
        traceback.print_exc()
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'mock_result.json'), 'w', encoding='utf-8') as f:
            json.dump({'ok': False, 'error': str(e), 'trace': traceback.format_exc()}, f, ensure_ascii=False, indent=1)
        print('MOCK_SELFTEST_FAILED:', e, flush=True)
        return False
    finally:
        g.close()


if __name__ == "__main__":
    ok = run_mock_selftest()
    sys.exit(0 if ok else 1)
