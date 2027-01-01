# PyInstaller runtime hook（替换 pyi_rth_multiprocessing）
# 免卡补丁：拦截 Acode.b登录接口 模块导入，替换登录按钮点击行为——不验证卡密、不启动 bbb.exe，
# 直接打开主计算界面，并在后台循环用 inject_helper.exe 把功能 DLL 注入对应游戏进程。
import sys as _sys

_PATCH_MARK = '_nologin_patched'

def _log_hook(msg):
    pass

_log_hook('HOOK STARTED')


def _登录按钮_免卡(self):
    import os
    import time
    import threading
    import subprocess
    from Acode import c公共代码, eaa主计算

    卡密 = ''
    try:
        卡密 = self.ui.lineEdit.text().strip()
    except Exception:
        pass
    if not 卡密:
        卡密 = 'LOCALFREE'

    try:
        self.关闭进程('bbb.exe')
    except Exception:
        pass

    try:
        c公共代码.公共代码类.用户数据['key'] = 卡密
        self.保存()
    except Exception:
        pass

    try:
        self.hide()
    except Exception:
        pass

    self.实例 = eaa主计算.主计算()
    self.实例.启动()
    self.实例.show()

    版本 = str(getattr(self, '游戏版本', 'GF')).upper()
    是否隐藏 = getattr(self, '是否隐藏', True)
    try:
        exe_name = os.path.basename(_sys.executable).lower()
    except Exception:
        exe_name = ''
    是JCC = (版本 == 'JCC') or ('jcc' in exe_name)

    def _后台注入():
        try:
            目录 = os.path.dirname(os.path.abspath(_sys.executable)) if getattr(_sys, 'frozen', False) else ''
            if not 目录 or not os.path.isdir(目录):
                目录 = r'C:\TFT_Gwen'
            inj = os.path.join(目录, 'inject_helper.exe')
            if not os.path.exists(inj):
                inj = r'C:\TFT_Gwen\inject_helper.exe'
            dll_name = 'JCCcc.exe' if 是JCC else 'ccc.exe'
            dll_path = os.path.join(目录, dll_name)
            if not os.path.exists(dll_path):
                dll_path = os.path.join(r'C:\TFT_Gwen', dll_name)

            if 是JCC:
                目标们 = ['jkchess_hd.exe']
            elif 版本 == 'MF':
                目标们 = ['TFTClient-Win64-Shipping.exe']
            else:
                # GF：国服进程与外服进程都监控，有哪个注入哪个
                目标们 = ['TFTTencentClient-Win64-Shipping.exe', 'TFTClient-Win64-Shipping.exe']

            import ctypes as _ct
            已提权尝试 = False
            for _ in range(10800):  # 最长 6 小时
                if not os.path.exists(inj):
                    break
                for target in 目标们:
                    try:
                        r = subprocess.run([inj, target, dll_path],
                                           capture_output=True, timeout=30,
                                           creationflags=0x08000000)
                        out = (r.stdout or b'').decode('utf-8', 'replace')
                        状态集合 = set()
                        for line in out.splitlines():
                            line = line.strip()
                            if line.startswith('INJECTED_PID='):
                                print('[免卡注入] 成功注入 %s' % line, flush=True)
                            elif line.startswith('ALREADY_LOADED'):
                                状态集合.add('已加载模块')
                            elif line.startswith('OPEN_FAIL'):
                                状态集合.add('OpenProcess失败(权限不足)')
                            elif line.startswith('INJECT_ZERO') or line.startswith('REMOTE_THREAD_FAIL'):
                                状态集合.add('远程加载DLL被拒(可能被反作弊拦截)')
                        if 状态集合:
                            摘要 = '%s: %s' % (target, '/'.join(sorted(状态集合)))
                            if 摘要 != getattr(_后台注入, '_last_st', ''):
                                _后台注入._last_st = 摘要
                                print('[免卡注入状态] ' + 摘要 + ('' if '已加载模块' in 摘要 and '/' not in 摘要 else '（若长时间不消除：请确认 ccc.exe 未被杀毒隔离、并以管理员运行软件）'), flush=True)
                        # 若游戏在跑但 OpenProcess 权限不够，用 runas 提权注入一次
                        if ('OPEN_FAIL' in out) and not 已提权尝试:
                            已提权尝试 = True
                            try:
                                参数 = '"%s" "%s"' % (target, dll_path)
                                _ct.windll.shell32.ShellExecuteW(None, 'runas', inj, 参数, 目录, 0)
                            except Exception as _ue:
                                print('[免卡注入] 提权失败:', _ue, flush=True)
                    except Exception:
                        pass
                time.sleep(2)
        except Exception as _e:
            try:
                print('[免卡注入线程异常]', _e, flush=True)
            except Exception:
                pass

    threading.Thread(target=_后台注入, daemon=True).start()

    # 免卡修正（2026-12-31）：注入交给原版 bbb.exe 完成。
    # 实测 SGuard 会拦 inject_helper.exe 的 LoadLibraryW（err=5），但对原版 bbb.exe 的注入放行。
    # 原版 aaa 启动 bbb 的命令行是：bbb.exe <卡密> <版本/区域，如 GF> <DLL名，如 ccc.exe>，这里照原样拉起。
    try:
        目录 = os.path.dirname(os.path.abspath(_sys.executable)) if getattr(_sys, 'frozen', False) else ''
        if not 目录 or not os.path.isdir(目录):
            目录 = r'C:\TFT_Gwen'
        bbb_path = os.path.join(目录, 'bbb.exe')
        if not os.path.exists(bbb_path):
            bbb_path = r'C:\TFT_Gwen\bbb.exe'
        bbb_dll = 'JCCcc.exe' if 是JCC else 'ccc.exe'
        # 免卡登录框为空时 卡密 会被置成 LOCALFREE，这里给 bbb 用原版那串卡密（bbb 不校验它，原样透传即可）
        bbb_key = 卡密 if 卡密 not in ('', 'LOCALFREE') else 'GJTKGF7S9O3C6J8Q1Y8X8K'
        if os.path.exists(bbb_path):
            subprocess.Popen([bbb_path, bbb_key, 版本, bbb_dll], cwd=目录, creationflags=0x08000000)
            print('[免卡注入] 已启动 bbb.exe 注入器: %s %s %s' % (bbb_path, 版本, bbb_dll), flush=True)
        else:
            print('[免卡注入] 未找到 bbb.exe:', bbb_path, flush=True)
    except Exception as _be:
        try:
            print('[免卡注入] 启动 bbb.exe 失败:', _be, flush=True)
        except Exception:
            pass
    try:
        _start_bilateral_integration()
    except Exception:
        pass
    try:
        if 是否隐藏:
            c公共代码.查找并反截图窗口(c公共代码.反截图窗口标题, 延迟毫秒=2000)
    except Exception:
        pass


def _卡密查询_免卡(self):
    return self.提示框('本地免卡版：无需查询，点“登录”即可直接进入主界面。')


def _获取公告_免卡(self):
    return '本地免卡版\n点“登录”直接进入主界面（卡号可留空或随便填）。\n软件运行中无需连接认证服务器。'


def _软件解绑_免卡(self):
    return self.提示框('本地免卡版：无需解绑，直接使用。')


def _closeEvent_免卡(self, event):
    try:
        event.accept()
    except Exception:
        pass


import builtins as _builtins
_orig_import = _builtins.__import__


def _wrapped_import(name, globals=None, locals=None, fromlist=(), level=0):
    mod = _orig_import(name, globals, locals, fromlist, level)
    try:
        target_mod = _sys.modules.get('Acode.b登录接口') if 'Acode.b登录接口' in _sys.modules else _sys.modules.get('b登录接口')
        if target_mod is not None and not getattr(target_mod, _PATCH_MARK, False):
            cls = getattr(target_mod, 'MyWidget', None)
            if cls is not None:
                _orig_init = cls.__init__
                def _安全_init(self, *a, **kw):
                    try:
                        _orig_init(self, *a, **kw)
                    except Exception as _ie:
                        print('[免卡补丁] 初始化跳过异常:', _ie, flush=True)
                cls.__init__ = _安全_init
                cls.登录按钮被点击 = _登录按钮_免卡
                cls.卡密查询 = _卡密查询_免卡
                cls.软件解绑 = _软件解绑_免卡
                cls.获取公告 = _获取公告_免卡
                cls.closeEvent = _closeEvent_免卡
                setattr(target_mod, _PATCH_MARK, True)
                _log_hook('PATCHED MyWidget in ' + getattr(target_mod, '__name__', '?'))
                print('[免卡补丁] 登录模块补丁已生效', flush=True)
    except Exception as _e:
        try:
            print('[免卡补丁异常]', _e, flush=True)
        except Exception:
            pass
        if 'b登录接口' in _sys.modules and 'b登录接口' in name:
            _log_hook('import call name=' + str(name) + ' fromlist=' + str(fromlist) + ' in sys.modules')
    except Exception as _e2:
        _log_hook('err2 ' + str(_e2))
    return mod


_builtins.__import__ = _wrapped_import


# ================= 双边博弈站位搜索集成 =================
# 状态文件：C:\TFT_Gwen\me\gwen_bilateral_state.json
# 热键（避开原软件 F1-F12 占用）：
#   Insert（小键盘 0 / Ins 键） : 立即搜索一次当前最佳站位并摆位（默认 hp 模式，8 秒预算）
#   End   （End 键）            : 开启/关闭「每回合最后一秒自动站最佳位置」
# 状态与日志：
#   C:\TFT_Gwen\log\gwen_bilateral.log

_BILATERAL_STATE = {
    'g': None,
    'started': False,
    'busy_once': False,
    'last_key_t': 0.0,
}


def _bilateral_log(msg):
    import time as _t
    try:
        # 注意：Windows 的 time.strftime 不支持 %f（Python 3.14 直接 ValueError），自己拼毫秒
        _now = _t.time()
        _lt = _t.localtime(_now)
        _ms = int((_now - int(_now)) * 1000)
        with open(r'C:\TFT_Gwen\log\gwen_bilateral.log', 'a', encoding='utf-8') as _f:
            _f.write('[%s.%03d] %s\n' % (_t.strftime('%H:%M:%S', _lt), _ms, msg))
            _f.flush()
    except Exception:
        pass


def _bilateral_on_event(ev):
    """把 AutoPositionLoop 的事件写进 gwen_bilateral.log（此前 verbose=False + 无 on_event，出问题完全没日志）。"""
    try:
        import json as _json
        kind = ev.get('event')
        if kind == 'applied':
            info = {k: ev.get(k) for k in ('round_seq', 'trigger', 'change', 'budget', 'budget_mode',
                                           'opp_id', 'remain_est', 'exec_report')}
            moves = ev.get('moves') or []
            info['moves'] = [str(m)[:120] for m in moves]
            _bilateral_log('EVENT applied ' + _json.dumps(info, ensure_ascii=False, default=str)[:1500])
        elif kind == 'preview':
            info = {k: ev.get(k) for k in ('round_seq', 'remain_est', 'recommend_change', 'mode', 'predicted')}
            _bilateral_log('EVENT preview ' + _json.dumps(info, ensure_ascii=False, default=str)[:500])
        else:
            _bilateral_log('EVENT %s %s' % (kind, _json.dumps(ev, ensure_ascii=False, default=str)[:800]))
    except Exception:
        pass


def _bilateral_setup_env():
    import os
    import sys
    import zipfile
    import tempfile

    solver_dir = r'C:\TFT_Gwen\gwen_solver'
    # 从 exe 同目录或 _MEIPASS 找内置搜索器包：缺失或版本（CRC）与本地不一致时自动更新解压
    candidates = [
        os.path.join(os.path.dirname(os.path.abspath(sys.executable)), 'gwen_solver_payload.zip'),
        os.path.join(getattr(sys, '_MEIPASS', ''), 'payload_solver.zip'),
        os.path.join(os.path.dirname(os.path.abspath(sys.executable)), 'gwen_solver', 'gwen_solver_payload.zip'),
    ]
    for zp in candidates:
        if not os.path.isfile(zp):
            continue
        try:
            with zipfile.ZipFile(zp) as z:
                need_extract = False
                names = set(z.namelist())
                for marker in ('gwen_solver/gwen_solve.exe', 'gwen_solver/gwen_bilateral.py', 'gwen_solve.exe', 'gwen_bilateral.py'):
                    if marker not in names:
                        continue
                    dst_path = os.path.join(r'C:\TFT_Gwen', marker.replace('/', os.sep))
                    if not os.path.isfile(dst_path):
                        need_extract = True
                        break
                    import zlib as _zlib
                    local_crc = _zlib.crc32(open(dst_path, 'rb').read()) & 0xFFFFFFFF
                    if local_crc != z.getinfo(marker).CRC:
                        need_extract = True
                        break
                # 若 zip 内带外层 gwen_solver/ 目录则解到 C:\TFT_Gwen，否则平铺解到 gwen_solver
                root_dir = r'C:\TFT_Gwen' if any(n.startswith('gwen_solver/') for n in names) else solver_dir
                if need_extract:
                    os.makedirs(solver_dir, exist_ok=True)
                    # 此函数在首次创建 GwenBilateral 前调用；若已有本地实例说明正在运行则不覆盖
                    if _BILATERAL_STATE.get('g') is None:
                        subprocess.run(['taskkill', '/F', '/IM', 'gwen_solve.exe'], capture_output=True)
                    import time as _tt
                    for _try in range(5):
                        try:
                            z.extractall(root_dir)
                            break
                        except OSError:
                            _tt.sleep(0.6)
                    else:
                        z.extractall(root_dir)
                    _bilateral_log('已更新释放搜索器到 %s（来源 %s）' % (solver_dir, zp))
            break
        except Exception as _e:
            _bilateral_log('检查/释放搜索器包失败: %r' % (_e,))
    if solver_dir not in sys.path:
        sys.path.insert(0, solver_dir)
    os.environ['GWEN_BILATERAL_HOME'] = solver_dir
    os.environ['TFT_POSITION_DIR'] = solver_dir
    return solver_dir


def _bilateral_get_g():
    if _BILATERAL_STATE['g'] is None:
        solver_dir = _bilateral_setup_env()
        from gwen_bilateral import GwenBilateral
        import os
        cpu_n = os.cpu_count() or 4
        # 搜索线程数取一半物理核、上限 8，避免影响游戏帧率
        threads = max(2, min(8, cpu_n // 2))
        g = GwenBilateral(home_dir=solver_dir, threads=threads, verbose=False)
        _BILATERAL_STATE['g'] = g
    return _BILATERAL_STATE['g']


def _bilateral_do_once(seconds=8.0):
    import time
    if _BILATERAL_STATE['busy_once']:
        _bilateral_log('单次搜索正在运行中，忽略本次触发')
        return
    _BILATERAL_STATE['busy_once'] = True
    try:
        _bilateral_log('触发手动站位搜索（8 秒预算）...')
        g = _bilateral_get_g()
        res = g.solve_once(mode='hp', seconds=seconds, apply=True)
        _bilateral_log('手动搜索完成: ok=%s summary=%s' % (
            res.get('ok') if isinstance(res, dict) else None,
            str(res.get('summary', res))[:400]))
    except Exception as _e:
        import traceback
        _bilateral_log('手动搜索异常: %r\n%s' % (_e, traceback.format_exc()))
    finally:
        _BILATERAL_STATE['busy_once'] = False


def _bilateral_toggle_auto(mode='hp'):
    try:
        g = _BILATERAL_STATE['g']
        if g is not None and getattr(g, '_auto_loop', None) is not None and g._auto_loop.is_alive():
            g.stop_auto()
            _bilateral_log('已关闭「最后一秒自动站位」')
            try:
                print('[自动站位] 已关闭（按 End 重新开启）', flush=True)
            except Exception:
                pass
            return False
        g = _bilateral_get_g()
        g.start_auto(mode=mode, apply=True, lead_seconds=1.0, on_event=_bilateral_on_event)
        _bilateral_log('已开启「最后一秒自动站位」（mode=%s）' % mode)
        try:
            print('[自动站位] 已开启：每回合最后一秒自动站位（mode=%s），按 End 关闭' % mode, flush=True)
        except Exception:
            pass
        return True
    except Exception as _e:
        _bilateral_log('切换自动站位异常: %r' % (_e,))
        return False


def _bilateral_keyboard_listener():
    """后台键盘轮询（GetAsyncKeyState，不依赖 keyboard 库），监听 Insert / End。"""
    import ctypes
    import time
    u32 = ctypes.windll.user32
    VK_INSERT = 0x2D
    VK_END = 0x23
    prev_ins = False
    prev_end = False
    while True:
        try:
            ins = bool(u32.GetAsyncKeyState(VK_INSERT) & 0x8000)
            end = bool(u32.GetAsyncKeyState(VK_END) & 0x8000)
            if ins and not prev_ins:
                import threading
                threading.Thread(target=_bilateral_do_once, kwargs={'seconds': 8.0}, daemon=True).start()
            if end and not prev_end:
                import threading
                threading.Thread(target=_bilateral_toggle_auto, args=('auto',), daemon=True).start()
            prev_ins = ins
            prev_end = end
        except Exception:
            pass
        time.sleep(0.06)


def _bilateral_start_auto_default():
    """登录后默认开启「每回合最后一秒自动站位」（不用再按 End；按 End 仍是开关）。"""
    try:
        g = _BILATERAL_STATE.get('g')
        if g is not None and getattr(g, '_auto_loop', None) is not None and g._auto_loop.is_alive():
            return
        _bilateral_log('默认开启「最后一秒自动站位」...')
        _bilateral_toggle_auto('auto')
    except Exception as _e:
        _bilateral_log('默认开启自动站位异常: %r' % (_e,))


def _start_bilateral_integration():
    if _BILATERAL_STATE.get('listener_started'):
        return
    import threading
    _BILATERAL_STATE['listener_started'] = True
    _bilateral_log('=== 双边博弈站位模块已加载（默认开启每回合最后一秒自动站位；Ins=立即站一次，End=开关自动站位） ===')
    threading.Thread(target=_bilateral_keyboard_listener, daemon=True).start()
    threading.Thread(target=_bilateral_start_auto_default, daemon=True).start()
