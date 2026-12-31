# -*- coding: utf-8 -*-
"""共享内存通道（Windows ctypes 实现，可离线用纯 Python 模拟测试）。

支持两类块：
  - 快照块：kuaizhao（全部玩家棋子快照，201392 字节）、wanjiadata（本地玩家 Grid 指针，32 字节）
  - 通用调用块：diaocall（50 个 376 字节槽 = 18800 字节）

协议契约来自 TFT_Gwen 客户端明文 Python 模块 `f读共享内存数据.py` 与 `f通用调用.py`：
  - 互斥量名 = <块名>_Mutex
  - diaocall 单槽：
      0..63   函数名（最后写入非空 = "我填好了" 信号，DLL 取走后清空）
      64..319 参数块（按 UE 参数布局摆，含对齐填充）
      320..351 宿主对象名（可留空）
      352..359 4 个 ushort 指针参数偏移（未用的填 0xFFFF）
      360..363 结果码（1 = 已调用）
      364..367 实测参数字节
      368..371 实测参数个数
"""
import ctypes
import struct
import threading
import time

IS_WINDOWS = (ctypes.sizeof(ctypes.c_void_p) == 8 and __import__('sys').platform == 'win32')

SLOT_SIZE = 376
SLOT_COUNT = 50
BLOCK_SIZE = SLOT_SIZE * SLOT_COUNT  # 18800 = 0x4970
NAME_LEN = 64
PARAM_CAP = 256
PARAM_OFF = 64
PTR_OFF = 352
RESULT_OFF = 360
SIZEOFF_OFF = 364
COUNT_OFF = 368

RESULT_DESC = {
    0: '还没执行（DLL 没取走这条请求）',
    1: '已调用',
    -1: '命令子系统 / 名字表无效（初始化还没成功）',
    -2: '找不到这个函数（不在 TFTCommandSubsystem 上）',
    -3: '它不是 Native 函数，拒绝',
    -4: '它的参数块比参数区（256 字节）还大，拒绝',
    -5: '取不到 ProcessEvent / 调用地址',
}

# 引擎调用参数签名表（来自 f通用调用.函数参数表，偏移和大小均为 UE 布局）
SIGNATURES = {
    'Server_MoveActor': [('Actor', 'ObjectProperty', 0, 8), ('Grid', 'ObjectProperty', 8, 8), ('Slot', 'IntProperty', 16, 4)],
    'Server_ShopPurchase': [('Index', 'IntProperty', 0, 4)],
    'Server_ShopRoll': [],
    'Server_ShopSell': [('Item', 'ObjectProperty', 0, 8)],
    'Server_ShopLock': [('bInLocked', 'BoolProperty', 0, 1)],
    'Server_ShopExp': [],
    'Server_DragDrop': [('DraggedActor', 'ObjectProperty', 0, 8), ('DroppedActor', 'ObjectProperty', 8, 8)],
    'Server_FieldActor': [('Actor', 'ObjectProperty', 0, 8)],
    'Server_EquipItem': [('Item', 'ObjectProperty', 0, 8), ('Actor', 'ObjectProperty', 8, 8)],
}

# 已知共享内存块尺寸（已与 ccc 内 CreateFileMapping 参数核对一致）
BLOCK_SIZES = {
    'kuaizhao': 201392,     # 0x312b0
    'wanjiadata': 32,       # 0x20
    'shop': 640,            # 5 * 128
    'w2s': 6408,            # 数量(4+pad4) + 50*128
    'haikesi': 820,         # 0x334
    'peidui': 4,
    'duizhanjilu': 240,     # 60 * 4
    'diaocall': 18800,      # 0x4970
    'diaocall2': 73984,     # 0x12100
    'denglu': 1312,         # 0x520（旁路审计块，客户端不写）
}


# ---------- Windows 共享内存后端 ----------

class WinBackend:
    def __init__(self, verbose=False):
        if not IS_WINDOWS:
            raise RuntimeError('WinBackend 只能在 Windows 上运行（离线测试请用 MemBackend）')
        k32 = ctypes.windll.kernel32
        self.k32 = k32
        self.verbose = verbose
        k32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_wchar_p]
        k32.OpenFileMappingW.restype = ctypes.c_void_p
        k32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t]
        k32.MapViewOfFile.restype = ctypes.c_void_p
        k32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
        k32.CloseHandle.argtypes = [ctypes.c_void_p]
        k32.OpenMutexW.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_wchar_p]
        k32.OpenMutexW.restype = ctypes.c_void_p
        k32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        k32.ReleaseMutex.argtypes = [ctypes.c_void_p]

    def _map(self, name, size, write):
        access = 0x0002 if write else 0x0004  # FILE_MAP_WRITE / FILE_MAP_READ
        h = self.k32.OpenFileMappingW(access, False, name)
        if not h:
            return None, None, ctypes.get_last_error()
        p = self.k32.MapViewOfFile(h, access, 0, 0, size or 0)
        if not p:
            err = ctypes.get_last_error()
            self.k32.CloseHandle(h)
            return None, None, err
        return (p, size), h, 0

    def _unmap(self, mem, h):
        if mem and mem[0]:
            self.k32.UnmapViewOfFile(mem[0])
        if h:
            self.k32.CloseHandle(h)

    def _mutex_call(self, name, timeout_ms, fn):
        h = self.k32.OpenMutexW(0x100001, False, name + '_Mutex')  # MUTEX_MODIFY_STATE | SYNCHRONIZE
        locked = False
        try:
            if h:
                r = self.k32.WaitForSingleObject(h, timeout_ms)
                locked = (r in (0, 0x80))  # WAIT_OBJECT_0 / WAIT_ABANDONED
                if not locked:
                    return False
            fn()
            return True
        finally:
            if locked:
                self.k32.ReleaseMutex(h)
            if h:
                self.k32.CloseHandle(h)

    def read_block(self, name, size):
        info = BLOCK_SIZES.get(name, size)
        mem, h, err = self._map(name, size or info, False)
        if mem is None:
            self._last_err = err
            return None
        try:
            return ctypes.string_at(mem[0], mem[1])
        finally:
            self._unmap(mem, h)

    def write_locked(self, name, offset, data, timeout_ms=300):
        out = []

        def do():
            mem, h, err = self._map(name, BLOCK_SIZES.get(name, offset + len(data)), True)
            if mem is None:
                out.append(False)
                return
            try:
                ctypes.memmove(mem[0] + offset, data, len(data))
                out.append(True)
            finally:
                self._unmap(mem, h)

        ok = self._mutex_call(name, timeout_ms, do)
        return ok and bool(out and out[0])


# ---------- 内存模拟后端（离线测试/干跑） ----------

class MemBackend:
    """模拟共享内存块 + diaocall 消费者线程（用于离线单元测试协议正确性）。"""
    def __init__(self):
        self.blocks = {k: bytearray(v) for k, v in BLOCK_SIZES.items()}
        self.lock = threading.RLock()
        self.on_call = None  # 回调 (fn_name, params_bytes) -> result_code；默认返回 1

    def read_block(self, name, size):
        with self.lock:
            b = self.blocks.get(name)
            if b is None:
                return None
            return bytes(b[:size] if size else b)

    def write_locked(self, name, offset, data, timeout_ms=300):
        with self.lock:
            b = self.blocks.setdefault(name, bytearray(max(offset + len(data), BLOCK_SIZES.get(name, 0))))
            b[offset:offset + len(data)] = data
            return True


# ---------- 参数编码 ----------

def pack_params(fn_name, args):
    """按 UE 参数签名编码。返回 (参数区字节, 指针偏移列表, 是否查询)。"""
    query = False
    if fn_name.startswith('?'):
        query = True
        fn_name = fn_name[1:]
    if fn_name not in SIGNATURES:
        raise ValueError(f'未知函数签名：{fn_name}')
    spec = SIGNATURES[fn_name]
    if not isinstance(args, dict):
        if len(args) != len(spec):
            raise ValueError(f'{fn_name} 需要 {len(spec)} 个参数，给了 {len(args)} 个')
        args = {name: val for (name, *_), val in zip(spec, args)}
    buf = bytearray(PARAM_CAP)
    ptr_offs = []
    for name, typ, off, size in spec:
        if name not in args:
            raise ValueError(f'{fn_name} 缺少参数 {name}')
        val = args[name]
        pos = off
        if typ in ('ObjectProperty', 'ClassProperty'):
            ptr = int(val)
            struct.pack_into('<Q', buf, pos, ptr & 0xFFFFFFFFFFFFFFFF)
            ptr_offs.append(off)
        elif typ == 'IntProperty':
            struct.pack_into('<i', buf, pos, int(val))
        elif typ in ('BoolProperty', 'ByteProperty'):
            struct.pack_into('<B', buf, pos, int(val))
        elif typ == 'FloatProperty':
            struct.pack_into('<f', buf, pos, float(val))
        else:
            raise ValueError(f'{fn_name}.{name} 不支持的参数类型 {typ}')
    name_bytes = (('?' if query else '') + fn_name).encode('ascii')
    if len(name_bytes) > NAME_LEN - 1:
        raise ValueError(f'函数名过长：{name_bytes}')
    return bytes(buf), ptr_offs[:4], name_bytes


# ---------- 通道 ----------

class DiaocallClient:
    def __init__(self, backend=None, verbose=True):
        self.backend = backend if backend is not None else WinBackend()
        self.verbose = verbose
        self._lock = threading.Lock()
        self._rr = 0  # 轮转槽位，避免只盯槽 0 冲突

    def log(self, msg):
        if self.verbose:
            print(msg, flush=True)

    def read_block(self, name, size):
        return self.backend.read_block(name, size)

    def is_alive(self):
        """检查 diaocall 映射是否存在（DLL 在战斗状态已初始化共享内存）。"""
        data = self.read_block('diaocall', BLOCK_SIZE)
        return data is not None and len(data) >= BLOCK_SIZE

    def call(self, fn_name, args=(), timeout=3.0):
        """下发一次引擎调用并等结果码（1=已调用）。"""
        param_bytes, ptr_offs, name_bytes = pack_params(fn_name, args)
        is_query = name_bytes.startswith(b'?')

        with self._lock:
            # 先读整块找空闲槽
            data = self.read_block('diaocall', BLOCK_SIZE)
            if data is None or len(data) < BLOCK_SIZE:
                return {'结果': -999, '说明': 'diaocall 共享内存不存在（游戏不在对局，或 DLL 未注入）', '函数名': fn_name}
            free_slot = None
            for k in range(SLOT_COUNT):
                i = (self._rr + k) % SLOT_COUNT
                off = i * SLOT_SIZE
                slot_name = data[off:off + NAME_LEN].split(b'\x00', 1)[0]
                res = struct.unpack_from('<i', data, off + RESULT_OFF)[0]
                # 空闲判定：函数名为空且结果不为 0（或首次全零块：函数名为空即空闲，写前先清槽）
                if not slot_name and (res != 0 or True):
                    # 进一步排除：上一次调用还在等待中的是函数名非空的槽，所以函数名为空即可用
                    free_slot = i
                    break
            if free_slot is None:
                return {'结果': -998, '说明': '50 个 diaocall 槽都被占用（DLL 可能不在主线程消费）', '函数名': fn_name}
            self._rr = (free_slot + 1) % SLOT_COUNT
            base = free_slot * SLOT_SIZE

            # ① 先写参数前缀 364 字节（函数名 64 + 参数 256 + 宿主 32 + 指针偏移 8 + 结果 4），
            #    不动 364..371 的 DLL 实测长度字段（与原版 f通用调用._准备一条 完全一致）
            ptr_buf = bytearray(8)
            for i in range(4):
                struct.pack_into('<H', ptr_buf, i * 2, ptr_offs[i] if i < len(ptr_offs) else 0xFFFF)
            full_head = bytearray(364)
            full_head[64:320] = param_bytes          # offset 64..319 参数块
            # offset 320..351 宿主名留 0
            full_head[352:360] = ptr_buf             # offset 352..359 指针参数偏移
            struct.pack_into('<i', full_head, 360, 0)  # 结果=0

            if not self.backend.write_locked('diaocall', base, bytes(full_head)):
                return {'结果': -997, '说明': '抢不到 diaocall 锁（写参数失败）', '函数名': fn_name}
            # ② 最后单独写函数名
            nb = name_bytes.ljust(NAME_LEN, b'\x00')
            if not self.backend.write_locked('diaocall', base, nb):
                return {'结果': -996, '说明': '抢不到 diaocall 锁（写函数名失败）', '函数名': fn_name}

            # ③ 等 DLL 把函数名清空或结果非 0
            t0 = time.monotonic()
            while time.monotonic() - t0 < timeout:
                time.sleep(0.01)
                cur = self.read_block('diaocall', BLOCK_SIZE)
                if cur is None:
                    break
                off = base
                slot_name = cur[off:off + NAME_LEN].split(b'\x00', 1)[0]
                res = struct.unpack_from('<i', cur, off + RESULT_OFF)[0]
                measured_size = struct.unpack_from('<i', cur, off + SIZEOFF_OFF)[0]
                measured_cnt = struct.unpack_from('<i', cur, off + COUNT_OFF)[0]
                if slot_name == b'' and res != 0:
                    desc = RESULT_DESC.get(res, f'未知结果码 {res}')
                    return {
                        '结果': res, '说明': desc, '槽': free_slot, '函数名': fn_name,
                        '实测参数字节': measured_size, '实测参数个数': measured_cnt,
                    }
            return {'结果': -995, '说明': f'等待结果超时（{timeout}s，DLL 可能卡在某帧或没进 Present 回调）', '函数名': fn_name}

    def call_batch(self, items, timeout=3.0, stop_on_error=True):
        """顺序执行多条调用（自动站位要逐条移动，避免互相抢格）。"""
        out = []
        for fn, args in items:
            r = self.call(fn, args, timeout=timeout)
            out.append(r)
            if r.get('结果') != 1 and stop_on_error:
                break
        return out
