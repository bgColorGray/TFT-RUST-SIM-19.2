# 免卡版主启动器入口（替换 TFT_Gwen.py 入口代码）
import os
import sys
import json
import time
import shutil
import subprocess
import tempfile
import urllib.request

for _s in (sys.stdout, sys.stderr):
    try:
        _s.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

目标目录 = r'C:\TFT_Gwen'
状态文件 = os.path.join(目标目录, 'installed.json')
manifest_url = 'https://tft14.oss-cn-beijing.aliyuncs.com/TFT/manifest.json'
资源映射 = {
    'payload_aaa.exe': 'aaa.exe',
    'payload_JCC.exe': 'JCC.exe',
    'payload_inject.exe': 'inject_helper.exe',
}


def log(msg):
    try:
        os.makedirs(os.path.join(目标目录, 'log'), exist_ok=True)
        with open(os.path.join(目标目录, 'log', 'nocard_launcher.log'), 'a', encoding='utf-8') as f:
            f.write(time.strftime('[%Y-%m-%d %H:%M:%S] ') + str(msg) + '\n')
    except Exception:
        pass
    try:
        if sys.stdout is not None:
            sys.stdout.buffer.write((str(msg) + '\n').encode('utf-8', 'replace'))
            sys.stdout.buffer.flush()
    except Exception:
        try:
            print(str(msg).encode('ascii', 'replace').decode('ascii'), flush=True)
        except Exception:
            pass


def meipass_dir():
    return getattr(sys, '_MEIPASS', os.path.dirname(os.path.abspath(sys.executable)))


def 已安装核心组件():
    return (os.path.isfile(os.path.join(目标目录, 'ccc.exe'))
            and os.path.isfile(os.path.join(目标目录, '_internal', 'api-ms-win-core-console-l1-1-0.dll'))
            and os.path.isfile(os.path.join(目标目录, 'ddd.exe')))


def 首次安装更新():
    # 复用原版更新逻辑：从 _internal 的 Python 环境或临时运行一次原版下载器不可行（入口已替换）。
    # 这里直接实现组件下载解压（与 manifest 格式兼容）。
    os.makedirs(目标目录, exist_ok=True)
    log('首次运行，拉取组件清单...')
    with urllib.request.urlopen(manifest_url, timeout=20) as r:
        manifest = json.loads(r.read().decode('utf-8'))
    状态 = {}
    if os.path.isfile(状态文件):
        try:
            状态 = json.load(open(状态文件, 'r', encoding='utf-8'))
        except Exception:
            状态 = {}
    for 项 in manifest.get('组件', []):
        key = 项['键']
        if key in ('download', 'me'):
            continue
        ver = 项['版本']
        rec = 状态.get(key, {})
        必存 = 项.get('必存在') or []
        缺文件 = any(not os.path.isfile(os.path.join(目标目录, f)) for f in 必存)
        if rec.get('版本') == ver and not 缺文件:
            log(f'{key} 已是最新，跳过')
            continue
        import hashlib
        链接们 = 项['下载链接']
        # OSS 链接排前面（61.164 自建 CDN 偶有较慢情况），两者互为备份
        链接们 = sorted(链接们, key=lambda u: 0 if u.startswith('https://') else 1)
        zip路径 = os.path.join(tempfile.gettempdir(), f'tft_nc_{key}.zip')
        ok = False
        期望sha = (项.get('sha256') or '').lower()
        for url in 链接们:
            try:
                log(f'下载 {key} ({项["大小"]//1048576} MB)... {url}')
                with urllib.request.urlopen(url, timeout=300) as resp, open(zip路径, 'wb') as out:
                    shutil.copyfileobj(resp, out)
                if 期望sha:
                    h = hashlib.sha256()
                    with open(zip路径, 'rb') as f:
                        for chunk in iter(lambda: f.read(1024 * 1024), b''):
                            h.update(chunk)
                    if h.hexdigest().lower() != 期望sha:
                        log(f'{key} sha256 不符，尝试下一镜像')
                        continue
                ok = True
                break
            except Exception as e:
                log(f'下载失败 {url}: {e}')
        if not ok:
            raise RuntimeError(f'{key} 所有下载地址均失败，请检查网络后重试')
        import zipfile
        with zipfile.ZipFile(zip路径) as z:
            z.extractall(目标目录)
        try:
            os.remove(zip路径)
        except Exception:
            pass
        状态[key] = {'版本': ver}
        with open(状态文件, 'w', encoding='utf-8') as f:
            json.dump(状态, f, ensure_ascii=False, indent=1)
        log(f'{key} 安装完成')
    # 初始化 me 目录
    me目录 = os.path.join(目标目录, 'me')
    os.makedirs(me目录, exist_ok=True)
    try:
        req = urllib.request.urlopen('http://61.164.243.106:18158/f/me', timeout=30)
        data = req.read()
        mp = os.path.join(tempfile.gettempdir(), 'tft_nc_me.zip')
        open(mp, 'wb').write(data)
        import zipfile
        with zipfile.ZipFile(mp) as z:
            z.extractall(me目录)
        os.remove(mp)
    except Exception as e:
        log(f'me 配置下载跳过: {e}')


def 写入补丁文件():
    os.makedirs(目标目录, exist_ok=True)
    mp = meipass_dir()
    for res, dst in 资源映射.items():
        src = os.path.join(mp, res)
        if not os.path.isfile(src):
            log(f'警告：找不到内嵌资源 {src}')
            continue
        target = os.path.join(目标目录, dst)
        # 若目标被占用则先结束旧进程
        stem = os.path.splitext(dst)[0]
        if dst in ('aaa.exe', 'JCC.exe'):
            subprocess.run(['taskkill', '/F', '/IM', dst], capture_output=True)
        tmp_target = target + '.nc_new'
        shutil.copyfile(src, tmp_target)
        for _ in range(10):
            try:
                os.replace(tmp_target, target)
                break
            except OSError:
                time.sleep(0.5)
        log(f'已写入免卡文件: {target} ({os.path.getsize(target)} 字节)')


def 写installed防覆盖():
    # 读取 manifest 当前版本写入 installed.json，这样以后若再运行原版更新器也不会把免卡 aaa/JCC 判为过期而重下
    try:
        with urllib.request.urlopen(manifest_url, timeout=15) as r:
            manifest = json.loads(r.read().decode('utf-8'))
        状态 = {}
        if os.path.isfile(状态文件):
            try:
                状态 = json.load(open(状态文件, 'r', encoding='utf-8'))
            except Exception:
                pass
        for 项 in manifest.get('组件', []):
            if 项['键'] == 'download':
                continue
            状态[项['键']] = {'版本': 项['版本']}
        with open(状态文件, 'w', encoding='utf-8') as f:
            json.dump(状态, f, ensure_ascii=False, indent=1)
    except Exception as e:
        log(f'更新 installed.json 跳过（不影响使用）: {e}')


def main():
    log('=== TFT_Gwen 免卡版启动 ===')
    if not 已安装核心组件():
        首次安装更新()
    写入补丁文件()
    写installed防覆盖()

    # 启动面板 ddd.exe（与原更新器行为一致）
    ddd路径 = os.path.join(目标目录, 'ddd.exe')
    if not os.path.isfile(ddd路径):
        ddd路径 = os.path.join(目标目录, 'aaa.exe')
    log(f'启动 {ddd路径}')
    subprocess.Popen([ddd路径, 'S19'], cwd=目标目录, creationflags=0x00000010)


if __name__ == '__main__':
    try:
        main()
    except Exception:
        import traceback
        tb = traceback.format_exc()
        log('启动失败异常:\n' + tb)
        try:
            import ctypes
            ctypes.windll.user32.MessageBoxW(None, '启动失败：\n\n' + tb[-1200:], 'TFT_Gwen 免卡版', 0x10)
        except Exception:
            pass
        raise
