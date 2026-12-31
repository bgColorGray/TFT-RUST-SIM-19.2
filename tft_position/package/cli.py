# -*- coding: utf-8 -*-
"""命令行入口（在 Windows 上右键“以管理员身份运行”终端后执行）。

用法：
  python cli.py status                                    # 打印当前棋盘与通道状态
  python cli.py inject [ccc路径]                           # 只注入 DLL（可指定 TFTTencentClient...）
  python cli.py run --home home.json [--dry-run] [--inject] # 从 jcc-ai home 格式 JSON 文件摆位
  python cli.py target --pos 亚索:3:2 --pos 慎:3:4 [--dry-run]
  python cli.py mirror [--dry-run]                        # 左右镜像换位
"""
import argparse
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from api import TftPositionBridge
from injector import DEFAULT_PROCESS_NAMES, inject_into_game
from shm_channel import DiaocallClient, BLOCK_SIZE


def cmd_status(args):
    bridge = TftPositionBridge(verbose=False)
    alive = bridge.client.is_alive()
    print(f'diaocall 通道存在: {alive}')
    info = bridge.status_json()
    if not info.get('ready'):
        print('棋盘数据未就绪（DLL 未注入，或尚未进入对局）')
        return 1
    print(f'游戏状态={info["游戏状态"]} 玩家id={info["玩家id"]} 备战可用={info["备战可用"]}')
    print('当前场上棋子：')
    for u in info['棋子']:
        if u['在场上']:
            print(f'  {u["名称"]} ({u["星级"]}星) 行={u["行"]} 列={u["列"]} 装备={u.get("装备", "")}')
    return 0


def cmd_inject(args):
    dll = args.dll or os.path.join(HERE, 'ccc.exe')
    ok, msg = inject_into_game(dll, process_names=DEFAULT_PROCESS_NAMES)
    print('注入结果:', 'OK' if ok else 'FAIL', msg)
    return 0 if ok else 1


def cmd_run(args):
    if args.inject:
        dll = args.dll or os.path.join(HERE, 'ccc.exe')
        ok, msg = inject_into_game(dll)
        print('注入:', ok, msg)
    bridge = TftPositionBridge(verbose=True)
    bridge.wait_ready(timeout=args.timeout)
    data = json.load(open(args.home, 'r', encoding='utf-8'))
    # 兼容直接 {"home":[...]} 或纯 list
    home = data['home'] if isinstance(data, dict) and 'home' in data else data
    name_map = json.loads(args.name_map) if args.name_map else None
    res = bridge.apply_home(home, name_map=name_map, dry_run=args.dry_run)
    print(json.dumps(res, ensure_ascii=False, indent=2))
    return 0


def cmd_target(args):
    if args.inject:
        ok, msg = inject_into_game(args.dll or os.path.join(HERE, 'ccc.exe'))
        print('注入:', ok, msg)
    bridge = TftPositionBridge(verbose=True)
    bridge.wait_ready(timeout=args.timeout)
    target = []
    for s in args.pos:
        name, r, c = s.split(':')
        target.append({'名称': name, '行': int(r), '列': int(c)})
    res = bridge.apply_target(target, dry_run=args.dry_run)
    print(json.dumps(res, ensure_ascii=False, indent=2))
    return 0


def cmd_mirror(args):
    if args.inject:
        ok, msg = inject_into_game(args.dll or os.path.join(HERE, 'ccc.exe'))
        print('注入:', ok, msg)
    bridge = TftPositionBridge(verbose=False)
    bridge.wait_ready(timeout=args.timeout)
    local, snap = bridge.positioner.read_state()
    from snapshot import local_units
    units = local_units(snap, local)
    mirror = (6, 5, 4, 3, 2, 1, 0)
    client = DiaocallClient(verbose=True)
    # 两两交换的镜像要先落到目标格（用临时格防碰撞由 plan 处理，这里简单走两阶段）
    calls = []
    for u in units:
        if u['在场上']:
            new_c = mirror[int(u['列'])]
            r = client.call('Server_MoveActor', (u['地址'], local['场上Grid'], int(u['行']) * 7 + new_c))
            print(f'镜像 {u["名称"]} ({u["行"]},{u["列"]}) -> ({u["行"]},{new_c}) 结果={r.get("结果")}')
            time.sleep(0.05)
    return 0


def main():
    ap = argparse.ArgumentParser(description='TFT 一键换位（绕开 bbb 卡密，直调游戏引擎）')
    sub = ap.add_subparsers(dest='cmd', required=True)

    p = sub.add_parser('status')
    p.set_defaults(func=cmd_status)

    p = sub.add_parser('inject')
    p.add_argument('dll', nargs='?', default=None)
    p.set_defaults(func=cmd_inject)

    p = sub.add_parser('run')
    p.add_argument('--home', required=True, help='jcc-ai 输出的 home JSON 路径')
    p.add_argument('--name-map', default=None, help='JSON 字符串：{模型棋子名: 游戏内棋子名}')
    p.add_argument('--inject', action='store_true')
    p.add_argument('--dll', default=None)
    p.add_argument('--timeout', type=float, default=60)
    p.add_argument('--dry-run', action='store_true')
    p.set_defaults(func=cmd_run)

    p = sub.add_parser('target')
    p.add_argument('--pos', action='append', required=True, help='格式 名称:行:列（可多次），行0=后排..3=前排')
    p.add_argument('--inject', action='store_true')
    p.add_argument('--dll', default=None)
    p.add_argument('--timeout', type=float, default=60)
    p.add_argument('--dry-run', action='store_true')
    p.set_defaults(func=cmd_target)

    p = sub.add_parser('mirror')
    p.add_argument('--inject', action='store_true')
    p.add_argument('--dll', default=None)
    p.add_argument('--timeout', type=float, default=60)
    p.add_argument('--dry-run', action='store_true')
    p.set_defaults(func=cmd_mirror)

    args = ap.parse_args()
    sys.exit(args.func(args))


if __name__ == '__main__':
    main()
