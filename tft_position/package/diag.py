# -*- coding: utf-8 -*-
"""纯只读环境诊断（不向游戏写任何内存，不修改游戏进程）。"""
import ctypes, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
if sys.platform == 'win32':
    try:
        ctypes.windll.kernel32.SetConsoleOutputCP(65001)
        sys.stdout.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

from injector import find_process_pids, diagnose_access, detect_anticheat, DEFAULT_PROCESS_NAMES

print('==== TFT 进程与权限只读诊断 ====')
procs = []
from injector import list_all_processes
for pid, name in list_all_processes():
    low = name.lower()
    if any(k in low for k in ('tft', 'jcc', 'jkchess', 'shipping', 'wegame', 'league', 'riot', 'client')):
        procs.append((pid, name))
print('系统里名称相关的进程：', procs if procs else '（没找到）')

pids = find_process_pids(DEFAULT_PROCESS_NAMES)
if not pids and procs:
    print('没有找到默认进程名 ' + ','.join(DEFAULT_PROCESS_NAMES) + '，改为对上面疑似进程诊断：')
    pids = procs

if not pids:
    print('未找到可诊断的游戏进程，请先把游戏启动到对局内再运行本脚本。')
else:
    for pid, name in pids:
        print(diagnose_access(pid))
        print('-' * 60)

print('反作弊进程检测：', detect_anticheat())
print('\n把以上全部输出发给我即可判断下一步用哪种注入方式。')
