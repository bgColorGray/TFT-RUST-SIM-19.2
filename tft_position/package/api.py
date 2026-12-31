# -*- coding: utf-8 -*-
"""对外高层 API：供 jcc-ai 在搜索完站位后直接调用。

示例（jcc-ai 搜索结果 home 格式 = [[棋子名, 星级, 行, 列, [装备...]], ...]）：
    from api import TftPositionBridge
    bridge = TftPositionBridge.inject(dll_path=r'C:\\TFT_Gwen\\ccc.exe')
    bridge.wait_ready(timeout=60)          # 等 DLL 在战斗中完成初始化
    bridge.apply_home(home, name_map=None) # name_map 可选：棋子英文名->游戏内中文名（或反过来）
"""
import json
import os
import time

from injector import inject_into_game, DEFAULT_PROCESS_NAMES
from positioner import Positioner
from shm_channel import DiaocallClient

HERE = os.path.dirname(os.path.abspath(__file__))


class TftPositionBridge:
    def __init__(self, client=None, verbose=True):
        self.client = client if client is not None else DiaocallClient(verbose=verbose)
        self.positioner = Positioner(self.client, verbose=verbose)
        self.verbose = verbose

    def log(self, msg):
        if self.verbose:
            print(msg, flush=True)

    @classmethod
    def inject(cls, dll_path=None, process_names=DEFAULT_PROCESS_NAMES, verbose=True):
        if dll_path is None:
            dll_path = os.path.join(HERE, 'ccc.exe')
        ok, msg = inject_into_game(dll_path, process_names=process_names, verbose=verbose)
        if not ok:
            raise RuntimeError(str(msg))
        return cls(verbose=verbose)

    def is_ready(self):
        local, snap = self.positioner.read_state()
        if local is None or snap is None:
            return False
        return bool(local.get('场上Grid') and local.get('备战Grid'))

    def wait_ready(self, timeout=60, interval=0.5):
        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            if self.client.is_alive():
                # 通道存在后再等本地 Grid 指针就绪（对局内）
                local, snap = self.positioner.read_state()
                if local and snap and local.get('场上Grid'):
                    self.log(f'DLL 已就绪（游戏状态={snap["游戏状态"]}）')
                    return True
            time.sleep(interval)
        raise TimeoutError(f'{timeout} 秒内 DLL 未进入可用状态（确认游戏已进入对局备战/战斗阶段）')

    def apply_target(self, target, dry_run=False, verify=True):
        """target = [{'名称':..., '行':..., '列':...}, ...]（行 0=后排..3=前排，列 0..6）。"""
        plan = self.positioner.plan_moves(target)
        if plan['缺失棋子']:
            self.log(f'[警告] 以下目标棋子未在当前阵容（场上/备战席）中找到，已跳过：{plan["缺失棋子"]}')
        self.log(f'计划下发 {plan["调用数"]} 条换位指令：')
        for _, _, label in plan['调用计划']:
            self.log(f'  - {label}')
        if dry_run or not plan['调用计划']:
            return {'计划': plan, 'dry_run': dry_run}
        rep = self.positioner.apply_moves(plan, verify=verify)
        return {'计划': plan, '执行报告': rep}

    def apply_home(self, home, name_map=None, dry_run=False, verify=True):
        """home = jcc-ai 模型输入格式 [[名称, 星级, 行, 列, [装备...]], ...]。

        name_map：若 jcc-ai 的棋子名（如英文名/带羁绊前缀）与游戏内棋子名不一致，传入 {模型名: 游戏内名}。
        """
        target = []
        for item in home:
            name = item[0]
            if name_map and name in name_map:
                name = name_map[name]
            row, col = int(item[2]), int(item[3])
            target.append({'名称': name, '行': row, '列': col})
        return self.apply_target(target, dry_run=dry_run, verify=verify)

    def status_json(self):
        b = self.positioner.board_snapshot()
        if b is None:
            return {'ready': False}
        return {'ready': True, **b}
