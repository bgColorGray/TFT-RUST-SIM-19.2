# -*- coding: utf-8 -*-
# 离线全量免卡版启动器：所有组件已内置在 exe 尾部，零网络下载。
import os
import sys
import io
import json
import time
import shutil
import hashlib
import zipfile
import struct
import subprocess

for _s in (sys.stdout, sys.stderr):
    try:
        _s.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

目标目录 = r'C:\TFT_Gwen'
状态文件 = os.path.join(目标目录, 'installed.json')
BUNDLE_MAGIC = b'NCFULLPKG000001\n'
尾部长度 = 8


def log(msg):
    try:
        os.makedirs(os.path.join(目标目录, 'log'), exist_ok=True)
        with open(os.path.join(目标目录, 'log', 'nocard_launcher.log'), 'a', encoding='utf-8') as f:
            f.write(time.strftime('[%Y-%m-%d %H:%M:%S] ') + str(msg) + '\n')
    except Exception:
        pass
    try:
        if sys.stdout is not None and sys.stdout.buffer is not None:
            sys.stdout.buffer.write((str(msg) + '\n').encode('utf-8', 'replace'))
            sys.stdout.buffer.flush()
    except Exception:
        pass


def meipass_dir():
    return getattr(sys, '_MEIPASS', os.path.dirname(os.path.abspath(sys.executable)))


def 读取内置包偏移():
    exe = sys.executable
    tail_len = 8 + len(BUNDLE_MAGIC)
    with open(exe, 'rb') as f:
        f.seek(0, os.SEEK_END)
        size = f.tell()
        f.seek(-tail_len, os.SEEK_END)
        blk = f.read(tail_len)
        if len(blk) != tail_len or blk[8:] != BUNDLE_MAGIC:
            return None
        ln = struct.unpack('<Q', blk[:8])[0]
        start = size - tail_len - ln
        if start < 0 or ln <= 0:
            return None
        return start, ln


def 内置解压(key):
    info = 读取内置包偏移()
    if info is None:
        raise RuntimeError('未找到内置离线数据包（文件可能被截断或损坏）')
    start, ln = info
    with open(sys.executable, 'rb') as f:
        f.seek(start)
        data = f.read(ln)
    pos = 0
    while pos < len(data):
        klen = struct.unpack_from('<I', data, pos)[0]
        pos += 4
        key_bytes = data[pos:pos + klen]
        pos += klen
        k = key_bytes.decode('utf-8')
        zlen = struct.unpack_from('<Q', data, pos)[0]
        pos += 8
        zbytes = data[pos:pos + zlen]
        pos += zlen
        if k == key:
            return io.BytesIO(zbytes)
    return None


def 内置写免卡文件(key, 相对路径):
    bio = 内置解压('__patched__')
    if bio is None:
        raise RuntimeError('缺少内置免卡程序包')
    with zipfile.ZipFile(bio) as z:
        raw = z.read(相对路径)
    target = os.path.join(目标目录, key)
    if os.path.basename(key) in ('aaa.exe', 'JCC.exe', 'ddd.exe'):
        subprocess.run(['taskkill', '/F', '/IM', os.path.basename(key)], capture_output=True)
    tmp = target + '.nc_tmp'
    with open(tmp, 'wb') as f:
        f.write(raw)
    for _ in range(10):
        try:
            os.replace(tmp, target)
            break
        except OSError:
            time.sleep(0.5)
    log('已写入内置免卡文件 %s (%d 字节)' % (target, len(raw)))


def 写installed防覆盖(manifest_like):
    try:
        状态 = {}
        if os.path.isfile(状态文件):
            try:
                状态 = json.load(open(状态文件, 'r', encoding='utf-8'))
            except Exception:
                pass
        状态.update(manifest_like)
        with open(状态文件, 'w', encoding='utf-8') as f:
            json.dump(状态, f, ensure_ascii=False, indent=1)
    except Exception:
        pass


# 内置组件的当前版本号（安装记录写入 installed.json 后，即便以后运行原版更新器也不会把免卡 aaa/JCC 当过期覆盖）
版本表 = {
    'aaa': '2026-12-25 07:23:09',
    'aaa_1': '2026-12-20 02:35:00',
    'bbb': '2026-12-19 04:41:36',
    'ccc': '2026-12-20 12:19:27',
    'ddd': '2026-12-16 22:40:49',
    '_internal': '2026-12-05 15:50:35',
    'zr': '2026-12-16 17:58:29',
    'resource': '2026-12-10 16:37:25',
    'me': '2026-12-11 00:35:31',
}


def 已安装核心组件():
    return (os.path.isfile(os.path.join(目标目录, 'ccc.exe'))
            and os.path.isfile(os.path.join(目标目录, '_internal', 'api-ms-win-core-console-l1-1-0.dll'))
            and os.path.isfile(os.path.join(目标目录, 'ddd.exe'))
            and os.path.isfile(os.path.join(目标目录, 'resource', 'picture', 'A_gou.png')))


def 从内置安装组件():
    os.makedirs(目标目录, exist_ok=True)
    状态 = {}
    if os.path.isfile(状态文件):
        try:
            状态 = json.load(open(状态文件, 'r', encoding='utf-8'))
        except Exception:
            状态 = {}

    for key in ['aaa', 'aaa_1', 'bbb', 'ccc', 'ddd', '_internal', 'zr', 'resource']:
        ver = 版本表.get(key, '')
        rec = 状态.get(key, {})
        # 检查关键文件是否已在（避免每次都全量解压 _internal 50MB）
        # 简单策略：若目录里对应 zip 解压标记文件不存在则解压；这里统一按核心文件存在判断，只对缺失或版本不对的组件解压
        if rec.get('版本') == ver and 已安装核心组件():
            continue
        log('从本地内置包安装组件: %s' % key)
        bio = 内置解压(key)
        if bio is None:
            log('内置包缺少 %s' % key)
            continue
        with zipfile.ZipFile(bio) as z:
            z.extractall(目标目录)
        状态[key] = {'版本': ver}
        log('组件 %s 就绪' % key)

    # me 配置：只在缺少配置文件时解压（不覆盖用户设置）
    me目录 = os.path.join(目标目录, 'me')
    os.makedirs(me目录, exist_ok=True)
    if not os.path.isfile(os.path.join(me目录, 'user.json')):
        log('初始化 me 配置目录')
        bio = 内置解压('me')
        if bio is not None:
            with zipfile.ZipFile(bio) as z:
                z.extractall(me目录)

    # 记录当前版本（防止官方更新器把免卡 aaa/JCC 判定为旧版覆盖）
    状态.update({k: {'版本': v} for k, v in 版本表.items()})
    with open(状态文件, 'w', encoding='utf-8') as f:
        json.dump(状态, f, ensure_ascii=False, indent=1)


def main():
    t0 = time.time()
    log('=== TFT_Gwen 离线全量免卡版启动 ===')
    需安装 = not 已安装核心组件()
    # 即便已安装核心组件，也要把免卡 aaa/JCC 写好（每次启动覆盖回补丁版，防止被替换）
    if 需安装:
        log('首次运行：正在本地释放全部组件（无需联网，约 10 秒）...')
        从内置安装组件()
    else:
        # 核心在但配置文件可能缺（如之前空目录+半装），补齐缺失项
        从内置安装组件()
        log('组件已就绪，无需重新解压')

    # 免卡文件直接放在 PyInstaller 资源里，从 _MEIPASS 拷入
    mp = meipass_dir()
    资源映射 = {
        'payload_aaa.exe': 'aaa.exe',
        'payload_JCC.exe': 'JCC.exe',
        'payload_inject.exe': 'inject_helper.exe',
    }
    for res, dst in 资源映射.items():
        src = os.path.join(mp, res)
        if not os.path.isfile(src):
            raise RuntimeError('内嵌资源缺失: ' + src)
        target = os.path.join(目标目录, dst)
        subprocess.run(['taskkill', '/F', '/IM', dst], capture_output=True)
        tmp_t = target + '.nc_new'
        shutil.copyfile(src, tmp_t)
        for _ in range(15):
            try:
                os.replace(tmp_t, target)
                break
            except OSError:
                time.sleep(0.5)
        log('已写入免卡文件 %s (%d 字节)' % (target, os.path.getsize(target)))

    # 释放双边博弈站位搜索器到 C:\TFT_Gwen\gwen_solver
    solver_zip = os.path.join(mp, 'payload_solver.zip')
    if os.path.isfile(solver_zip):
        try:
            solver_dir = os.path.join(目标目录, 'gwen_solver')
            solver_exe = os.path.join(solver_dir, 'gwen_solve.exe')
            solver_py = os.path.join(solver_dir, 'gwen_bilateral.py')
            # 若文件已存在则直接覆盖更新（先关掉可能残留的 gwen_solve.exe 防止文件锁导致旧版残留）
            import zipfile as _zf
            subprocess.run(['taskkill', '/F', '/IM', 'gwen_solve.exe'], capture_output=True)
            with _zf.ZipFile(solver_zip) as z:
                for _try in range(5):
                    try:
                        z.extractall(目标目录)
                        break
                    except OSError:
                        time.sleep(0.6)
                else:
                    z.extractall(目标目录)
            log('已释放双边博弈站位搜索器到 %s' % solver_dir)
        except Exception as _se:
            log('释放搜索器失败（不影响其他功能）: %s' % _se)

    ddd路径 = os.path.join(目标目录, 'ddd.exe')
    if not os.path.isfile(ddd路径):
        ddd路径 = os.path.join(目标目录, 'aaa.exe')
    log('释放完成（耗时 %.1f 秒），启动 %s' % (time.time() - t0, ddd路径))
    subprocess.Popen([ddd路径, 'S19'], cwd=目标目录, creationflags=0x00000010)
    time.sleep(2)
    # 检查游戏功能 DLL 是否被 Windows Defender 自动隔离（原版官方提示也要求关闭杀软）
    ccc_path = os.path.join(目标目录, 'ccc.exe')
    if not os.path.isfile(ccc_path):
        log('警告：ccc.exe 刚释放就消失，判断为杀毒软件（Windows Defender）自动隔离')
        try:
            import ctypes
            ctypes.windll.user32.MessageBoxW(
                None,
                '检测到 Windows Defender（杀毒软件）自动删除了核心功能文件 ccc.exe！\n\n'
                '这正是原软件提示“没效果请先关闭杀毒”的原因。\n'
                '请在 Windows 安全中心 → 病毒和威胁防护 → 管理设置：\n'
                '1. 临时关闭“实时保护”；或\n'
                '2. 在“排除项”中添加文件夹 C:\\TFT_Gwen（推荐，不影响整体防护）。\n\n'
                '添加排除项后，重新运行一次本程序即可恢复完整功能。',
                'TFT_Gwen 免卡版 - 请添加杀毒排除项', 0x30)
        except Exception:
            pass


if __name__ == '__main__':
    try:
        main()
    except Exception:
        import traceback
        tb = traceback.format_exc()
        log('启动失败异常:\n' + tb)
        try:
            import ctypes
            ctypes.windll.user32.MessageBoxW(None, '启动失败：\n\n' + tb[-1200:], 'TFT_Gwen 离线免卡版', 0x10)
        except Exception:
            pass
        raise
