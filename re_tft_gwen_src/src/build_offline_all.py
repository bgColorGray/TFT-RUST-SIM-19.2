#!/usr/bin/env python3
import sys, marshal, struct, os
sys.path.insert(0,'/Volumes/Code/jcc-ai/re_tft_gwen/work')
import patch_exe

base='/Volumes/Code/jcc-ai/re_tft_gwen'
hb = patch_exe.build_hook_body()
patch_exe.patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/aaa.exe', f'{base}/dist_work/aaa_patched.exe', hb)
patch_exe.patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/JCC.exe', f'{base}/dist_work/JCC_patched.exe', hb)

src = f'{base}/TFT_Gwen.exe'
dst = f'{base}/dist_work/TFT_Gwen_离线免卡版.exe'
buf = open(src, 'rb').read()
ov, entries, cookie, pylib, pyver, tail, prefix = patch_exe.read_carchive(buf)
code = compile(open(f'{base}/work/offline_launcher_src.py', encoding='utf-8').read(), 'TFT_Gwen.py', 'exec')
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

pyi_exe = patch_exe.write_carchive(prefix, entries, cookie, tail)

bundle_zips = ['aaa', 'aaa_1', 'bbb', 'ccc', 'ddd', '_internal', 'zr', 'resource', 'me']
data = bytearray()
for k in bundle_zips:
    zb = open(f'{base}/bundle_zips/{k}.zip', 'rb').read()
    kb = k.encode('utf-8')
    data += struct.pack('<I', len(kb))
    data += kb
    data += struct.pack('<Q', len(zb))
    data += zb

magic = b'NCFULLPKG000001\n'
out = pyi_exe + bytes(data) + struct.pack('<Q', len(data)) + magic
open(dst, 'wb').write(out)
print('wrote offline exe', dst, len(out), 'data bytes', len(data))
