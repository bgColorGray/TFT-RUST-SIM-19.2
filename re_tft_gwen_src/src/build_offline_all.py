#!/usr/bin/env python3
import sys, marshal, struct, os
sys.path.insert(0,'/Volumes/Code/jcc-ai/re_tft_gwen/work')
import patch_exe
from patch_exe import patch_pyinstaller_exe

import os
_here = os.path.dirname(os.path.abspath(__file__))
_parent = os.path.dirname(_here)
base = os.environ.get('TFW_RE_DIR', os.path.join(_parent, 're_tft_gwen') if os.path.isdir(os.path.join(_parent, 're_tft_gwen')) else '/Volumes/Code/jcc-ai/re_tft_gwen')
src_root = os.path.dirname(os.path.abspath(__file__)) if os.path.basename(os.path.dirname(os.path.abspath(__file__))) == 'src' else os.path.join('/Volumes/Code/jcc-ai/re_tft_gwen', 'work')
payload_zips_dir = os.environ.get('TFW_BUNDLE_DIR', f'{base}/bundle_zips')
_hook_p = f'{src_root}/hook_src.py'
hb = marshal.dumps(compile(open(_hook_p, encoding='utf-8').read(), 'pyi_rth_multiprocessing.py', 'exec'))
def _solver_zip_path():
    for p in (f'{_parent}/gwen_solver_payload.zip', '/Volumes/Code/jcc-ai/re_tft_gwen_src/gwen_solver_payload.zip', f'{base}/dist_work/gwen_solver_payload.zip'):
        if os.path.isfile(p):
            return p
    raise RuntimeError('找不到 gwen_solver_payload.zip')

patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/aaa.exe', f'{base}/dist_work/aaa_patched.exe', hb)
patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/JCC.exe', f'{base}/dist_work/JCC_patched.exe', hb)

src = f'{base}/TFT_Gwen.exe'
dst = f'{base}/dist_work/TFT_Gwen_离线免卡版.exe'
import os as _os
_os.makedirs(f'{base}/dist_work', exist_ok=True)
buf = open(src, 'rb').read()
ov, entries, cookie, pylib, pyver, tail, prefix = patch_exe.read_carchive(buf)
code = compile(open(f'{src_root}/offline_launcher_src.py', encoding='utf-8').read(), 'TFT_Gwen.py', 'exec')
entry_body = marshal.dumps(code)
for e in entries:
    if e['name'] == 'TFT_Gwen':
        e['raw'] = entry_body
        e['us'] = len(entry_body)
        e['cf'] = 1

_solver_zip_candidates = [
    '/Volumes/Code/jcc-ai/re_tft_gwen_src/gwen_solver_payload.zip',
    f'{base}/gwen_solver_payload.zip',
]
_solver_zip = next((x for x in _solver_zip_candidates if os.path.isfile(x)), None)
payloads = [
    ('payload_aaa.exe', f'{base}/dist_work/aaa_patched.exe'),
    ('payload_JCC.exe', f'{base}/dist_work/JCC_patched.exe'),
    ('payload_inject.exe', f'{base}/dist_work/inject_helper.exe'),
]
if _solver_zip:
    payloads.append(('payload_solver.zip', _solver_zip))
    print('Including solver payload zip:', _solver_zip)
for name, path in payloads:
    d = open(path, 'rb').read()
    entries.append({'name': name, 'pos': 0, 'cs': 0, 'us': len(d), 'cf': 1, 'tc': b'b', 'raw': d})

pyi_exe = patch_exe.write_carchive(prefix, entries, cookie, tail)

bundle_zips = ['aaa', 'aaa_1', 'bbb', 'ccc', 'ddd', '_internal', 'zr', 'resource', 'me']
data = bytearray()
for k in bundle_zips:
    zb = open(f'{payload_zips_dir}/{k}.zip', 'rb').read()
    kb = k.encode('utf-8')
    data += struct.pack('<I', len(kb))
    data += kb
    data += struct.pack('<Q', len(zb))
    data += zb

magic = b'NCFULLPKG000001\n'
out = pyi_exe + bytes(data) + struct.pack('<Q', len(data)) + magic
open(dst, 'wb').write(out)
print('wrote offline exe', dst, len(out), 'data bytes', len(data))
