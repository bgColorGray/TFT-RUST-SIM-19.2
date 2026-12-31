# -*- coding: utf-8 -*-
"""一键自测脚本（Windows 双击 bat 运行，或 python selftest.py [子命令]）。

子命令：
  offline   离线协议与换位逻辑自检（不需要游戏）
  status    查看目标进程与共享内存通道状态
  inject    注入 ccc.exe 到游戏进程
  ready     等待并检查 diaocall 通道就绪（最多等待 --timeout 秒）
  micro     安全微移测试：自动选场上 1 颗棋子横移 1 格再移回（不改阵容，用来验证引擎调用真实生效）
  mirror    全场左右镜像换位（用后直接再跑一次 mirror 即可还原）
  full      全量测试：注入 → 等通道就绪 → 微移测试（并打印诊断信息）
"""
import argparse
import ctypes
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

# 控制台 UTF-8 输出（避免中文乱码）
if sys.platform == 'win32':
    try:
        ctypes.windll.kernel32.SetConsoleOutputCP(65001)
        ctypes.windll.kernel32.SetConsoleCP(65001)
    except Exception:
        pass
    sys.stdout.reconfigure(encoding='utf-8', errors='replace')
    sys.stderr.reconfigure(encoding='utf-8', errors='replace')


def header(title):
    print('\n' + '=' * 64)
    print('  ' + title)
    print('=' * 64, flush=True)


def ensure_log_dir():
    for d in (r'C:\TFT_Gwen', r'C:\TFT_Gwen\log'):
        try:
            os.makedirs(d, exist_ok=True)
        except Exception as e:
            print(f'提示：创建日志目录 {d} 失败（不影响注入，仅影响收集 DLL 日志）：{e}')


def find_candidate_processes():
    """列出所有像游戏客户端的进程，供用户识别/选择。"""
    from injector import _kernel32, TH32CS_SNAPPROCESS
    import ctypes.wintypes

    k32 = _kernel32()

    class PROCESSENTRY32W(ctypes.Structure):
        _fields_ = [
            ('dwSize', ctypes.c_uint32), ('cntUsage', ctypes.c_uint32), ('th32ProcessID', ctypes.c_uint32),
            ('th32DefaultHeapID', ctypes.POINTER(ctypes.c_ulong)), ('th32ModuleID', ctypes.c_uint32),
            ('cntThreads', ctypes.c_uint32), ('th32ParentProcessID', ctypes.c_uint32),
            ('pcPriClassBase', ctypes.c_long), ('dwFlags', ctypes.c_uint32),
            ('szExeFile', ctypes.c_wchar * 260),
        ]

    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    out = []
    if not snap:
        return out
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(pe)
        ok = k32.Process32FirstW(snap, ctypes.byref(pe))
        while ok:
            name = pe.szExeFile
            low = name.lower()
            if any(k in low for k in ('tft', 'jcc', 'jkchess', 'shipping', 'league', 'wegame', 'riot')):
                out.append((int(pe.th32ProcessID), name))
            pe = PROCESSENTRY32W()
            pe.dwSize = ctypes.sizeof(pe)
            ok = k32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)
    return out


def check_conflicting_software():
    """提示用户先关掉原版卡密软件，避免双份 DLL 注入冲突。"""
    from injector import _kernel32, TH32CS_SNAPPROCESS
    k32 = _kernel32()

    class PROCESSENTRY32W(ctypes.Structure):
        _fields_ = [
            ('dwSize', ctypes.c_uint32), ('cntUsage', ctypes.c_uint32), ('th32ProcessID', ctypes.c_uint32),
            ('th32DefaultHeapID', ctypes.POINTER(ctypes.c_ulong)), ('th32ModuleID', ctypes.c_uint32),
            ('cntThreads', ctypes.c_uint32), ('th32ParentProcessID', ctypes.c_uint32),
            ('pcPriClassBase', ctypes.c_long), ('dwFlags', ctypes.c_uint32),
            ('szExeFile', ctypes.c_wchar * 260),
        ]
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    found = []
    if not snap:
        return found
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(pe)
        ok = k32.Process32FirstW(snap, ctypes.byref(pe))
        while ok:
            if pe.szExeFile.lower() in ('bbb.exe', 'aaa.exe', 'tft_gwen.exe', 'ddd.exe'):
                found.append(pe.szExeFile)
            pe = PROCESSENTRY32W()
            pe.dwSize = ctypes.sizeof(pe)
            ok = k32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)
    return found


def dump_dll_logs():
    """打印 DLL 自写日志的末尾，方便定位卡在哪一步。"""
    print('\n--- DLL 自写诊断日志尾部 ---')
    candidates = [os.path.join(r'C:\TFT_Gwen\log', 'fault.txt')]
    try:
        files = sorted(
            [os.path.join(r'C:\TFT_Gwen', f) for f in os.listdir(r'C:\TFT_Gwen') if f.endswith('.txt')],
            key=os.path.getmtime, reverse=True,
        )
        candidates = files[:2] + candidates
    except Exception:
        pass
    shown = 0
    for p in candidates:
        if os.path.isfile(p):
            try:
                sz = os.path.getsize(p)
                with open(p, 'rb') as f:
                    f.seek(max(0, sz - 6000))
                    raw = f.read()
                for enc in ('utf-8', 'gbk', 'utf-16-le'):
                    try:
                        txt = raw.decode(enc)
                        break
                    except Exception:
                        continue
                else:
                    txt = raw.decode('utf-8', errors='replace')
                print(f'[{p}] 最后部分：\n{txt[-2000:]}')
                shown += 1
            except Exception as e:
                print(f'读取 {p} 失败：{e}')
    if not shown:
        print('（暂未找到 C:\\TFT_Gwen 下的 DLL 日志文件）')


def get_admin_level():
    if sys.platform != 'win32':
        return '非 Windows'
    try:
        import ctypes
        if ctypes.windll.shell32.IsUserAnAdmin():
            return '管理员'
    except Exception:
        pass
    return '非管理员（建议右键以管理员身份运行）'


def run_offline():
    header('第 0 步：离线自检（不依赖游戏）')
    # 直接执行包内离线自检模块
    import test_offline
    test_offline.main()
    print('\n离线自检全部通过！说明 Python 运行环境与包本身正常。\n')
    return 0


def run_status(args):
    header('查看状态')
    print('运行权限：', get_admin_level())
    procs = find_candidate_processes()
    print('检测到的相关进程：', procs if procs else '（无）')
    from injector import find_process_pids, DEFAULT_PROCESS_NAMES
    names = (args.process,) if args.process else DEFAULT_PROCESS_NAMES
    pids = find_process_pids(names)
    print('目标游戏进程：', pids if pids else '（未找到）')

    from api import TftPositionBridge
    bridge = TftPositionBridge(verbose=False)
    alive = bridge.client.is_alive()
    print('diaocall 共享内存存在：', alive)
    info = bridge.status_json()
    if not info.get('ready'):
        print('棋盘快照未就绪（可能未注入 DLL，或不在对局备战/战斗阶段）。')
        return 1
    print(f"游戏状态={info['游戏状态']}  玩家id={info['玩家id']}  备战可用={info['备战可用']}")
    print('当前场上棋子：')
    for u in info['棋子']:
        if u['在场上']:
            print(f"  {u['名称']}  行={u['行']} 列={u['列']}  状态={u['状态']}")
    return 0


def do_inject(args, force=False):
    from injector import find_process_pids, inject_dll, DEFAULT_PROCESS_NAMES
    names = (args.process,) if args.process else DEFAULT_PROCESS_NAMES
    pids = find_process_pids(names)
    if not pids:
        print('错误：没找到目标游戏进程！请先打开游戏并进入对局后再运行。')
        print('如果游戏进程名不是 ' + ','.join(names) + '，用 --process 你的进程名.exe 指定。')
        procs = find_candidate_processes()
        print('当前机器上疑似游戏相关的进程有：', procs)
        return False

    dll = os.path.abspath(args.dll or os.path.join(HERE, 'ccc.exe'))
    print(f'准备注入 DLL: {dll}')
    ok_any = False
    for pid, pname in pids:
        ok, hmod, msg = inject_dll(pid, dll)
        print(f'  注入 PID={pid} ({pname}): {msg}')
        if ok:
            ok_any = True
    return ok_any


def do_ready(client, timeout=60):
    t0 = time.monotonic()
    last_state = None
    while time.monotonic() - t0 < timeout:
        alive = client.is_alive()
        if alive:
            from snapshot import parse_local_info, parse_snapshot, WANJIADATA_SIZE, KUAIZHAO_SIZE
            loc = parse_local_info(client.read_block('wanjiadata', WANJIADATA_SIZE) or b'')
            snap = parse_snapshot(client.read_block('kuaizhao', KUAIZHAO_SIZE) or b'')
            gs = snap['游戏状态'] if snap else None
            fg = loc.get('场上Grid') if loc else None
            msg = f'通道已建立 | 游戏状态={gs} | 场上Grid={"OK" if fg else "空"}'
            if msg != last_state:
                print(msg, flush=True)
                last_state = msg
            if fg:
                print(f'[OK] 通道与棋盘数据就绪（耗时 {time.monotonic()-t0:.1f}s）')
                return True
        time.sleep(0.5)
    print(f'[超时] {timeout} 秒内棋盘数据未就绪。')
    return False


def run_inject_cmd(args):
    header('注入 ccc.exe（脱离 bbb 与卡密）')
    ensure_log_dir()
    conflict = check_conflicting_software()
    if conflict and not args.ignore_conflict:
        print('注意：检测到原版软件正在运行：', set(conflict))
        print('原版软件可能会重复注入或抢占共享内存，请先退出原版软件（含它的登录窗口与悬浮窗）后再测！')
        print('（如确认要并存，加 --ignore-conflict）')
        return 2
    ok = do_inject(args)
    return 0 if ok else 1


def run_ready_cmd(args):
    header('等待 diaocall 通道就绪')
    from shm_channel import DiaocallClient
    client = DiaocallClient(verbose=False)
    ok = do_ready(client, timeout=args.timeout)
    if not ok:
        dump_dll_logs()
        print('\n常见原因排查：')
        print('1) 游戏是否已进入一局真实的对局（备战/战斗阶段）？在大厅、选人界面 DLL 不会开始工作。')
        print('2) 游戏渲染方式是否为 D3D11 或 D3D12？（极少见的纯 Vulkan 模式不被支持）')
        print('3) 游戏如果崩溃了，请重启游戏后重测，并把上面打印的 fault.txt 内容发回。')
        return 1
    return 0


def run_micro(args):
    """安全微移：选场上第一颗非目标锁定的棋子，往同行空格挪 1 格再挪回。"""
    header('安全微移测试（横移 1 格再移回，不破坏阵型）')
    from api import TftPositionBridge
    bridge = TftPositionBridge(verbose=True)
    local, snap = bridge.positioner.read_state()
    from snapshot import local_units
    units = local_units(snap, local)
    field_units = [u for u in units if u['在场上']]
    if not field_units:
        print('当前场上没有棋子，无法测试换位！请先上场至少 1 个英雄。')
        return 1

    # 优先找旁边有同排空格的棋子
    occ = {(u['行'], u['列']) for u in field_units}
    pick = field_units[0]
    target_rc = None
    for u in field_units:
        r, c = u['行'], u['列']
        for nc in (c + 1, c - 1):
            if 0 <= nc < 7 and (r, nc) not in occ:
                pick = u
                target_rc = (r, nc)
                break
        if target_rc:
            break
    if target_rc is None:
        # 场上全满：挑第一个棋子和它右边相邻的互换（交换再换回）
        u0 = field_units[0]
        neighbor = next((u for u in field_units if u['行'] == u0['行'] and u['列'] == (u0['列'] + 1) % 7), None)
        print(f'场上已满 7 格，先微移 {u0["名称"]} 到空格候补或直接原地确认：')
        # 选另一个不相邻的交换再换回风险高，简单做法：挑有 1 个空格的概率已覆盖，满场时直接原地调用验证通道
        print('尝试“原位微移”验证引擎调用链路（把该棋子发向自己当前格子，引擎应返回已调用）...')
        client = bridge.client
        t = time.monotonic()
        r = client.call('Server_MoveActor', (u0['地址'], local['场上Grid'], int(u0['行']) * 7 + int(u0['列'])), timeout=5)
        print(f"结果码={r.get('结果')} 说明={r.get('说明')} 耗时={time.monotonic()-t:.3f}s")
        if r.get('结果') == 1:
            print('[OK] 引擎已接收 Server_MoveActor 调用（满场未产生位移，建议下掉 1 颗棋子留出空格后再跑一次观察真实位移）')
            return 0
        dump_dll_logs()
        return 1

    orig_pos = (pick['行'], pick['列'])
    print(f"选中测试棋子：{pick['名称']}，当前位置 {orig_pos} → 临时移动到 {target_rc}（2 秒后自动移回）")
    client = bridge.client
    t0 = time.monotonic()
    r1 = client.call('Server_MoveActor', (pick['地址'], local['场上Grid'], target_rc[0] * 7 + target_rc[1]), timeout=5)
    dt1 = time.monotonic() - t0
    print(f"第 1 步移动：结果码={r1.get('结果')} ({r1.get('说明')})，耗时={dt1:.3f}s")
    if r1.get('结果') != 1:
        print('[FAIL] 引擎未执行调用！')
        dump_dll_logs()
        return 1

    print('请盯着游戏棋盘看这 2 秒，棋子应该已经移动了！', flush=True)
    time.sleep(2.5)

    r2 = client.call('Server_MoveActor', (pick['地址'], local['场上Grid'], orig_pos[0] * 7 + orig_pos[1]), timeout=5)
    print(f"第 2 步移回：结果码={r2.get('结果')} ({r2.get('说明')})")
    time.sleep(0.3)

    # 快照复核
    local2, snap2 = bridge.positioner.read_state()
    us2 = local_units(snap2, local2)
    back = next((u for u in us2 if u['地址'] == pick['地址']), None)
    if back and (back['行'], back['列']) == orig_pos:
        print(f'[PASS] 快照确认棋子已回到原位 {orig_pos}，换位链路完全可用！')
        return 0
    print(f"提示：快照里该棋子当前位置为 {(back['行'], back['列']) if back else '未找到'}，请肉眼确认游戏画面。")
    return 0


def run_mirror_cmd(args):
    header('全场左右镜像换位')
    from api import TftPositionBridge
    from snapshot import local_units
    bridge = TftPositionBridge(verbose=False)
    local, snap = bridge.positioner.read_state()
    if not local or not snap:
        print('棋盘未就绪')
        return 1
    units = [u for u in local_units(snap, local) if u['在场上']]
    mirror = (6, 5, 4, 3, 2, 1, 0)
    client = bridge.client
    ok = 0
    for u in units:
        nc = mirror[int(u['列'])]
        r = client.call('Server_MoveActor', (u['地址'], local['场上Grid'], int(u['行']) * 7 + nc), timeout=3)
        print(f"  {u['名称']} ({u['行']},{u['列']})->({u['行']},{nc}) 结果={r.get('结果')}")
        if r.get('结果') == 1:
            ok += 1
        time.sleep(0.04)
    print(f'完成 {ok}/{len(units)}，再运行一次 mirror 即可恢复镜像前站位。')
    return 0


def run_full(args):
    header('一键全流程测试（离线自检 → 注入 → 通道就绪 → 微移换位）')
    rc = run_offline()
    if rc != 0:
        return rc
    time.sleep(0.5)
    rc = run_inject_cmd(args)
    if rc != 0:
        return rc
    print('等待 3 秒让 DLL 完成 D3D 挂钩初始化...')
    time.sleep(3)
    from shm_channel import DiaocallClient
    client = DiaocallClient(verbose=False)
    if not do_ready(client, timeout=args.timeout):
        print('注入本身已返回成功，但共享内存通道尚未就绪。')
        dump_dll_logs()
        return 1
    return run_micro(args)


def main():
    ap = argparse.ArgumentParser(description='TFT 一键换位离线包自测工具')
    ap.add_argument('step', nargs='?', default='full', choices=['offline', 'status', 'inject', 'ready', 'micro', 'mirror', 'full'])
    ap.add_argument('--process', default=None, help='指定游戏进程名（默认 TFTTencentClient-Win64-Shipping.exe）')
    ap.add_argument('--dll', default=None, help='指定 DLL 路径（默认包内 ccc.exe）')
    ap.add_argument('--timeout', type=float, default=90, help='等待通道就绪超时秒数')
    ap.add_argument('--ignore-conflict', action='store_true')
    args = ap.parse_args()

    table = {
        'offline': lambda: run_offline(),
        'status': lambda: run_status(args),
        'inject': lambda: run_inject_cmd(args),
        'ready': lambda: run_ready_cmd(args),
        'micro': lambda: run_micro(args),
        'mirror': lambda: run_mirror_cmd(args),
        'full': lambda: run_full(args),
    }
    rc = table[args.step]()
    if args.step != 'full':
        # 交互窗口里给用户留时间看结果
        try:
            if sys.stdin is not None and sys.stdin.isatty():
                input('\n按回车键关闭窗口...')
        except EOFError:
            pass
    sys.exit(rc or 0)


if __name__ == '__main__':
    main()
