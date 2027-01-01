# -*- coding: utf-8 -*-
"""gwen_bilateral.py — 站位双边博弈桥接层（接入 TFT_Gwen / tft_position）。

功能：
  1. 从 TFT_Gwen 注入 DLL 的共享内存读取：
     - kuaizhao    : 全部玩家（自己 + 对手）血量、等级、金币、场上棋子（DA名/星级/行列/装备）、游戏状态(ETFTPhaseType)
     - wanjiadata  : 本地玩家id、场上Grid、备战Grid
     - haikesi     : 本地已拥有海克斯（偏移 416=有效标志, 420=已拥有列表[4]×100字节）
     - duizhanjilu : 最近交手对手ID列表（60×uint32，最后一个非零即最近一次对手）
  2. 把棋盘转成模拟器输入（行 0=后排..3=前排，列 0..6，单位/装备/海克斯均为引擎 DA_ ID；
     纯经济类海克斯自动忽略，战斗类海克斯全部传入；符咒可通过参数传入）。
  3. 通过长驻子进程 gwen_solve.exe serve 做双边博弈搜索：
       mode = 'hp'(净血量收益优先, 默认) | 'win'(胜率优先) | 'survive'(生存/防淘汰优先) | 'auto'(残血自动survive)
       目标函数基于原版 TacticianDamage：净血量收益 = 敌方玩家扣血 - 我方玩家扣血。
  4. 按棋子对象地址 Actor 调用 Server_MoveActor 执行换位（同名棋子不混淆；自动腾开挡路棋子；
     支持优先移动主C/主坦，时间紧迫时也能先保核心）。
  5. AutoPositionLoop：后台线程滚动预搜索 + 自学习回合备战时长，在备战最后约 1 秒针对对手
     最新棋盘做最终精算并自动落子（防对手临场换位克制）。

坐标约定（已用原程序反汇编 ea主ui界面/自动站位/左右换位 三重核对）：
  kuaizhao 的 '行' == 模拟器 row（0=最后排，3=最前排），'列' == col（0..6），Server_MoveActor Slot = 行*7+列。

典型用法（与 tft_position 一起）：
    sys.path.insert(0, r'C:\\TFT_Gwen\\tft_position\\package')   # 或 pkg 所在目录
    from gwen_bilateral import GwenBilateral
    g = GwenBilateral()                      # 自动定位 gwen_solve.exe / data / name_map.json
    g.wait_ready(timeout=60)                 # 等 DLL 与共享内存就绪
    res = g.solve_once(mode='hp', seconds=8, apply=True)   # 单次搜索并执行
    loop = g.start_auto(mode='hp', apply=True)             # 每回合最后一秒自动站最佳位置
"""
import argparse
import json
import os
import queue
import statistics
import struct
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))

# 默认在 gwen_bilateral.py 同目录找 pkg 布局，或在常见的安装目录找
def _find_home_dir():
    candidates = [
        os.environ.get('GWEN_BILATERAL_HOME', ''),
        HERE,
        os.path.join(HERE, 'gwen_solver'),
        r'C:\gwen_bridge',
        r'C:\TFT_Gwen\gwen_solver',
    ]
    for d in candidates:
        if d and os.path.isfile(os.path.join(d, 'gwen_solve.exe')):
            return d
    return HERE

HOME_DIR = _find_home_dir()

# ETFTPhaseType (来自 S19 scripts.json.gz 枚举):
# 4=PlanningArrival, 5=Planning, 6=PlanningCeremony, 7=PlanningDeparture -> 备战
# 8=CombatArrival, 9=Combat, 10=CombatCeremony, 11=CombatCleanup, 12=CombatDeparture -> 战斗/结算
PLANNING_PHASES = (4, 5, 6, 7)
COMBAT_PHASES = (8, 9, 10, 11, 12)


def _u16str(buf, off, max_chars):
    raw = bytes(buf[off:off + max_chars * 2])
    for i in range(0, len(raw), 2):
        if raw[i:i + 2] == b'\x00\x00':
            raw = raw[:i]
            break
    return raw.decode('utf-16-le', errors='replace').strip()


def _load_name_map(home_dir=HOME_DIR):
    p = os.path.join(home_dir, 'name_map.json')
    if not os.path.isfile(p):
        p = os.path.join(HERE, 'name_map.json')
    if not os.path.isfile(p):
        p = os.path.join(HERE, 'engine_ids.json')
    with open(p, encoding='utf-8') as f:
        d = json.load(f)
    d.setdefault('playable_units', [u for u in d.get('champions', []) if u.startswith('DA_') and u.endswith('19') and '_' not in u[3:-2]])
    d.setdefault('units', list(d['playable_units']))
    d.setdefault('items', [])
    d.setdefault('augments', [])
    d.setdefault('charms', [])
    d.setdefault('item_cn_to_da', {})
    d.setdefault('aug_cn_to_da', {})
    d.setdefault('econ_only_augments', [])
    d.setdefault('unit_cn_to_da', {})
    d.setdefault('da_to_cn', {})
    d.setdefault('item_da_to_cn', {})
    return d


class SolverClient:
    """长驻 gwen_solve.exe serve 子进程的可靠客户端（stdin/stdout 行 JSON，带超时看门狗）。"""

    def __init__(self, exe_path=None, data_dir=None, threads=4, verbose=True):
        self.home_dir = _find_home_dir()
        self.exe_path = exe_path or os.path.join(self.home_dir, 'gwen_solve.exe')
        self.data_dir = data_dir or os.path.join(self.home_dir, 'data')
        self.threads = max(1, int(threads))
        self.verbose = verbose
        self.proc = None
        self._q = queue.Queue()
        self._reader_t = None
        self._lock = threading.Lock()
        self._req_id = 0

    def _log(self, msg):
        if self.verbose:
            print(f'[gwen_solve] {msg}', flush=True)

    def start(self, warmup_timeout=30.0):
        if self.proc and self.proc.poll() is None:
            return True
        cmd = [self.exe_path, 'serve', self.data_dir, str(self.threads)]
        self._log(f'启动: {" ".join(cmd)}')
        creationflags = getattr(subprocess, 'CREATE_NO_WINDOW', 0) if os.name == 'nt' else 0
        self.proc = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            bufsize=0, creationflags=creationflags,
        )
        self._q = queue.Queue()

        def _read_stdout():
            while True:
                try:
                    raw = self.proc.stdout.readline()
                except Exception:
                    break
                if not raw:
                    self._q.put(None)
                    break
                self._q.put(raw)

        self._reader_t = threading.Thread(target=_read_stdout, daemon=True)
        self._reader_t.start()

        t0 = time.monotonic()
        # 预热（Worker 在内部先编译 4 个线程的脚本缓存，用 ping 或极短请求测通）
        req = {'id': '__ping__', 'cmd': 'ping'}
        ok, resp = self._send_raw(req, timeout=warmup_timeout)
        if not ok:
            self.close()
            raise RuntimeError(f'gwen_solve 启动超时/失败: {resp}')
        return True

    def _send_raw(self, req, timeout):
        with self._lock:
            if not self.proc or self.proc.poll() is not None:
                return False, {'error': 'process not running'}
            data = (json.dumps(req, ensure_ascii=False) + '\n').encode('utf-8')
            try:
                self.proc.stdin.write(data)
                self.proc.stdin.flush()
            except Exception as e:
                return False, {'error': f'write failed: {e}'}
            t0 = time.monotonic()
            while True:
                rem = timeout - (time.monotonic() - t0)
                if rem <= 0:
                    return False, {'error': f'timeout after {timeout:.1f}s'}
                try:
                    line = self._q.get(timeout=min(rem, 1.0))
                except queue.Empty:
                    continue
                if line is None:
                    return False, {'error': 'solver closed stdout'}
                line = line.decode('utf-8', errors='replace').strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except Exception:
                    continue
                if obj.get('id') != req.get('id'):
                    # 忽略上一轮残留响应（例如刚超时过的请求）
                    continue
                return True, obj

    def search(self, req, extra_timeout=5.0):
        with self._lock:
            self._req_id += 1
            rid = f'r{self._req_id}_{time.time_ns() % 1000000}'
        r = dict(req)
        r['id'] = rid
        budget = float(r.get('seconds', 8.0))
        ok, obj = self._send_raw(r, timeout=budget + extra_timeout)
        if not ok:
            # 子进程超时/崩溃 -> 重启，保证下次可用
            self._log(f'请求异常（{obj.get("error")}），重启 solver 子进程...')
            self.close()
            try:
                self.start()
            except Exception as e:
                self._log(f'重启失败: {e}')
        return obj if isinstance(obj, dict) else {'ok': False, 'error': str(obj)}

    def close(self):
        if self.proc:
            try:
                self.proc.kill()
            except Exception:
                pass
            self.proc = None



class DiaoCall2Client:
    """直接读写 `diaocall2`（73984 字节 = 32 槽 × 2312 字节）调用子系统原生函数的轻量客户端。

    偏移全部取自原版 f通用调用2.pyc 的 ctypes 类定义并核对 DLL 断言：
      函数名 0, 类名 64, 对象名 128, 参数 176, 文本池 688, 字符串 1456, 指针参数偏移 1488,
      返回偏移 1504, 返回大小 1506, 预留 1508, 结果 1512, 返回值 1528, 槽大小 2312, 块大小 73984。
    """

    SLOT_SIZE = 2312
    SLOT_COUNT = 32
    BLOCK_SIZE = 73984
    CLIENT_HEAD = 1512
    OFF_RES = 1512
    OFF_RET = 1528

    def __init__(self, client, verbose=False):
        self.client = client
        self.verbose = verbose
        self._rr = 0
        self._backend = getattr(client, 'backend', None)
        if self._backend is None:
            self._backend = client  # client 自身有 read_block / write_locked

    def _read(self):
        return self.client.read_block('diaocall2', self.BLOCK_SIZE)

    def _write_head(self, slot_idx, head1512):
        base = slot_idx * self.SLOT_SIZE
        if hasattr(self._backend, 'write_locked'):
            return bool(self._backend.write_locked('diaocall2', base, bytes(head1512)))
        if hasattr(self.client, 'backend') and hasattr(self.client.backend, 'write_locked'):
            return bool(self.client.backend.write_locked('diaocall2', base, bytes(head1512)))
        return False

    def call(self, class_name, func_name, ret_type='double', timeout=0.12):
        """调用零参数原生函数并读取返回值。ret_type: 'double'|'int'|'bool'。失败返回 None。"""
        if ret_type == 'double':
            ret_sz, fmt = 8, '<d'
        elif ret_type == 'int':
            ret_sz, fmt = 4, '<i'
        else:
            ret_sz, fmt = 1, '<B'
        cur = self._read()
        if not cur or len(cur) < self.BLOCK_SIZE:
            return None
        # 找空闲槽：函数名为空且结果字段非 0（已消费），或整块还没用过
        slot_idx = None
        for k in range(self.SLOT_COUNT):
            i = (self._rr + k) % self.SLOT_COUNT
            off = i * self.SLOT_SIZE
            has_name = any(cur[off:off + 64])
            res = struct.unpack_from('<i', cur, off + self.OFF_RES)[0]
            if not has_name and res != 0:
                slot_idx = i
                break
        # 首次使用可能整块都是 0，只要函数名为空且整个参数区为空也允许（同原版判断）
        if slot_idx is None:
            for k in range(self.SLOT_COUNT):
                i = (self._rr + k) % self.SLOT_COUNT
                off = i * self.SLOT_SIZE
                if not any(cur[off:off + 64]) and struct.unpack_from('<i', cur, off + self.OFF_RES)[0] == 0:
                    # 检查是否从未被写过（文本/参数全零）
                    if not any(cur[off + 176:off + 176 + 32]):
                        slot_idx = i
                        break
        if slot_idx is None:
            return None
        self._rr = (slot_idx + 1) % self.SLOT_COUNT

        head = bytearray(self.CLIENT_HEAD)
        fn_b = func_name.encode('utf-8')[:63]
        cls_b = class_name.encode('utf-8')[:63]
        head[0:len(fn_b)] = fn_b
        head[64:64 + len(cls_b)] = cls_b
        struct.pack_into('<HH', head, 1504, 0, ret_sz)  # 返回偏移=0, 返回大小
        if not self._write_head(slot_idx, head):
            return None

        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            d = self._read()
            if not d:
                break
            base = slot_idx * self.SLOT_SIZE
            res = struct.unpack_from('<i', d, base + self.OFF_RES)[0]
            if res != 0:
                if res != 1:
                    return None
                raw = d[base + self.OFF_RET:base + self.OFF_RET + ret_sz]
                return struct.unpack(fmt, raw)[0]
            time.sleep(0.004)
        return None

class GwenBilateral:
    """站位双边博弈主接口。client 可传 tft_position.shm_channel.DiaocallClient 实例（复用已有通道）。"""

    def __init__(self, client=None, home_dir=None, threads=4, verbose=True, name_map=None):
        self.home_dir = home_dir or HOME_DIR
        self.verbose = verbose
        self.name_map = name_map or _load_name_map(self.home_dir)
        self._playable = set(self.name_map['playable_units'])
        self._units_all = set(self.name_map['units'])
        self._items = set(self.name_map['items'])
        self._augs = set(self.name_map['augments'])
        self._charms = set(self.name_map['charms'])
        self._item_cn = self.name_map['item_cn_to_da']
        self._aug_cn = self.name_map['aug_cn_to_da']
        self._unit_cn = self.name_map['unit_cn_to_da']
        self._econ_only = set(self.name_map['econ_only_augments'])

        # 共享内存读取后端
        self._external_client = client is not None
        if client is not None:
            self.client = client
        else:
            # 优先用 tft_position 的 shm_channel（同目录 / 环境变量 TFT_POSITION_DIR / C:\jccA\pkg）
            self.client = self._make_shm_client()

        # 是否执行引擎调用（client.call 支持 Server_MoveActor）；只读后端（如自建纯读后端）也可切回
        self.solver = SolverClient(
            exe_path=os.path.join(self.home_dir, 'gwen_solve.exe'),
            data_dir=os.path.join(self.home_dir, 'data'),
            threads=threads, verbose=verbose,
        )
        self._solver_started = False
        self._solver_lock = threading.Lock()

        # 回合追踪状态
        self._last_phase = None
        self._round_started_at = None       # 本回合首次进入备战的时间戳
        self._round_seq = 0                 # 观测到的回合序号
        self._prev_planned_length = []      # 最近观测到的完整备战时长样本（秒）
        self.default_planning_seconds = 30.0
        self._auto_loop = None
        self._last_result = None
        self.diaocall2 = DiaoCall2Client(self.client) if self.client is not None else None
        self._d2_cache = {}
        self._d2_cache_t = 0.0
        self.d2_timer_ok = None  # None=未测试, True/False

    def _log(self, msg):
        if self.verbose:
            print(f'[gwen_bilateral] {msg}', flush=True)

    def _make_shm_client(self):
        # 1) 尝试 import tft_position 的 shm_channel
        search_paths = [
            os.environ.get('TFT_POSITION_DIR', ''),
            HERE,
            os.path.join(HERE, 'tft_position_pkg'),
            r'C:\jccA\pkg',
            r'C:\TFT_Gwen\tft_position\package',
        ]
        for d in search_paths:
            if d and os.path.isfile(os.path.join(d, 'shm_channel.py')):
                if d not in sys.path:
                    sys.path.insert(0, d)
                break
        try:
            if HERE not in sys.path:
                sys.path.insert(0, HERE)
            from shm_channel import DiaocallClient
            return DiaocallClient(verbose=False)
        except Exception:
            return self._PureShmReader()

    class _PureShmReader:
        """不依赖 diaocall 的纯 Windows 共享内存只读器（支持 _Mutex 互斥锁）。"""
        BLOCK_SIZES = {'kuaizhao': 201392, 'wanjiadata': 32, 'haikesi': 820, 'duizhanjilu': 240}

        def __init__(self):
            import ctypes
            self.k32 = ctypes.windll.kernel32
            self.k32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_wchar_p]
            self.k32.OpenFileMappingW.restype = ctypes.c_void_p
            self.k32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t]
            self.k32.MapViewOfFile.restype = ctypes.c_void_p
            self.k32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
            self.k32.CloseHandle.argtypes = [ctypes.c_void_p]
            self.k32.OpenMutexW.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_wchar_p]
            self.k32.OpenMutexW.restype = ctypes.c_void_p
            self.k32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
            self.k32.ReleaseMutex.argtypes = [ctypes.c_void_p]

        def read_block(self, name, size):
            import ctypes
            size = self.BLOCK_SIZES.get(name, size)
            mh = self.k32.OpenMutexW(0x100001, False, name + '_Mutex')
            locked = False
            if mh:
                locked = (self.k32.WaitForSingleObject(mh, 120) == 0)
            try:
                h = self.k32.OpenFileMappingW(4, False, name)  # FILE_MAP_READ
                if not h:
                    return None
                p = self.k32.MapViewOfFile(h, 4, 0, 0, size)
                if not p:
                    self.k32.CloseHandle(h)
                    return None
                buf = ctypes.string_at(p, size)
                self.k32.UnmapViewOfFile(p)
                self.k32.CloseHandle(h)
                return buf
            finally:
                if mh:
                    if locked:
                        self.k32.ReleaseMutex(mh)
                    self.k32.CloseHandle(mh)

    # ---------------- 基础生命周期 ----------------

    def ensure_solver(self):
        with self._solver_lock:
            if not self._solver_started:
                self.solver.start()
                self._solver_started = True

    def close(self):
        self.stop_auto()
        self.solver.close()

    def is_ready(self):
        local_raw = self.client.read_block('wanjiadata', 32)
        snap_raw = self.client.read_block('kuaizhao', 201392)
        if not local_raw or not snap_raw:
            return False, '共享内存不存在（游戏未启动或未注入 ccc 组件）'
        pid, field_grid = struct.unpack_from('<IQ', local_raw, 0)[0], struct.unpack_from('<Q', local_raw, 8)[0]
        gs = struct.unpack_from('<i', snap_raw, 0)[0]
        if not pid or not field_grid:
            return False, f'本地玩家信息尚未就绪（玩家id={pid}, 场上Grid={field_grid}）'
        if not (5 <= gs <= 12):
            return False, f'当前不在对局回合阶段（游戏状态/Phase={gs}）'
        return True, 'ok'

    def wait_ready(self, timeout=60.0):
        t0 = time.monotonic()
        last_reason = ''
        while time.monotonic() - t0 < timeout:
            ok, reason = self.is_ready()
            if ok:
                self.ensure_solver()
                self._log(reason + '，solver 已就绪')
                return True
            last_reason = reason
            time.sleep(0.5)
        raise TimeoutError(f'等待游戏/DLL 就绪超时：{last_reason}')

    # ---------------- 共享内存快照解析 ----------------

    def read_raw(self):
        local_raw = self.client.read_block('wanjiadata', 32)
        snap_raw = self.client.read_block('kuaizhao', 201392)
        local = None
        snap = None
        if local_raw and len(local_raw) >= 32:
            pid, fg, bg, tac = struct.unpack('<I4xQQQ', local_raw[:32])
            local = {'玩家id': pid, '场上Grid': fg, '备战Grid': bg, '小小英雄': tac}
        if snap_raw and len(snap_raw) >= 201392:
            gs = struct.unpack_from('<i', snap_raw, 0)[0]
            players = []
            for pi in range(8):
                base = 8 + pi * 25168
                ppid = struct.unpack_from('<I', snap_raw, base)[0]
                if ppid == 0:
                    continue
                pname = _u16str(snap_raw, base + 4, 50)
                hp, = struct.unpack_from('<f', snap_raw, base + 104)
                level, gold, elim, rank = struct.unpack_from('<iiii', snap_raw, base + 108)
                units = []
                for ci in range(38):
                    cb = base + 128 + ci * 568
                    addr = struct.unpack_from('<Q', snap_raw, cb)[0]
                    if not addr:
                        continue
                    uname = _u16str(snap_raw, cb + 8, 50)
                    star = struct.unpack_from('<f', snap_raw, cb + 108)[0]
                    row, col = struct.unpack_from('<ii', snap_raw, cb + 112)
                    grid = struct.unpack_from('<Q', snap_raw, cb + 120)[0]
                    status = _u16str(snap_raw, cb + 128, 20)
                    equips = []
                    for ei in range(4):
                        eq = _u16str(snap_raw, cb + 168 + ei * 100, 50)
                        if eq:
                            equips.append(eq)
                    units.append({
                        '地址': addr, '名称': uname, '星级': star, '行': row, '列': col,
                        '网格': grid, '状态': status, '装备': equips, '在场上': (status == '场上'),
                    })
                items = []
                for ii in range(32):
                    iaddr = struct.unpack_from('<Q', snap_raw, base + 24912 + ii * 8)[0]
                    iname = _u16str(snap_raw, base + 21712 + ii * 100, 50)
                    if iaddr and iname:
                        items.append({'名字': iname, '地址': iaddr})
                players.append({
                    '玩家标识': ppid, '名称': pname, '血量': hp, '等级': level, '金币': gold,
                    '已淘汰': elim, '排名': rank, '棋子': units, '道具': items,
                })
            bench_avail = list(struct.unpack_from('<9i', snap_raw, 201352))
            snap = {'游戏状态': gs, '玩家列表': players, '备战可用': bench_avail}

        # haikesi: 820 字节
        owned_augments_raw = []
        hk = self.client.read_block('haikesi', 820)
        if hk and len(hk) >= 820:
            valid_flag = struct.unpack_from('<i', hk, 416)[0]
            for i in range(4):
                nm = _u16str(hk, 420 + i * 100, 50)
                if nm:
                    owned_augments_raw.append(nm)

        # duizhanjilu: 60 x uint32 对手ID（0 跳过）
        history = []
        dz = self.client.read_block('duizhanjilu', 240)
        if dz and len(dz) >= 240:
            vals = struct.unpack('<60I', dz[:240])
            history = [v for v in vals if v != 0]

        return local, snap, owned_augments_raw, history

    # ---------------- 名称归一 / 映射 ----------------

    def normalize_unit(self, raw_name):
        """把游戏里的棋子名（DA_Yasuo19 / 带后缀 / 中文名 / 短英文名）归一为模拟器可识别的棋子 ID。"""
        if not raw_name:
            return None
        s = str(raw_name).strip()
        # 1. 已经是合法可玩棋子 ID
        if s in self._playable:
            return s
        # 2. 去掉已知的非本体后缀（英雄强化 / 形态后缀）
        t = s
        for suf in ('_HeroAugment_Override', '_HeroAugmentOverride'):
            t = t.replace(suf, '')
        for suf in ('_AP', '_AD'):
            if t.endswith(suf):
                t = t[:-3]
        if t in self._playable:
            return t
        if s in self._unit_cn:
            return self._unit_cn[s]
        # 3. 排除召唤物/假人/巴龙乐器等（不在可玩池的一律不进站位优化）
        return None

    def normalize_item(self, raw_name):
        if not raw_name:
            return None
        s = str(raw_name).strip()
        if s in self._items:
            return s
        if s in self._item_cn:
            da = self._item_cn[s]
            return da if da in self._items else None
        # 有些快照里装备写 'DA_BFSword19' 或者英文名：直接找白名单包含
        for k in self._items:
            if s == k or s in k:
                return k
        return None

    def normalize_augment(self, raw_name):
        if not raw_name:
            return None
        s = str(raw_name).strip()
        if s in self._augs:
            return s
        if s in self._aug_cn:
            da = self._aug_cn[s]
            return da if da in self._augs else None
        # 中文带「，等级2」后缀：用前缀匹配（同一海克斯的高阶版在 DA_..._LevelN）
        for cn, da in self._aug_cn.items():
            if cn and (s.startswith(cn) or cn.startswith(s[:4]) and len(s) >= 4):
                if da in self._augs:
                    return da
        for da in self._augs:
            if s == da:
                return da
        return None

    def _player_augments(self, raw_names, extra=None, skip_econ=True):
        out, seen = [], set()
        for nm in list(raw_names or []) + list(extra or []):
            da = self.normalize_augment(nm)
            if not da:
                continue
            if skip_econ and da in self._econ_only:
                continue
            if da not in seen:
                seen.add(da)
                out.append(da)
        return out

    def _board_units(self, p, field_only=True):
        out = []
        seen_cells = set()
        for u in p.get('棋子', []):
            on_field = u.get('在场上', u.get('状态') == '场上')
            if field_only and not on_field:
                continue
            da = self.normalize_unit(u.get('名称', ''))
            if not da:
                continue
            r, c = int(u.get('行', 0)), int(u.get('列', 0))
            if not (0 <= r < 4 and 0 <= c < 7):
                continue
            if (r, c) in seen_cells:
                continue
            seen_cells.add((r, c))
            items = []
            for eq in u.get('装备', []):
                ei = self.normalize_item(eq)
                if ei:
                    items.append(ei)
            out.append({
                'id': da, 'star': int(round(u.get('星级', 1)) or 1), 'r': r, 'c': c,
                'items': items, 'addr': u.get('地址', 0), 'raw_name': u.get('名称'),
            })
        return out

    # ---------------- 对手选择与请求构造 ----------------

    def read_round_timer(self, max_age=0.15):
        """通过 diaocall2 读当前回合精确剩余秒数与阶段/回合号。

        返回 dict: {'remaining': float|None, 'stage': int|None, 'round': int|None, 'planning': bool|None}
        若 diaocall2 不可用则返回全 None 字段（自动回退到学习估算）。
        """
        out = {'remaining': None, 'stage': None, 'round': None, 'planning': None}
        if self.diaocall2 is None:
            return out
        now = time.monotonic()
        # 阶段号/回合号在单回合内不变，缓存 2.0 秒；剩余秒数最多缓存 max_age 秒
        if now - self._d2_cache_t >= max_age:
            rem = self.diaocall2.call('TFTRoundSubsystem', 'GetRemainingTime', 'double', timeout=0.08)
            if rem is not None and isinstance(rem, (int, float)) and -5.0 <= rem <= 600.0:
                out['remaining'] = max(0.0, float(rem))
                self.d2_timer_ok = True
            elif self.d2_timer_ok is None:
                self.d2_timer_ok = False
            self._d2_cache['remaining'] = out['remaining']
            self._d2_cache_t = now
        else:
            out['remaining'] = self._d2_cache.get('remaining')

        if now - self._d2_cache.get('sr_t', 0) >= 2.0:
            st = self.diaocall2.call('TFTRoundSubsystem', 'GetCurrentStageNumber', 'int', timeout=0.06)
            rd = self.diaocall2.call('TFTRoundSubsystem', 'GetCurrentRoundNumber', 'int', timeout=0.06)
            pl = self.diaocall2.call('TFTRoundSubsystem', 'IsPlanningPhase', 'bool', timeout=0.06)
            if st is not None and 1 <= st <= 12:
                self._d2_cache['stage'] = int(st)
            if rd is not None and 1 <= rd <= 12:
                self._d2_cache['round'] = int(rd)
            if pl is not None:
                self._d2_cache['planning'] = bool(pl)
            self._d2_cache['sr_t'] = now
        out['stage'] = self._d2_cache.get('stage')
        out['round'] = self._d2_cache.get('round')
        out['planning'] = self._d2_cache.get('planning')
        return out

    def next_opponent_candidates(self, players, local_id, history=None):
        """可能的下一局对手（启发式）：存活对手中排除上一轮刚交手的那位。

        TFT 规则：存活玩家 >= 3 人时不会连续两轮打同一名对手，所以下一轮可能对手 =
        存活对手 − 上一轮对手（duizhanjilu 最后一个非零）；只剩 1 名对手时不排除。
        返回 (候选列表[按血量降序], 上一轮对手ID 或 None)。
        """
        alive = [p for p in players if int(p.get('玩家标识', 0)) != int(local_id)
                 and not p.get('已淘汰') and p.get('血量', 0) > 0]
        if not alive:
            return [], None
        h = [int(x) for x in (history or []) if x]
        last_opp = h[-1] if h else None
        cands = alive
        if last_opp is not None and len(alive) >= 2:
            filtered = [p for p in alive if int(p['玩家标识']) != last_opp]
            if filtered:
                cands = filtered
        return sorted(cands, key=lambda p: -p.get('血量', 0)), last_opp

    def pick_opponent(self, players, local_id, opponent_id=None, history=None, phase=None):
        alive = [p for p in players if p.get('玩家标识') != local_id and not p.get('已淘汰') and p.get('血量', 0) > 0]
        alive_by_id = {int(p['玩家标识']): p for p in alive}
        if opponent_id is not None:
            if opponent_id in alive_by_id:
                return alive_by_id[opponent_id], 'explicit'
            # 指定对手已淘汰 -> 返回 None，由调用方提示
            return None, f'指定对手 {opponent_id} 不存在或已淘汰'
        # 默认对手 = 可能的下一局对手：存活玩家中排除上一轮对手（duizhanjilu 最后一条）。
        # 有多个可能对手时，默认取血量最高（最强）的那位作为目标。
        cands, last_opp = self.next_opponent_candidates(players, local_id, history)
        if cands:
            return cands[0], 'possible_next'
        # 2) 极端兜底：存活且血量最高
        if alive:
            return sorted(alive, key=lambda p: -p.get('血量', 0))[0], 'default_first'
        return None, '无存活对手'

    def _infer_stage_round(self, local_p):
        """kuaizhao 2026-12-04 后删了阶段/回合字段：由观测回合序号 + 本地玩家等级推断阶段。"""
        # 回合序号 _round_seq 在状态更新里维护
        r = max(1, self._round_seq or 1)
        # 云顶标准：stage 1 有 4 个战斗回合，之后每阶段 7 回合（含选秀/打野）
        # 保守近似：每 7 回合进一个阶段，起始阶段按玩家等级估计（等级<=4 -> stage2, 5->3, 6~7->4, 8->5）
        lv = int(local_p.get('等级', 6) or 6)
        est_stage = 2 if lv <= 4 else (3 if lv == 5 else (4 if lv <= 7 else 5))
        stage = max(2, min(7, est_stage))
        round_num = ((r - 1) % 7) + 1
        return stage, round_num

    def build_request(self, opponent_id=None, mode='hp', seconds=8.0, stay_weight=0.35,
                      away_augments=None, home_augments=None, home_charms=None, away_charms=None,
                      stage=None, round_num=None, opponent_p=None, extra_opp_pool=None,
                      include_away_variations=True):
        local, snap, owned_aug_raw, history = self.read_raw()
        if not local or not snap:
            raise RuntimeError('读不到共享内存快照（游戏不在对局 / 未注入 / 权限不足）')
        local_id = local['玩家id']
        local_p = next((p for p in snap['玩家列表'] if int(p['玩家标识']) == local_id), None)
        if local_p is None:
            raise RuntimeError(f'在 kuaizhao 玩家列表里找不到本地玩家 {local_id}')

        self._update_round_tracker(snap['游戏状态'])

        if opponent_p is None:
            away_p, opp_src = self.pick_opponent(snap['玩家列表'], local_id, opponent_id, history, snap['游戏状态'])
        else:
            away_p, opp_src = opponent_p, 'passed_in'
        if away_p is None:
            raise RuntimeError('未找到有效对手（请检查 opponent_id 或场上存活玩家）')

        home_b = self._board_units(local_p, field_only=True)
        away_b = self._board_units(away_p, field_only=True)
        if not home_b:
            raise RuntimeError('本地玩家场上没有可识别的棋子（确认棋子已在场上而非备战席）')
        if not away_b:
            raise RuntimeError('对手场上没有可识别的棋子')

        home_units_arr = [[u['id'], u['star'], u['r'], u['c'], u['items']] for u in home_b]
        away_units_arr = [[u['id'], u['star'], u['r'], u['c'], u['items']] for u in away_b]

        st, rd = self._infer_stage_round(local_p)
        timer = self.read_round_timer(max_age=0.5)
        if timer['stage'] is not None:
            st = timer['stage']
        if timer['round'] is not None:
            rd = timer['round']
        if stage is not None:
            st = int(stage)
        if round_num is not None:
            rd = int(round_num)

        # 海克斯：本地从 haikesi 读；纯经济自动忽略，战斗类必传
        h_augs = self._player_augments(owned_aug_raw, extra=home_augments, skip_econ=True)
        a_augs = self._player_augments(away_augments or [], skip_econ=True)

        # 符咒：过滤到引擎 TFTCharmData 白名单
        h_chars = [self.normalize_charm(x) for x in (home_charms or [])]
        a_chars = [self.normalize_charm(x) for x in (away_charms or [])]
        h_chars = [x for x in h_chars if x]
        a_chars = [x for x in a_chars if x]

        req = {
            'home': home_units_arr,
            'away': away_units_arr,
            'home_level': int(local_p.get('等级', len(home_b))),
            'away_level': int(away_p.get('等级', len(away_b))),
            'home_hp': float(local_p.get('血量', 100.0)),
            'away_hp': float(away_p.get('血量', 100.0)),
            'home_gold': float(local_p.get('金币', 50)),
            'away_gold': float(away_p.get('金币', 50)),
            'stage': st,
            'round': rd,
            'mode': mode,
            'seconds': float(seconds),
            'stay_weight': float(stay_weight),
            'home_augments': h_augs,
            'away_augments': a_augs,
            'home_charms': h_chars,
            'away_charms': a_chars,
        }

        meta = {
            'local_id': local_id,
            'field_grid': local['场上Grid'],
            'bench_grid': local['备战Grid'],
            'bench_avail': snap.get('备战可用', [0] * 9),
            'local_player': local_p,
            'away_player': away_p,
            'opp_source': opp_src,
            'home_b': home_b,
            'away_b': away_b,
            'game_state_phase': snap['游戏状态'],
            'round_seq_observed': self._round_seq,
            'unmapped_home_names': [u['名称'] for u in local_p.get('棋子', [])
                                    if u.get('在场上') and not self.normalize_unit(u.get('名称', ''))],
        }
        return req, meta

    def normalize_charm(self, name):
        s = str(name or '').strip()
        if s in self._charms:
            return s
        for c in self._charms:
            if s and s in c:
                return c
        return None

    # ---------------- 回合时长追踪（用于「最后一秒」） ----------------

    def _update_round_tracker(self, phase):
        now = time.monotonic()
        lp = self._last_phase
        is_plan = phase in PLANNING_PHASES
        was_plan = lp in PLANNING_PHASES
        if is_plan and not was_plan:
            # 进入新备战阶段
            self._round_started_at = now
            self._round_seq += 1
        elif not is_plan and was_plan and lp is not None:
            # 离开备战 -> 记录本回合备战实际时长（过滤异常短样本 < 5s 和异常长样本 > 70s）
            if self._round_started_at is not None:
                dur = now - self._round_started_at
                if 5.0 <= dur <= 75.0:
                    self._prev_planned_length.append(dur)
                    self._prev_planned_length = self._prev_planned_length[-6:]
            self._round_started_at = None
        self._last_phase = phase

    def estimated_planning_duration(self):
        if self._prev_planned_length:
            vals = sorted(self._prev_planned_length)
            # 去掉最小最大值后取平均（3 个以上样本时）
            if len(vals) >= 3:
                vals = vals[1:-1]
            return max(8.0, min(65.0, statistics.mean(vals)))
        return float(self.default_planning_seconds)

    # ---------------- 执行换位（按 Actor 地址，防同名棋子混淆） ----------------

    def build_moves_from_positions(self, meta, positions, prioritize_core=True):
        """把 positions（与 req['home'] 一一对应的 [[r,c]...]）转成按地址的 Server_MoveActor 调用列表。"""
        home_b = meta['home_b']
        field_grid = meta['field_grid']
        if not field_grid:
            raise RuntimeError('场上Grid 为空')
        # 当前场上占用: {(r,c): addr}
        occ = {(u['r'], u['c']): u['addr'] for u in home_b if u['addr']}
        pos_of = {u['addr']: (u['r'], u['c']) for u in home_b if u['addr']}
        # 目标：addr -> (r,c)
        target_of = {}
        for i, u in enumerate(home_b):
            r, c = int(positions[i][0]), int(positions[i][1])
            target_of[u['addr']] = (r, c)

        all_targets = set(target_of.values())
        if len(all_targets) != len(target_of):
            raise ValueError('目标站位存在格子冲突')

        # 主C/主坦优先顺序：按装备数排序（装备多的先挪到好位置）
        item_count = {u['addr']: len(u['items']) for u in home_b}

        calls = []
        def do_move(addr, dst, label):
            r, c = dst
            slot = r * 7 + c
            calls.append({'fn': 'Server_MoveActor', 'args': (int(addr), int(field_grid), int(slot)),
                          'label': label, 'addr': addr, 'dst': dst, 'is_field': True})

        # 1) 把不在目标阵容或挡在目标格上的当前非目标占用者挪到非目标空格
        #    注意：home_b 只是“参与求解的棋子”，场上若有未纳入求解的棋子（例如非本羁绊挂件）也从 meta['local_player']['棋子'] 取全量
        all_field = []
        for u in meta['local_player'].get('棋子', []):
            if u.get('在场上') and 0 <= int(u.get('行', -1)) < 4 and 0 <= int(u.get('列', -1)) < 7:
                all_field.append(u)
        full_occ = {(int(u['行']), int(u['列'])): u['地址'] for u in all_field}
        full_pos = {u['地址']: (int(u['行']), int(u['列'])) for u in all_field}

        # 空闲格：不在 full_occ 且不在 all_targets
        def free_spots(exclude_targets=True):
            return [(r, c) for r in range(4) for c in range(7)
                    if (r, c) not in full_occ and (not exclude_targets or (r, c) not in all_targets)]

        # 先清掉挡路且不属于目标位置的棋子
        for pos in sorted(list(full_occ.keys())):
            addr = full_occ.get(pos)
            if not addr:
                continue
            # 该棋子已经在自己的目标位置 -> 不动
            if addr in target_of and target_of[addr] == pos:
                continue
            # 它的目标位置被别人占了没关系（后面按顺序移动），只有「不在目标格集合里的棋子又站在目标格上」才需要先腾开
            if addr not in target_of and pos in all_targets:
                fs = free_spots(True)
                if fs:
                    dst = fs[0]
                    do_move(addr, dst, f'腾位 地址{hex(addr)} {pos}->{dst}')
                    del full_occ[pos]
                    full_occ[dst] = addr
                    full_pos[addr] = dst

        # 2) 把已在场上的目标棋子按「交换循环」移动：若目标格被另一个待移动目标棋子占用，先移占用者
        pending = {addr: dst for addr, dst in target_of.items() if full_pos.get(addr) != dst}
        # 排序：有装备的核心先动；目标格当前为空的先动（减少腾挪链）
        def prio(item_kv):
            addr, dst = item_kv
            occu = full_occ.get(dst)
            is_blocked_by_mover = 1 if (occu and occu in pending) else 0
            return (is_blocked_by_mover, -item_count.get(addr, 0))
        guard = 0
        while pending and guard < 64:
            guard += 1
            progressed = False
            order = sorted(pending.items(), key=prio)
            for addr, dst in order:
                if addr not in pending:
                    continue
                holder = full_occ.get(dst)
                if holder is None or holder == addr:
                    do_move(addr, dst, f'落位 地址{hex(addr)} -> {dst}')
                    cur = full_pos.get(addr)
                    if cur in full_occ and full_occ[cur] == addr:
                        del full_occ[cur]
                    full_occ[dst] = addr
                    full_pos[addr] = dst
                    del pending[addr]
                    progressed = True
            if not progressed and pending:
                # 剩余都是环（A->B, B->A）：把第一个的目标格上的占用者先挪到非目标空格
                first_addr, first_dst = next(iter(pending.items()))
                fs = free_spots(True)
                if not fs:
                    # 找一个「非目标格」上的空格哪怕在目标集合外也找不到时，放到第一个移动棋子的原格（即将腾空）
                    break
                dst_free = fs[0]
                holder = full_occ.get(first_dst)
                if holder and holder != first_addr:
                    do_move(holder, dst_free, f'破环腾位 地址{hex(holder)} {first_dst}->{dst_free}')
                    cur = full_pos.get(holder)
                    if cur in full_occ and full_occ[cur] == holder:
                        del full_occ[cur]
                    full_occ[dst_free] = holder
                    full_pos[holder] = dst_free

        if prioritize_core:
            # 排序：优先移动「自身位置发生变化的带装备棋子」，使前几毫秒就保住核心
            core_moves = [c for c in calls if '落位' in c['label']]
            other_moves = [c for c in calls if '落位' not in c['label']]
            # 把腾位/破环保持在相对原位置之前即可（保持原有调用顺序的拓扑约束：直接按原顺序，但把优先级标签输出）
        return calls

    def execute_moves(self, calls, timeout_per_call=0.6, verify=True):
        """通过 diaocall 下发 Server_MoveActor。返回执行报告。"""
        results = []
        ok_cnt = 0
        for c in calls:
            try:
                r = self.client.call(c['fn'], c['args'], timeout=timeout_per_call)
            except Exception as e:
                r = {'结果': -998, '说明': str(e)}
            code = r.get('结果', -999)
            if code == 1:
                ok_cnt += 1
            results.append({'label': c['label'], 'code': code, 'desc': r.get('说明')})
        report = {'planned': len(calls), 'ok': ok_cnt, 'results': results}
        if verify:
            time.sleep(0.12)
            try:
                local, snap, _, _ = self.read_raw()
                if local and snap:
                    lp = next((p for p in snap['玩家列表'] if int(p['玩家标识']) == local['玩家id']), None)
                    if lp:
                        report['after_board'] = [
                            {'名称': u['名称'], '行': u['行'], '列': u['列'], '星级': u['星级']}
                            for u in lp['棋子'] if u.get('在场上')
                        ]
            except Exception:
                pass
        return report

    # ---------------- 单次求解与自动执行 ----------------

    def solve_once(self, opponent_id=None, mode='hp', seconds=8.0, stay_weight=0.35, ver_stay_weight=1.0,
                  apply=False, dry_run=False, verify=True, warm_start_positions=None,
                  away_augments=None, home_augments=None, home_charms=None, away_charms=None,
                  stage=None, round_num=None, opponent_p=None, seed=None):
        self.ensure_solver()
        req, meta = self.build_request(
            opponent_id=opponent_id, mode=mode, seconds=seconds, stay_weight=stay_weight,
            away_augments=away_augments, home_augments=home_augments,
            home_charms=home_charms, away_charms=away_charms,
            stage=stage, round_num=round_num, opponent_p=opponent_p,
        )
        req['ver_stay_weight'] = float(ver_stay_weight)
        if warm_start_positions:
            req['warm_start_positions'] = warm_start_positions
        if seed is not None:
            req['seed'] = seed

        t0 = time.monotonic()
        resp = self.solver.search(req, extra_timeout=4.0)
        wall_ms = (time.monotonic() - t0) * 1000

        if not resp.get('ok'):
            raise RuntimeError(f'求解失败: {resp.get("error", resp)}')

        pos = resp['positions']  # 与 home_b 顺序对应
        target_summary = []
        for i, u in enumerate(meta['home_b']):
            r, c = int(pos[i][0]), int(pos[i][1])
            moved = (r != u['r'] or c != u['c'])
            target_summary.append({
                '名称': u['id'], '中文名': self.name_map['da_to_cn'].get(u['id'], u['id']),
                '原位置': [u['r'], u['c']], '目标位置': [r, c], '移动': moved,
                '星级': u['star'], '装备': u['items'], '地址': u['addr'],
            })

        # 实际比对：如果当前棋盘与求解前 meta 已经不一致（玩家手点换位），检查是否需重算由 AutoLoop 判断
        calls = self.build_moves_from_positions(meta, pos)
        exec_report = None
        if apply and calls and not dry_run:
            # 按剩余时间限制单次调用超时
            exec_report = self.execute_moves(calls, timeout_per_call=0.6, verify=verify)
        elif apply and not calls:
            exec_report = {'planned': 0, 'ok': 0, 'note': '当前站位即最佳，无需移动'}

        out = dict(resp)
        out.update({
            'solver_wall_ms': round(wall_ms, 1),
            'opponent_id': int(meta['away_player']['玩家标识']),
            'opponent_source': meta['opp_source'],
            'opponent_name': meta['away_player'].get('名称'),
            'my_hp': meta['local_player'].get('血量'),
            'away_hp': meta['away_player'].get('血量'),
            'stage': req['stage'],
            'round': req['round'],
            'phase': meta['game_state_phase'],
            'home_augments_used': req['home_augments'],
            'away_augments_used': req['away_augments'],
            'unmapped_home_names': meta['unmapped_home_names'],
            'moves_detail': target_summary,
            'move_calls': [{'label': c['label'], 'slot': c['args'][2]} for c in calls],
            'move_count': len(calls),
            'exec_report': exec_report,
            'applied': bool(apply and not dry_run and bool(calls)),
        })
        self._last_result = out
        return out

    # ---------------- 后台「最后一秒自动站位」 ----------------

    def start_auto(self, mode='hp', apply=True, lead_seconds=1.0,
                   explore_seconds=6.0, mid_seconds=4.0, final_budget=2.2,
                   stay_weight_mid=0.35, stay_weight_final=0.85,
                   default_planning_seconds=30.0, auto_survive_hp=25.0,
                   on_event=None, opponent_selector=None):
        """启动后台自动站位线程。

        参数:
          mode: 'hp' | 'win' | 'survive' | 'auto'(残血<=auto_survive_hp自动survive, 否则hp)
          apply: True=实际下发 Server_MoveActor；False=只计算并回调 on_event（预演/测试）
          lead_seconds: 希望提前多少秒完成落子（默认 1.0 秒，防对手临场反制）
          final_budget: 最后精算预算秒数（默认 2.2s，足够精算最优候选集）
          opponent_selector: 可选回调 fn(players, local_id, history) -> opponent_id；不传则用默认对手策略
        """
        if self._auto_loop is not None and self._auto_loop.is_alive():
            self._log('AutoLoop 已在运行')
            return self._auto_loop

        loop = AutoPositionLoop(
            self, mode=mode, apply=apply, lead_seconds=lead_seconds,
            explore_seconds=explore_seconds, mid_seconds=mid_seconds, final_budget=final_budget,
            stay_weight_mid=stay_weight_mid, stay_weight_final=stay_weight_final,
            default_planning_seconds=default_planning_seconds, auto_survive_hp=auto_survive_hp,
            on_event=on_event, opponent_selector=opponent_selector,
        )
        loop.start()
        self._auto_loop = loop
        return loop

    def stop_auto(self):
        if self._auto_loop is not None:
            self._auto_loop.stop()
            self._auto_loop = None


class AutoPositionLoop:
    """每回合滚动预搜索 + 最后一秒针对最新对手棋盘精算落子。"""

    def __init__(self, g: GwenBilateral, mode='hp', apply=True, lead_seconds=1.0,
                 explore_seconds=6.0, mid_seconds=4.0, final_budget=2.2,
                 stay_weight_mid=0.35, stay_weight_final=0.85,
                 default_planning_seconds=30.0, auto_survive_hp=25.0,
                 on_event=None, opponent_selector=None):
        self.g = g
        self.mode = mode
        self.apply = apply
        self.lead_seconds = lead_seconds
        self.explore_seconds = explore_seconds
        self.mid_seconds = mid_seconds
        self.final_budget = final_budget
        self.stay_weight_mid = stay_weight_mid
        self.stay_weight_final = stay_weight_final
        self.g.default_planning_seconds = default_planning_seconds
        self.auto_survive_hp = auto_survive_hp
        self.on_event = on_event
        self.opponent_selector = opponent_selector

        self._stop = threading.Event()
        self.thread = None
        self.best_warm = None      # 上一轮/本轮最优位置（用于接力 warm_start）
        self.applied_this_round = False
        self.current_round_seq = 0

    def start(self):
        self.g._log('启动「最后一秒自动站位」守护线程...')
        self.thread = threading.Thread(target=self._run, name='gwen_auto_pos', daemon=True)
        self.thread.start()

    def stop(self):
        self._stop.set()
        if self.thread and self.thread.is_alive():
            self.thread.join(timeout=4.0)

    def is_alive(self):
        return self.thread is not None and self.thread.is_alive()

    def _emit(self, kind, **payload):
        d = {'event': kind, 'time': time.strftime('%H:%M:%S'), **payload}
        if kind in ('applied', 'round_start', 'error'):
            self.g._log(f"[{kind}] {json.dumps({k: v for k, v in payload.items() if k != 'result'}, ensure_ascii=False, default=str)[:500]}")
        if self.on_event:
            try:
                self.on_event(d)
            except Exception:
                pass

    def _run(self):
        self.g.ensure_solver()
        opp_fixed = None
        while not self._stop.is_set():
            try:
                local, snap, owned_aug_raw, history = self.g.read_raw()
                phase = snap['游戏状态'] if snap else -1
                self.g._update_round_tracker(phase)

                if not local or not snap or not local.get('场上Grid') or phase not in PLANNING_PHASES:
                    self.best_warm = None
                    self.applied_this_round = False
                    time.sleep(0.25)
                    continue

                local_id = local['玩家id']
                local_p = next((p for p in snap['玩家列表'] if int(p['玩家标识']) == local_id), None)
                if not local_p:
                    time.sleep(0.3)
                    continue

                # 对手选择（支持外部指定固定对手或自定义选择函数）
                opp_p = None
                if opp_fixed is not None:
                    opp_p = next((p for p in snap['玩家列表'] if int(p['玩家标识']) == int(opp_fixed)), None)
                if opp_p is None and self.opponent_selector:
                    oid = self.opponent_selector(snap['玩家列表'], local_id, history)
                    if oid is not None:
                        opp_fixed = oid
                        opp_p = next((p for p in snap['玩家列表'] if int(p['玩家标识']) == int(oid)), None)
                if opp_p is None:
                    opp_p, _ = self.g.pick_opponent(snap['玩家列表'], local_id, None, history, phase)
                if opp_p is None:
                    time.sleep(0.3)
                    continue

                if self.current_round_seq != self.g._round_seq:
                    self.current_round_seq = self.g._round_seq
                    self.applied_this_round = False
                    self._emit('round_start', round_seq=self.current_round_seq, phase=phase,
                               opp_id=int(opp_p['玩家标识']))

                started = self.g._round_started_at or time.monotonic()
                elapsed_plan = time.monotonic() - started
                dur_est = self.g.estimated_planning_duration()
                remain_est = dur_est - elapsed_plan
                timer_exact = self.g.read_round_timer(max_age=0.1)
                exact_rem = timer_exact.get('remaining')
                if exact_rem is not None and timer_exact.get('planning') is not False:
                    remain_est = exact_rem
                    is_exact_timer = True
                else:
                    is_exact_timer = False

                # Phase 6 (PlanningCeremony) 或 Phase 7 (PlanningDeparture) 说明备战马上结束！
                # 实测 phase7 之后约 1.8~2.0 秒就进入战斗（phase8），是「最后两秒」最可靠的锚点
                ceremony_imminent = phase in (6, 7)

                # 当前模式选择
                my_hp = float(local_p.get('血量', 100.0))
                use_mode = self.mode
                if use_mode == 'auto':
                    use_mode = 'survive' if my_hp <= self.auto_survive_hp else 'hp'

                # 触发「最后一秒」精算的条件（本回合仅一次）：
                #   1) 估算剩余 <= lead_seconds + final_budget + 0.45（让精算结束时刻落在回合结束前约 lead_seconds）
                #   2) 或者进入 PlanningCeremony/Departure (phase=6/7)（可靠锚点：phase7 之后约 2 秒就开战）
                if is_exact_timer:
                    # 精确剩余时间：在剩余 (精算预算 + 落子时间 + lead) 秒时触发，让落子恰好在最后 lead 秒完成
                    budget_eff = min(self.final_budget, max(0.8, remain_est - self.lead_seconds - 0.4))
                    trigger_threshold = budget_eff + self.lead_seconds + 0.45
                else:
                    trigger_threshold = self.lead_seconds + self.final_budget + 0.45
                trigger_normal = remain_est <= trigger_threshold
                trigger_ceremony = ceremony_imminent and not is_exact_timer

                if self.applied_this_round:
                    # 已经落完子：最后阶段不再动，等进入战斗
                    time.sleep(0.15)
                    continue

                if trigger_normal or trigger_ceremony:
                    t_fin0 = time.monotonic()
                    if trigger_ceremony and not trigger_normal:
                        # phase 7 (PlanningDeparture) 之后约 1.8~2.0 秒就开战：预算收紧到 0.8 秒，给下发换位留时间
                        budget = min(0.8 if phase == 7 else 1.2, self.final_budget)
                        stay_w = 0.85
                    else:
                        # 精算时间预算：控制在距回合结束 lead_seconds 时完成
                        avail = max(0.8, remain_est - self.lead_seconds - 0.25)
                        budget = min(self.final_budget, avail)
                        if budget < 0.6:
                            budget = max(0.5, remain_est * 0.45)
                        stay_w = self.stay_weight_final

                    try:
                        res = self.g.solve_once(
                            opponent_p=opp_p, mode=use_mode, seconds=budget, stay_weight=stay_w,
                            apply=False,  # 先拿到结果再按紧急程度下发
                            warm_start_positions=self.best_warm,
                        )
                    except Exception as e:
                        self._emit('error', msg=f'最终精算异常: {e}')
                        self.applied_this_round = True
                        time.sleep(0.5)
                        continue

                    self.best_warm = res.get('positions')
                    self.applied_this_round = True

                    # 若预算耗尽已接近战斗且当前站位已是当前最优或者来不及发完指令：只挑最有价值的移动
                    # 生成移动调用并按「核心落位优先」下发
                    # 重新读取最新棋盘，防止预搜索期间玩家手动拖动了棋子导致旧坐标错配：
                    # 以 Actor 地址为键把最新场上位置填进对应的推荐目标位置。
                    local_now, snap_now, _, _ = self.g.read_raw()
                    # 用精算返回后的最新相位判断是否还来得及落子（此前用的是精算前的旧 phase）
                    phase_now = (snap_now or {}).get('游戏状态', phase)
                    lp_now = next((p for p in (snap_now or {}).get('玩家列表', []) if int(p['玩家标识']) == local_id), local_p)
                    latest_by_addr = {u.get('地址'): u for u in lp_now.get('棋子', []) if u.get('在场上')}
                    res_pos = res.get('positions', [])
                    aligned_home_b = []
                    pos_now = []
                    for i, x in enumerate(res['moves_detail']):
                        u_now = latest_by_addr.get(x['地址'])
                        if u_now is not None and self.g.normalize_unit(u_now.get('名称', '')) and i < len(res_pos):
                            r0, c0 = int(u_now['行']), int(u_now['列'])
                            aligned_home_b.append({'id': x['名称'], 'star': x['星级'], 'r': r0, 'c': c0,
                                                   'items': x['装备'], 'addr': x['地址']})
                            pos_now.append(res_pos[i])
                    field_grid_now = struct.unpack_from('<Q', self.g.client.read_block('wanjiadata', 32) or b'\x00'*32, 8)[0]
                    meta_now = {'home_b': aligned_home_b, 'field_grid': field_grid_now, 'local_player': lp_now}
                    calls = self.g.build_moves_from_positions(meta_now, pos_now)

                    # 按紧急程度重排：优先把带装备多的棋子和关键前排移到目标位（避免复杂腾挪挡住核心）
                    # build_moves_from_positions 已把无需前置破环的移动排在前面
                    remaining_before_end = max(0.3, remain_est - (time.monotonic() - t_fin0))
                    per_timeout = 0.35 if remaining_before_end < 1.5 else 0.6

                    exec_rep = None
                    if self._stop.is_set():
                        # 用户在精算期间按 End 关闭了自动站位 -> 立即放弃本次落子
                        self._emit('aborted', reason='auto_stopped_by_user')
                        time.sleep(0.2)
                        continue
                    if self.apply and calls and phase_now in PLANNING_PHASES:
                        # 时间太紧时只发前 N 条（例如最多按 0.18s/条估算能发完的数量）
                        max_sendable = max(1, int(remaining_before_end / max(0.06, per_timeout * 0.35)))
                        if len(calls) > max_sendable:
                            calls = calls[:max_sendable]
                        exec_rep = self.g.execute_moves(calls, timeout_per_call=per_timeout, verify=False)

                    self._emit('applied', round_seq=self.current_round_seq, trigger='ceremony' if trigger_ceremony else 'timer',
                               predicted=res.get('predicted'), baseline=res.get('current_baseline'),
                               change=res.get('recommend_change'), moves=res['moves_detail'],
                               exec_report=exec_rep, budget=budget, budget_mode=use_mode,
                               opp_id=int(opp_p['玩家标识']), remain_est=round(remain_est, 2))
                    continue

                # 非冲刺期：滚动预搜索（后台预热 archive + 更新 best_warm）
                if remain_est > 14.0:
                    b = self.explore_seconds
                    sw = self.stay_weight_mid
                else:
                    b = self.mid_seconds
                    sw = min(0.55, self.stay_weight_mid + 0.1)
                # 关键：预搜索是阻塞的，不能让它吃掉「最后一秒」窗口（否则预搜索返回时只剩 ~1 秒 / 已开战，
                # 最终精算来不及——这是"经常来不及完成搜索"的主因）。保证预搜索结束后至少还剩
                # trigger_threshold + 0.35 秒；不够就把本次预搜索预算压短（最短 0.5 秒，下一轮循环重新判断）。
                if remain_est - b < trigger_threshold + 0.35:
                    b = max(0.5, remain_est - trigger_threshold - 0.35)
                # 估算剩余 ≤ 8 秒时轮询必须更密（单次预搜索 ≤ 0.6 秒）：
                # 这样即使估算偏大，也能在 phase 7 出现后的 1.8~2.0 秒窗口内看到它并立即触发最终精算。
                if remain_est <= 8.0:
                    b = min(b, 0.6)
                # 若中途玩家自己改了站位，warm_start 仍可作为参考种子，不强制依赖
                try:
                    res = self.g.solve_once(
                        opponent_p=opp_p, mode=use_mode, seconds=b, stay_weight=sw,
                        apply=False, warm_start_positions=self.best_warm,
                    )
                    self.best_warm = res.get('positions')
                    self._emit('preview', round_seq=self.current_round_seq, remain_est=round(remain_est, 1),
                               positions=res.get('positions'), predicted=res.get('predicted'),
                               recommend_change=res.get('recommend_change'), mode=use_mode)
                except Exception as e:
                    self._emit('error', msg=f'预搜索异常: {e}')
                    time.sleep(0.5)

            except Exception as e:
                self._emit('error', msg=f'AutoLoop 主循环异常: {e}')
                time.sleep(0.5)


# ---------------------------------------------------------------------------
# 离线/无对局时的自测与 Mock 支持
# ---------------------------------------------------------------------------

def demo_request():
    return {
        'home': [
            ['DA_Yasuo19', 2, 3, 2, ['DA_InfinityEdge']],
            ['DA_Jhin19', 2, 0, 5, ['DA_GuinsoosRageblade', 'DA_InfinityEdge']],
            ['DA_Sett19', 2, 3, 3, ['DA_WarmogsArmor']],
            ['DA_Ahri19', 2, 0, 2, ['DA_BlueBuff']],
        ],
        'away': [
            ['DA_Jhin19', 2, 0, 3, ['DA_InfinityEdge']],
            ['DA_AkaliKDA19', 2, 1, 0, ['DA_Quicksilver']],
            ['DA_Sett19', 2, 3, 2, ['DA_DragonsClaw']],
        ],
        'home_level': 6, 'away_level': 6, 'home_hp': 60, 'away_hp': 80,
        'stage': 4, 'round': 3, 'mode': 'hp', 'seconds': 6.0,
    }


def main():
    ap = argparse.ArgumentParser(description='TFT 站位双边博弈桥接')
    ap.add_argument('--once', action='store_true', help='搜索一次（默认不执行换位）')
    ap.add_argument('--auto', action='store_true', help='启动后台「每回合最后一秒自动站位」守护')
    ap.add_argument('--mode', default='hp', choices=['win', 'hp', 'survive', 'auto'])
    ap.add_argument('--seconds', type=float, default=8.0)
    ap.add_argument('--stay-weight', type=float, default=0.4)
    ap.add_argument('--opponent-id', type=int, default=None)
    ap.add_argument('--apply', action='store_true', help='实际通过引擎调用移动棋子')
    ap.add_argument('--lead', type=float, default=1.0, help='auto 模式提前多少秒完成落子（默认 1.0 秒）')
    ap.add_argument('--planning-seconds', type=float, default=30.0, help='未学习到回合时长前的默认备战秒数')
    ap.add_argument('--threads', type=int, default=4)
    ap.add_argument('--home-dir', default=None)
    ap.add_argument('--mock-test', action='store_true', help='用合成快照跑离线自测（不需要游戏）')
    args = ap.parse_args()

    if args.mock_test:
        from mock_selftest import run_mock_selftest
        ok = run_mock_selftest(home_dir=args.home_dir, threads=args.threads)
        sys.exit(0 if ok else 1)

    home_dir = args.home_dir or HOME_DIR
    g = GwenBilateral(home_dir=home_dir, threads=args.threads)
    try:
        if args.auto:
            g.wait_ready(timeout=90)
            def on_ev(ev):
                if ev['event'] in ('applied', 'round_start'):
                    print(json.dumps(ev, ensure_ascii=False, default=str), flush=True)
            g.start_auto(mode=args.mode, apply=args.apply, lead_seconds=args.lead,
                         default_planning_seconds=args.planning_seconds, on_event=on_ev)
            print('已启动最后一秒自动站位（Ctrl+C 停止）', flush=True)
            while True:
                time.sleep(1.0)
        else:
            g.wait_ready(timeout=90)
            res = g.solve_once(opponent_id=args.opponent_id, mode=args.mode, seconds=args.seconds,
                               stay_weight=args.stay_weight, apply=args.apply)
            print(json.dumps(res, ensure_ascii=False, indent=2))
    except KeyboardInterrupt:
        pass
    finally:
        g.close()


if __name__ == '__main__':
    main()
