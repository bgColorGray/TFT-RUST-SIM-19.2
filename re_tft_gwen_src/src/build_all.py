#!/usr/bin/env python3
import sys, marshal
sys.path.insert(0,'/Volumes/Code/jcc-ai/re_tft_gwen/work')
import patch_exe

# 1. build patched aaa & JCC
patch_exe.main if hasattr(patch_exe, 'main') else None
hb = patch_exe.build_hook_body()
base = '/Volumes/Code/jcc-ai/re_tft_gwen'
patch_exe.patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/aaa.exe', f'{base}/dist_work/aaa_patched.exe', hb)
patch_exe.patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/JCC.exe', f'{base}/dist_work/JCC_patched.exe', hb)

# 2. build launcher
src = f'{base}/TFT_Gwen.exe'
dst = f'{base}/dist_work/TFT_Gwen_免卡版.exe'
buf = open(src, 'rb').read()
ov, entries, cookie, pylib, pyver, tail, prefix = patch_exe.read_carchive(buf)
code = compile(open(f'{base}/work/launcher_src.py', encoding='utf-8').read(), 'TFT_Gwen.py', 'exec')
entry_body = marshal.dumps(code)
for e in entries:
    if e['name'] == 'TFT_Gwen':
        e['raw'] = entry_body
        e['us'] = len(entry_body)
        e['cf'] = 1
payloads = [
    ('payload_aaa.exe', f'{base}/dist_work/aaa_patched.exe'),
    ('payload_JCC.exe', f'{base}/dist_work/JCC_patched.exe'),
    ('payload_inject.exe', f'{base}/dist_work/inject_helper.exe'),
]
for name, path in payloads:
    d = open(path, 'rb').read()
    entries.append({'name': name, 'pos': 0, 'cs': 0, 'us': len(d), 'cf': 1, 'tc': b'b', 'raw': d})
out = patch_exe.write_carchive(prefix, entries, cookie, tail)
open(dst, 'wb').write(out)
print('wrote launcher', dst, len(out))
