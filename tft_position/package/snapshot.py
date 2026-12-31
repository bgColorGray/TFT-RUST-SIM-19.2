# -*- coding: utf-8 -*-
"""kuaizhao / wanjiadata 快照解析（Windows LLP64 精确偏移，跨平台纯 struct 实现）。"""
import struct

# 块尺寸
KUAIZHAO_SIZE = 201392       # 0x312b0
WANJIADATA_SIZE = 32         # 0x20

# 玩家数据内部偏移（单块 25168 字节）
P_ID = 0             # uint32 玩家标识（0 = 空槽）
P_NAME = 4           # wchar[50] UTF-16LE
P_HP = 104           # float
P_LEVEL = 108        # int32
P_GOLD = 112         # int32
P_ELIM = 116         # int32 已淘汰
P_RANK = 120         # int32
P_CHESS = 128        # 棋子信息[38]
P_ITEMS_NAME = 21712 # wchar[1600]（32×50）
P_ITEMS_ADDR = 24912 # uint64[32] 背包道具地址

CHESS_STRIDE = 568
CHESS_COUNT = 38
C_ADDR = 0           # uint64 棋子对象指针（参数 Actor）
C_NAME = 8           # wchar[50] UTF-16LE
C_STAR = 108         # float 星级
C_ROW = 112          # int32 行
C_COL = 116          # int32 列
C_GRID = 120         # uint64 所属 Grid 对象指针
C_STATUS = 128       # wchar[20] UTF-16LE：'场上' 或备战状态字符串
C_EQUIP = 168        # wchar[200]

PLAYER_STRIDE = 25168
PLAYER_COUNT = 8
SNAP_GAME_STATE = 0          # int32 游戏状态（5..12 为对局阶段）
SNAP_PLAYERS = 8             # 玩家数据[8]
SNAP_BENCH_AVAIL = 201352    # int32[9] 备战席可用格（1=可用）

W_LOCAL_ID = 0        # uint32
W_FIELD_GRID = 8      # uint64 场上 Grid 对象指针
W_BENCH_GRID = 16     # uint64 备战 Grid 对象指针
W_TACTICIAN = 24      # uint64 小小英雄对象指针


def _u16str(buf, off, max_chars):
    raw = buf[off:off + max_chars * 2]
    end = raw.find(b'\x00\x00')
    # 对齐到 2 字节边界找终止符
    for i in range(0, len(raw), 2):
        if raw[i:i + 2] == b'\x00\x00':
            raw = raw[:i]
            break
    try:
        return raw.decode('utf-16-le', errors='replace')
    except Exception:
        return ''


def parse_local_info(data):
    """解析 wanjiadata（32 字节）。"""
    if not data or len(data) < WANJIADATA_SIZE:
        return None
    pid = struct.unpack_from('<I', data, W_LOCAL_ID)[0]
    field_grid, bench_grid, tactic = struct.unpack_from('<QQQ', data, W_FIELD_GRID)
    return {
        '玩家id': pid,
        '场上Grid': field_grid,
        '备战Grid': bench_grid,
        '小小英雄': tactic,
    }


def parse_snapshot(data):
    """解析 kuaizhao（201392 字节），返回结构化字典。"""
    if not data or len(data) < KUAIZHAO_SIZE:
        return None
    game_state = struct.unpack_from('<i', data, SNAP_GAME_STATE)[0]
    players = []
    for pi in range(PLAYER_COUNT):
        base = SNAP_PLAYERS + pi * PLAYER_STRIDE
        pid = struct.unpack_from('<I', data, base + P_ID)[0]
        if pid == 0:
            continue
        name = _u16str(data, base + P_NAME, 50)
        hp = struct.unpack_from('<f', data, base + P_HP)[0]
        level, gold, elim, rank = struct.unpack_from('<iiii', data, base + P_LEVEL)
        units = []
        for ci in range(CHESS_COUNT):
            cb = base + P_CHESS + ci * CHESS_STRIDE
            addr = struct.unpack_from('<Q', data, cb + C_ADDR)[0]
            if not addr:
                continue
            uname = _u16str(data, cb + C_NAME, 50)
            star = struct.unpack_from('<f', data, cb + C_STAR)[0]
            row, col = struct.unpack_from('<ii', data, cb + C_ROW)
            grid = struct.unpack_from('<Q', data, cb + C_GRID)[0]
            status = _u16str(data, cb + C_STATUS, 20)
            equips = []
            for ei in range(4):
                eq = _u16str(data, cb + C_EQUIP + ei * 50 * 2, 50)
                if eq:
                    equips.append(eq)
            units.append({
                '地址': addr, '名称': uname, '星级': star, '行': row, '列': col,
                '网格': grid, '状态': status, '装备': equips,
                '在场上': (status == '场上'),
            })
        items = []
        for ii in range(32):
            iaddr = struct.unpack_from('<Q', data, base + P_ITEMS_ADDR + ii * 8)[0]
            iname = _u16str(data, base + P_ITEMS_NAME + ii * 50 * 2, 50)
            if iaddr and iname:
                items.append({'名字': iname, '地址': iaddr})
        players.append({
            '玩家标识': pid, '名称': name, '血量': hp, '等级': level, '金币': gold,
            '已淘汰': elim, '排名': rank, '棋子': units, '道具': items,
        })
    bench_avail = list(struct.unpack_from('<9i', data, SNAP_BENCH_AVAIL))
    return {'游戏状态': game_state, '玩家列表': players, '备战可用': bench_avail}


def local_units(snap, local_info):
    """取本地玩家的棋子列表。"""
    if not snap or not local_info:
        return []
    lid = local_info.get('玩家id')
    for p in snap['玩家列表']:
        if p['玩家标识'] == lid:
            return p['棋子']
    return []


def all_known_unit_addrs(snap, client=None):
    """收集当前快照中有效的棋子/小小英雄/道具对象地址集合（用于防过期地址崩溃）。"""
    addrs = set()
    if snap:
        for p in snap['玩家列表']:
            for u in p['棋子']:
                if u['地址']:
                    addrs.add(u['地址'])
            for it in p['道具']:
                if it['地址']:
                    addrs.add(it['地址'])
    return addrs
