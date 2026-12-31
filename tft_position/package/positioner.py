# -*- coding: utf-8 -*-
"""一键换位规划与执行（引擎 Server_MoveActor 调用）。

坐标约定（与 jcc-ai 搜索 / kuaizhao 快照完全一致）：
  - 棋盘 4 行 × 7 列：行 0 = 最后排，行 3 = 前排；列 0..6 = 从左到右（己方视角）。
  - 引擎槽号 slot = 行 * 7 + 列（0..27）。

换位调用（走 diaocall 引擎函数通道）：
  Server_MoveActor(Actor=棋子对象指针, Grid=棋盘Grid指针, Slot=槽号)
  - 场上移动：Grid = wanjiadata.场上Grid，Slot = 行*7+列
  - 下到备战席：Grid = wanjiadata.备战Grid，Slot = 备战席可用格下标（0..8，依据 kuaizhao.备战可用）
"""
import time

from snapshot import (
    KUAIZHAO_SIZE, WANJIADATA_SIZE,
    parse_snapshot, parse_local_info, local_units,
)

BOARD_ROWS = 4
BOARD_COLS = 7


def rc_to_slot(row, col):
    return int(row) * BOARD_COLS + int(col)


def slot_to_rc(slot):
    return divmod(int(slot), BOARD_COLS)


class Positioner:
    def __init__(self, client, verbose=True):
        self.client = client
        self.verbose = verbose

    def log(self, msg):
        if self.verbose:
            print(msg, flush=True)

    def read_state(self):
        local_raw = self.client.read_block('wanjiadata', WANJIADATA_SIZE)
        snap_raw = self.client.read_block('kuaizhao', KUAIZHAO_SIZE)
        local = parse_local_info(local_raw)
        snap = parse_snapshot(snap_raw)
        return local, snap

    def board_snapshot(self):
        local, snap = self.read_state()
        if local is None or snap is None:
            return None
        units = local_units(snap, local)
        return {
            '游戏状态': snap['游戏状态'],
            '玩家id': local['玩家id'],
            '场上Grid': local['场上Grid'],
            '备战Grid': local['备战Grid'],
            '备战可用': snap['备战可用'],
            '棋子': [
                {'名称': u['名称'], '星级': round(u['星级'], 1), '行': u['行'], '列': u['列'],
                 '状态': u['状态'], '在场上': u['在场上'], '地址': hex(u['地址'])}
                for u in units
            ],
        }

    def _match_target_to_units(self, target, units):
        """把目标列表与当前棋子配对（同名校色优先配已在场上的，再用备战席同名棋子）。"""
        norm = []
        for item in target:
            if isinstance(item, dict):
                name = item.get('名称') or item.get('name')
                r = item.get('行', item.get('row'))
                c = item.get('列', item.get('col'))
            else:
                name, r, c = item[0], item[1], item[2]
            r, c = int(r), int(c)
            if not (0 <= r < BOARD_ROWS and 0 <= c < BOARD_COLS):
                raise ValueError(f'站位越界：{name} ({r}, {c})，行应为 0..3，列应为 0..6')
            norm.append((str(name), r, c))

        remaining = list(units)
        assigned = []
        missing = []
        for name, r, c in norm:
            cand = next((u for u in remaining if u['名称'] == name and u['在场上']), None)
            if cand is None:
                cand = next((u for u in remaining if u['名称'] == name), None)
            if cand is None:
                missing.append(name)
            else:
                remaining.remove(cand)
                assigned.append((cand, (r, c)))
        return assigned, missing

    def plan_moves(self, target, bench_unlisted=False):
        """生成 Server_MoveActor 调用计划。

        bench_unlisted=False（默认）：只把挡在目标格上的非目标棋子腾到空闲非保留格，其余挂件不动。
        bench_unlisted=True：把不在目标阵容里的场上棋子全部下放到空闲备战席。
        """
        local, snap = self.read_state()
        if local is None or snap is None:
            raise RuntimeError('读不到 wanjiadata / kuaizhao（确认已进入游戏对局且 DLL 已注入并初始化完成）')
        field_grid = local['场上Grid']
        bench_grid = local['备战Grid']
        bench_avail = list(snap['备战可用'])
        if not field_grid or not bench_grid:
            raise RuntimeError('wanjiadata 中 场上Grid / 备战Grid 为空（对局尚未完全开始？）')

        units = local_units(snap, local)
        assigned, missing = self._match_target_to_units(target, units)
        assigned_addrs = {u['地址'] for u, _ in assigned}
        all_targets = {pos for _, pos in assigned}
        # 检查目标格是否重复指定
        if len(all_targets) != len(assigned):
            raise ValueError('目标站位中有两个棋子指定了同一个格子')

        calls = []
        pos_of = {u['地址']: (u['行'], u['列']) for u in units if u['在场上']}
        occ = {(u['行'], u['列']): u['地址'] for u in units if u['在场上']}
        units_by_addr = {u['地址']: u for u in units}
        used_bench = {u['列'] for u in units if not u['在场上'] and 0 <= u['列'] < 9}
        avail_bench = [i for i, v in enumerate(bench_avail) if v == 1 and i not in used_bench]

        def move_to_field(addr, dst, label):
            cur = pos_of.get(addr)
            holder = occ.get(dst)
            calls.append(('Server_MoveActor', (addr, field_grid, rc_to_slot(*dst)), label))
            if holder is not None and holder != addr and cur is not None:
                occ[cur] = holder
                pos_of[holder] = cur
            else:
                if cur is not None and occ.get(cur) == addr:
                    del occ[cur]
            occ[dst] = addr
            pos_of[addr] = dst

        # 1. 清理不在目标阵容的场上单位：要么全部下备战席（bench_unlisted=True），要么只挪走挡在目标格上的
        for pos in sorted(list(occ.keys())):
            addr = occ.get(pos)
            if addr is None or addr in assigned_addrs:
                continue
            should_clear = bench_unlisted or (pos in all_targets)
            if not should_clear:
                continue
            free_spot = next((p for p in sorted([(r, c) for r in range(BOARD_ROWS) for c in range(BOARD_COLS)]) if p not in occ and p not in all_targets), None)
            if free_spot is not None:
                u = units_by_addr[addr]
                move_to_field(addr, free_spot, f"腾位 {u['名称']} {pos}->{free_spot}")
            elif avail_bench:
                bslot = avail_bench.pop(0)
                u = units_by_addr[addr]
                calls.append(('Server_MoveActor', (u['地址'], bench_grid, bslot), f"下放 {u['名称']} -> 备战席[{bslot}]"))
                del occ[pos]
                pos_of.pop(addr, None)
            else:
                raise RuntimeError(f'没有空闲位置腾挪挡路的 {units_by_addr[addr]["名称"]}（位置 {pos}）')

        # 2. 顺序把目标棋子摆到目标位置
        for u, dst in assigned:
            addr = u['地址']
            is_on_field = (addr in pos_of)
            if is_on_field and pos_of[addr] == dst and occ.get(dst) == addr:
                continue
            if not is_on_field:
                # 从备战席拉上场：先把目标格上现有的场上占用者显式挪开，不依赖跨 Grid 交换行为
                holder = occ.get(dst)
                if holder is not None and holder != addr:
                    free_spot = next((p for p in sorted([(r, c) for r in range(BOARD_ROWS) for c in range(BOARD_COLS)]) if p not in occ and p not in all_targets), None)
                    if free_spot is not None:
                        move_to_field(holder, free_spot, f"腾出上场位 {units_by_addr[holder]['名称']} {dst}->{free_spot}")
                    elif avail_bench:
                        bslot = avail_bench.pop(0)
                        calls.append(('Server_MoveActor', (holder, bench_grid, bslot), f"腾出上场位 {units_by_addr[holder]['名称']} -> 备战席[{bslot}]"))
                        del occ[dst]
                        pos_of.pop(holder, None)
                    else:
                        raise RuntimeError('场上与备战席均已满且无空格腾挪，无法把备战席棋子拉上场')
            src_desc = f"({pos_of[addr][0]},{pos_of[addr][1]})" if addr in pos_of else '备战席'
            move_to_field(addr, dst, f"{u['名称']} {src_desc} -> {dst} (格{rc_to_slot(*dst)})")

        return {
            '缺失棋子': missing,
            '调用数': len(calls),
            '调用计划': calls,
        }

    def apply_moves(self, plan, verify=True, settle=0.05):
        calls = plan['调用计划']
        results = []
        ok_count = 0
        for fn, args, label in calls:
            r = self.client.call(fn, args, timeout=3.0)
            code = r.get('结果')
            results.append({
                '操作': label, '结果码': code, '说明': r.get('说明'),
                '实测参数字节': r.get('实测参数字节'), '实测参数个数': r.get('实测参数个数'),
            })
            self.log(f"  {label}  -> 结果码={code} ({r.get('说明')})")
            if code == 1:
                ok_count += 1
            time.sleep(settle)

        report = {'下发总数': len(calls), '引擎已调用数': ok_count, '明细': results}
        if verify:
            time.sleep(0.15)
            local, snap = self.read_state()
            units = local_units(snap, local) if local and snap else []
            report['执行后棋盘'] = [
                {'名称': u['名称'], '行': u['行'], '列': u['列'], '状态': u['状态']}
                for u in units if u['在场上']
            ]
        return report
