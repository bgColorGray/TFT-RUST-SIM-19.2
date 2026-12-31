# -*- coding: utf-8 -*-
"""把 ccc.exe（实为 DLL）用 LoadLibraryW 注入目标游戏进程。

使用 use_last_error=True 获取准确 Win32 错误码；内置权限/位数诊断。
"""
import ctypes
import os
import struct
import sys

DEFAULT_PROCESS_NAMES = (
    'TFTTencentClient-Win64-Shipping.exe',
    'TFTClient-Win64-Shipping.exe',
)

TH32CS_SNAPMODULE = 0x00000008
TH32CS_SNAPPROCESS = 0x00000002
PROCESS_CREATE_THREAD = 0x0002
PROCESS_QUERY_INFORMATION = 0x0400
PROCESS_VM_OPERATION = 0x0008
PROCESS_VM_WRITE = 0x0020
PROCESS_VM_READ = 0x0010

# 常见腾讯反作弊进程关键字
AC_KEYWORDS = ('sguard', 'ace-', 'tenprotect', 'tp3', 'tprotect', 'vgk', 'vgc', 'anticheat')


def _kernel32():
    # 关键：use_last_error=True 才能让 ctypes.get_last_error() 读到真实错误码
    k32 = ctypes.WinDLL('kernel32', use_last_error=True)
    k32.CreateToolhelp32Snapshot.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
    k32.CreateToolhelp32Snapshot.restype = ctypes.c_void_p
    k32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
    k32.OpenProcess.restype = ctypes.c_void_p
    k32.VirtualAllocEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint32, ctypes.c_uint32]
    k32.VirtualAllocEx.restype = ctypes.c_void_p
    k32.VirtualFreeEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint32]
    k32.VirtualFreeEx.restype = ctypes.c_int
    k32.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    k32.ReadProcessMemory.restype = ctypes.c_int
    k32.WriteProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    k32.WriteProcessMemory.restype = ctypes.c_int
    k32.CreateRemoteThread.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(ctypes.c_uint32)]
    k32.CreateRemoteThread.restype = ctypes.c_void_p
    k32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    k32.WaitForSingleObject.restype = ctypes.c_uint32
    k32.GetExitCodeThread.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
    k32.GetExitCodeThread.restype = ctypes.c_int
    k32.CloseHandle.argtypes = [ctypes.c_void_p]
    k32.CloseHandle.restype = ctypes.c_int
    k32.GetModuleHandleW.argtypes = [ctypes.c_wchar_p]
    k32.GetModuleHandleW.restype = ctypes.c_void_p
    k32.GetProcAddress.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    k32.GetProcAddress.restype = ctypes.c_void_p
    k32.Process32FirstW.restype = ctypes.c_int
    k32.Process32NextW.restype = ctypes.c_int
    k32.Module32FirstW.restype = ctypes.c_int
    k32.Module32NextW.restype = ctypes.c_int
    if hasattr(k32, 'IsWow64Process'):
        k32.IsWow64Process.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_int)]
        k32.IsWow64Process.restype = ctypes.c_int
    return k32


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [
        ('dwSize', ctypes.c_uint32), ('cntUsage', ctypes.c_uint32), ('th32ProcessID', ctypes.c_uint32),
        ('th32DefaultHeapID', ctypes.POINTER(ctypes.c_ulong)), ('th32ModuleID', ctypes.c_uint32),
        ('cntThreads', ctypes.c_uint32), ('th32ParentProcessID', ctypes.c_uint32),
        ('pcPriClassBase', ctypes.c_long), ('dwFlags', ctypes.c_uint32),
        ('szExeFile', ctypes.c_wchar * 260),
    ]


def list_all_processes():
    k32 = _kernel32()
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    out = []
    if snap in (None, ctypes.c_void_p(-1).value):
        return out
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(pe)
        ok = k32.Process32FirstW(ctypes.c_void_p(snap), ctypes.byref(pe))
        while ok:
            out.append((int(pe.th32ProcessID), pe.szExeFile))
            pe = PROCESSENTRY32W()
            pe.dwSize = ctypes.sizeof(pe)
            ok = k32.Process32NextW(ctypes.c_void_p(snap), ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)
    return out


def find_process_pids(names):
    out = []
    allp = list_all_processes()
    for want in names:
        for pid, exe in allp:
            if exe.lower() == want.lower() and (pid, exe) not in out:
                out.append((pid, exe))
    return out


def detect_anticheat():
    found = []
    for pid, exe in list_all_processes():
        low = exe.lower()
        if any(k in low for k in AC_KEYWORDS):
            found.append(f'{exe}(pid={pid})')
    return found


def err_code():
    return ctypes.get_last_error()


def diagnose_access(pid):
    """只读诊断：测试各种权限组合的 OpenProcess 和只读内存访问，定位 VirtualAllocEx 失败根因。"""
    k32 = _kernel32()
    lines = [f'诊断目标 PID={pid}']
    lines.append(f'本机 Python: {struct.calcsize("P") * 8} 位 ({sys.version.split()[0]})')
    try:
        lines.append(f'当前是否管理员: {bool(ctypes.windll.shell32.IsUserAnAdmin())}')
    except Exception:
        pass
    ac = detect_anticheat()
    lines.append(f'检测到的反作弊相关进程: {ac if ac else "未从进程列表发现（可能驱动运行无独立进程）"}')

    combos = [
        ('最小查询 0x1000 (QUERY_LIMITED)', 0x1000),
        ('查询+读内存 0x1410', PROCESS_QUERY_INFORMATION | PROCESS_VM_READ),
        ('注入所需最小集 0x043A (THREAD|QUERY|VM_OP|VM_W|VM_R)', 0x043A),
        ('PROCESS_ALL_ACCESS 0x1F0FFF', 0x1F0FFF),
    ]
    for label, acc in combos:
        ctypes.set_last_error(0)
        h = k32.OpenProcess(acc, False, pid)
        err = err_code()
        if not h:
            lines.append(f'  OpenProcess [{label}] -> 失败 err={err}')
            continue
        # 尝试读 16 字节（如果有读权限）和 VirtualAllocEx 测试（仅对 0x043A 和 ALL_ACCESS 试一次 RW 分配再立刻释放）
        extra = ''
        buf = (ctypes.c_ubyte * 8)()
        nread = ctypes.c_size_t(0)
        ctypes.set_last_error(0)
        r = k32.ReadProcessMemory(h, ctypes.c_void_p(0x10000), buf, 8, ctypes.byref(nread))
        err_r = err_code()
        extra += f' | 测试读内存={"OK" if r else f"fail({err_r})"}'
        if acc & PROCESS_VM_OPERATION:
            ctypes.set_last_error(0)
            mem = k32.VirtualAllocEx(h, None, 64, 0x3000, 0x04)
            err_v = err_code()
            extra += f' | 测试VirtualAllocEx(RW)={("OK@"+hex(mem)) if mem else f"失败 err={err_v}"}'
            if mem:
                k32.VirtualFreeEx(h, mem, 0, 0x8000)
        lines.append(f'  OpenProcess [{label}] -> 句柄有效{extra}')
        k32.CloseHandle(h)
    return '\n'.join(lines)


def inject_dll(pid, dll_path, wait_sec=20):
    """返回 (ok, hmodule, message)，并在失败时附带自动诊断。"""
    if sys.platform != 'win32':
        raise RuntimeError('注入只能在 Windows 上执行')
    dll_path = os.path.abspath(dll_path)
    if not os.path.isfile(dll_path):
        return False, 0, f'DLL 文件不存在：{dll_path}'

    k32 = _kernel32()
    access = (PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION |
              PROCESS_VM_WRITE | PROCESS_VM_READ)
    ctypes.set_last_error(0)
    hproc = k32.OpenProcess(access, False, pid)
    if not hproc:
        err = err_code()
        hint = '（权限不足：请用管理员权限运行；若已是管理员，说明游戏反作弊拦截了进程句柄访问）' if err == 5 else ''
        return False, 0, f'OpenProcess({pid}) 失败 err={err}{hint}'

    mem = None
    th = None
    try:
        path_w = dll_path.encode('utf-16-le') + b'\x00\x00'
        ctypes.set_last_error(0)
        mem = k32.VirtualAllocEx(hproc, None, len(path_w), 0x1000 | 0x2000, 0x04)
        err1 = err_code()
        if not mem:
            # 再试 PAGE_EXECUTE_READWRITE
            ctypes.set_last_error(0)
            mem = k32.VirtualAllocEx(hproc, None, len(path_w), 0x1000 | 0x2000, 0x40)
            err2 = err_code()
        if not mem:
            diag = diagnose_access(pid)
            return False, 0, f'VirtualAllocEx 失败 err(RW)={err1} err(RWX)={err2}\n{diag}'

        written = ctypes.c_size_t(0)
        ctypes.set_last_error(0)
        ok = k32.WriteProcessMemory(hproc, mem, path_w, len(path_w), ctypes.byref(written))
        if not ok or written.value != len(path_w):
            return False, 0, f'WriteProcessMemory 失败 err={err_code()}'

        k32h = k32.GetModuleHandleW('kernel32.dll')
        loadlib = k32.GetProcAddress(k32h, b'LoadLibraryW')
        tid = ctypes.c_uint32(0)
        ctypes.set_last_error(0)
        th = k32.CreateRemoteThread(hproc, None, 0, ctypes.c_void_p(loadlib), mem, 0, ctypes.byref(tid))
        if not th:
            return False, 0, f'CreateRemoteThread 失败 err={err_code()}'
        w = k32.WaitForSingleObject(th, int(wait_sec * 1000))
        if w != 0:
            return False, 0, f'等待远程线程超时或异常 wait={w}（游戏主线程未运行或反作弊拦截）'
        code = ctypes.c_uint32(0)
        k32.GetExitCodeThread(th, ctypes.byref(code))
        hmod = code.value
        if hmod == 0:
            return False, 0, 'LoadLibraryW 返回 0（DLL 入口初始化失败或反作弊拦截加载）'
        return True, hmod, f'LoadLibraryW 成功，模块基址 0x{hmod:X}'
    finally:
        if mem:
            k32.VirtualFreeEx(hproc, mem, 0, 0x8000)
        if th:
            k32.CloseHandle(th)
        k32.CloseHandle(hproc)


def inject_into_game(dll_path, process_names=DEFAULT_PROCESS_NAMES, verbose=True):
    if not os.path.isfile(dll_path):
        raise FileNotFoundError(dll_path)
    pids = find_process_pids(process_names)
    if not pids:
        return False, f'没找到目标进程（{", ".join(process_names)}）—— 请先启动 TFT 客户端并进入对局'
    logs = []
    for pid, name in pids:
        ok, hmod, msg = inject_dll(pid, dll_path)
        logs.append(f'PID {pid} ({name}): {msg}')
        if verbose:
            print(logs[-1], flush=True)
    return True, logs
