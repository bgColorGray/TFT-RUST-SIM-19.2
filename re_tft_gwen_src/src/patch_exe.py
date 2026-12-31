#!/usr/bin/env python3
"""用 Python 3.14 运行：给 PyInstaller 打包的 aaa.exe / JCC.exe 打免卡补丁。
方法：替换 CArchive 中 pyi_rth_multiprocessing 运行钩子的字节码为我们的免卡 hook（monkey-patch 登录按钮）。
"""
import marshal
import os
import struct
import sys
import zlib

MAGIC = b'MEI\x0c\x0b\x0a\x0b\x0e'


def build_hook_body():
    src = open('/Volumes/Code/jcc-ai/re_tft_gwen/work/hook_src.py', encoding='utf-8').read()
    code = compile(src, 'pyi_rth_multiprocessing.py', 'exec')
    return marshal.dumps(code)  # default version (supports 3.14 slice consts)


def read_carchive(buf):
    cookie_pos = buf.rfind(MAGIC)
    assert cookie_pos > 0
    lenpkg, toc, toclen, pyver = struct.unpack('!IIII', buf[cookie_pos + 8:cookie_pos + 24])
    pylib = buf[cookie_pos + 24:cookie_pos + 88]
    cookie = buf[cookie_pos:cookie_pos + 88]
    tail = buf[cookie_pos + 88:]  # usually empty
    overlay_pos = cookie_pos + 88 - lenpkg
    # extract original overlay bytes in order (including any gaps? there are none)
    # parse TOC
    tpos = overlay_pos + toc
    tend = tpos + toclen
    entries = []
    off = 0
    while tpos + off < tend:
        esz = struct.unpack('!i', buf[tpos + off:tpos + off + 4])[0]
        entry = buf[tpos + off:tpos + off + esz]
        _, ep, cs, us, cf, tc = struct.unpack('!iIIIBc', entry[:18])
        name_raw = entry[18:esz - 18 - 18 + 0]  # compute below properly
        name = entry[18:].split(b'\0')[0].decode('utf-8')
        raw_c = buf[overlay_pos + ep:overlay_pos + ep + cs]
        raw = zlib.decompress(raw_c) if cf == 1 else raw_c
        entries.append({'name': name, 'pos': ep, 'cs': cs, 'us': us, 'cf': cf, 'tc': tc, 'raw': raw})
        off += esz
    return overlay_pos, entries, cookie, pylib, pyver, tail, buf[:overlay_pos]


def write_carchive(prefix, entries, orig_cookie, tail):
    data_area = bytearray()
    toc_area = bytearray()
    for e in entries:
        raw = e['raw']
        if e['cf'] == 1 and e['tc'] != b'o':
            raw = zlib.compress(raw, 9)
        pos = len(data_area)
        data_area.extend(raw)
        # TOC entry: pack '!iIIIBc' + name utf-8 + null, pad to 16-byte alignment (PyInstaller aligns entry size to multiple of 8/16? Original entries were all multiples of 16)
        nb = e['name'].encode('utf-8') + b'\0'
        esz = 18 + len(nb)
        # pad to multiple of 16 like original
        padded = (esz + 15) // 16 * 16
        esz_field = padded
        te = struct.pack('!iIIIBc', esz_field, pos, len(raw), e['us'], e['cf'], e['tc']) + nb
        te += b'\0' * (esz_field - len(te))
        toc_area.extend(te)
    toc_offset = len(data_area)
    toclen = len(toc_area)
    pkg = bytes(data_area) + bytes(toc_area) + orig_cookie
    lenpkg = len(pkg)
    new_cookie = struct.pack('!8sIIII64s', MAGIC, lenpkg, toc_offset, toclen, struct.unpack('!I', orig_cookie[20:24])[0],
                             orig_cookie[24:88])
    return prefix + data_area + toc_area + new_cookie + tail


def patch_pyinstaller_exe(src_exe, dst_exe, hook_body):
    buf = open(src_exe, 'rb').read()
    overlay_pos, entries, cookie, pylib, pyver, tail, prefix = read_carchive(buf)
    replaced = False
    for e in entries:
        if e['name'] == 'pyi_rth_multiprocessing':
            print(f'old hook size {len(e["raw"])}, new hook size {len(hook_body)}')
            e['raw'] = hook_body
            e['us'] = len(hook_body)
            e['cf'] = 1
            replaced = True
    assert replaced, 'hook entry not found'
    out = write_carchive(prefix, entries, cookie, tail)
    # Zero size of image / checksum? PyInstaller doesn't care, but PE checksum optional.
    open(dst_exe, 'wb').write(out)
    print('wrote', dst_exe, len(out))


if __name__ == '__main__':
    hb = build_hook_body()
    base = '/Volumes/Code/jcc-ai/re_tft_gwen'
    patch_pyinstaller_exe(f'{base}/payload/aaa.exe_extracted/../aaa.exe', f'{base}/dist_work/aaa_patched.exe', hb) \
        if os.path.exists(f'{base}/payload/aaa.exe') else None
    patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/aaa.exe', f'{base}/dist_work/aaa_patched.exe', hb)
    patch_pyinstaller_exe(f'{base}/payload/3dc7eed6859b/JCC.exe', f'{base}/dist_work/JCC_patched.exe', hb)
