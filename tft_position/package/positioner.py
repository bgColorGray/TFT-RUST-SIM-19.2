# -*- coding: utf-8 -*-
"""一键换位规划与执行（引擎 Server_MoveActor 调用）。

坐标约定（与 jcc-ai 搜索 / kuaizhao 快照完全一致）：
  - 棋盘 4 行 × 7 列：行 0 = 最后排，行 3 = 前排；列 0..6 = 从左到右（己方视角）。
  - 引擎槽号 slot = 行 * 7 + 列（0..27）。

换位调用（走 diaocall 引擎函数通道）：
  Server_MoveActor(Actor=棋子对象指针, Grid=棋盘Grid指针, Slot=槽号)
  - 场上移动：Grid = wanjiadata.场上Grid，Slot = 行*7+列
  - 下到备战席：Grid = wanjiadata.备战Grid，Slot = 备战席可用格下标（0..8，依据 kuaizhao.备战可用）
"""
import time

from snapshot import (
    KUAIZHAO_SIZE, WANJIADATA_SIZE,
    parse_snapshot, parse_local_info, local_units,
)

BOARD_ROWS = 4
BOARD_COLS = 7

_DA_NAME_TABLE = __import__("json").loads(r"""{"DA_Yorick19":"DA_Yorick19","Yorick":"DA_Yorick19","DA_Kayn19":"DA_Kayn19","Kayn":"DA_Kayn19","DA_Lillia19_HeroAugmentOverride":"DA_Lillia19","DA_Nidalee19":"DA_Nidalee19","Nidalee":"DA_Nidalee19","DA_Sett19_HeroAugment_Override":"DA_Sett19","DA_SeraphineIndie19":"DA_SeraphineIndie19","SeraphineIndie":"DA_SeraphineIndie19","DA_Neeko19":"DA_Neeko19","Neeko":"DA_Neeko19","DA_Renekton19_HeroAugment_Override":"DA_Renekton19","DA_Vladimir19":"DA_Vladimir19","Vladimir":"DA_Vladimir19","DA_Jax19":"DA_Jax19","Jax":"DA_Jax19","DA_Janna19":"DA_Janna19","Janna":"DA_Janna19","DA_Locke19":"DA_Locke19","Locke":"DA_Locke19","DA_Renekton19":"DA_Renekton19","Renekton":"DA_Renekton19","DA_Teemo19":"DA_Teemo19","Teemo":"DA_Teemo19","DA_Yone19":"DA_Yone19","Yone":"DA_Yone19","DA_Olaf19_HeroAugment_Override":"DA_Olaf19","DA_Yasuo19":"DA_Yasuo19","Yasuo":"DA_Yasuo19","DA_Gwen19":"DA_Gwen19","Gwen":"DA_Gwen19","DA_Ezreal19":"DA_Ezreal19","Ezreal":"DA_Ezreal19","DA_Qiyana19":"DA_Qiyana19","Qiyana":"DA_Qiyana19","DA_Kobuko19":"DA_Kobuko19","Kobuko":"DA_Kobuko19","DA_Taliyah19":"DA_Taliyah19","Taliyah":"DA_Taliyah19","DA_Lulu19":"DA_Lulu19","Lulu":"DA_Lulu19","DA_Graves19":"DA_Graves19","Graves":"DA_Graves19","DA_Zac19":"DA_Zac19","Zac":"DA_Zac19","DA_Galio19":"DA_Galio19","Galio":"DA_Galio19","DA_Karthus19":"DA_Karthus19","Karthus":"DA_Karthus19","DA_Wukong19":"DA_Wukong19","Wukong":"DA_Wukong19","DA_Ekko19":"DA_Ekko19","Ekko":"DA_Ekko19","DA_Amumu19":"DA_Amumu19","Amumu":"DA_Amumu19","DA_Kennen19_HeroAugment_Override":"DA_Kennen19","DA_Ziggs19":"DA_Ziggs19","Ziggs":"DA_Ziggs19","DA_Malzahar19":"DA_Malzahar19","Malzahar":"DA_Malzahar19","DA_Katarina19":"DA_Katarina19","Katarina":"DA_Katarina19","DA_Shyvana19":"DA_Shyvana19","Shyvana":"DA_Shyvana19","DA_Evelynn19":"DA_Evelynn19","Evelynn":"DA_Evelynn19","DA_Vayne19":"DA_Vayne19","Vayne":"DA_Vayne19","DA_AkaliKDA19":"DA_AkaliKDA19","AkaliKDA":"DA_AkaliKDA19","DA_Kennen19":"DA_Kennen19","Kennen":"DA_Kennen19","DA_Draven19":"DA_Draven19","Draven":"DA_Draven19","DA_Lux19":"DA_Lux19","Lux":"DA_Lux19","DA_Xayah19":"DA_Xayah19","Xayah":"DA_Xayah19","DA_Camille19":"DA_Camille19","Camille":"DA_Camille19","DA_Akali_TrueDamage19":"DA_Akali_TrueDamage19","Akali_TrueDamage":"DA_Akali_TrueDamage19","DA_Alune19":"DA_Alune19","Alune":"DA_Alune19","DA_Elise19_HeroAugment_Override":"DA_Elise19","DA_Mel19":"DA_Mel19","Mel":"DA_Mel19","DA_Sona19":"DA_Sona19","Sona":"DA_Sona19","DA_TwistedFate19":"DA_TwistedFate19","TwistedFate":"DA_TwistedFate19","DA_Kaisa19":"DA_Kaisa19","Kaisa":"DA_Kaisa19","DA_Yunara19":"DA_Yunara19","Yunara":"DA_Yunara19","DA_Zeri19":"DA_Zeri19","Zeri":"DA_Zeri19","DA_Ahri19":"DA_Ahri19","Ahri":"DA_Ahri19","DA_Braum19":"DA_Braum19","Braum":"DA_Braum19","DA_Rell19":"DA_Rell19","Rell":"DA_Rell19","DA_Tristana19":"DA_Tristana19","Tristana":"DA_Tristana19","DA_LeeSin19":"DA_LeeSin19","LeeSin":"DA_LeeSin19","DA_Leona19":"DA_Leona19","Leona":"DA_Leona19","DA_Sett19":"DA_Sett19","Sett":"DA_Sett19","DA_Gragas19":"DA_Gragas19","Gragas":"DA_Gragas19","DA_Mordekaiser19":"DA_Mordekaiser19","Mordekaiser":"DA_Mordekaiser19","DA_Olaf19":"DA_Olaf19","Olaf":"DA_Olaf19","DA_Vi19":"DA_Vi19","Vi":"DA_Vi19","DA_Elise19":"DA_Elise19","Elise":"DA_Elise19","DA_RenataGlasc19":"DA_RenataGlasc19","RenataGlasc":"DA_RenataGlasc19","DA_Lucian19":"DA_Lucian19","Lucian":"DA_Lucian19","DA_Jhin19":"DA_Jhin19","Jhin":"DA_Jhin19","DA_Swain19":"DA_Swain19","Swain":"DA_Swain19","DA_Yuumi19":"DA_Yuumi19","Yuumi":"DA_Yuumi19","DA_Annie19_HeroAugment_Override":"DA_Annie19","DA_Illaoi19":"DA_Illaoi19","Illaoi":"DA_Illaoi19","DA_Jinx19":"DA_Jinx19","Jinx":"DA_Jinx19","DA_DrMundo19":"DA_DrMundo19","DrMundo":"DA_DrMundo19","DA_KSante19":"DA_KSante19","KSante":"DA_KSante19","DA_Smeech19":"DA_Smeech19","Smeech":"DA_Smeech19","DA_Senna19":"DA_Senna19","Senna":"DA_Senna19","DA_Alistar19":"DA_Alistar19","Alistar":"DA_Alistar19","DA_Aphelios19":"DA_Aphelios19","Aphelios":"DA_Aphelios19","DA_Lillia19":"DA_Lillia19","Lillia":"DA_Lillia19","DA_Nasus19":"DA_Nasus19","Nasus":"DA_Nasus19","DA_Thresh19":"DA_Thresh19","Thresh":"DA_Thresh19","DA_Taric19":"DA_Taric19","Taric":"DA_Taric19","DA_Zoe19":"DA_Zoe19","Zoe":"DA_Zoe19","DA_Aurora19":"DA_Aurora19","Aurora":"DA_Aurora19","DA_Syndra19":"DA_Syndra19","Syndra":"DA_Syndra19","DA_Garen19":"DA_Garen19","Garen":"DA_Garen19","DA_Nunu19":"DA_Nunu19","Nunu":"DA_Nunu19","DA_Varus19":"DA_Varus19","Varus":"DA_Varus19","DA_Pyke19":"DA_Pyke19","Pyke":"DA_Pyke19","DA_Ashe19":"DA_Ashe19","Ashe":"DA_Ashe19","DA_BaronNashor19":"DA_BaronNashor19","BaronNashor":"DA_BaronNashor19","DA_Gnar19":"DA_Gnar19","Gnar":"DA_Gnar19","DA_Kayle19":"DA_Kayle19","Kayle":"DA_Kayle19","DA_Viego19":"DA_Viego19","Viego":"DA_Viego19","DA_Bard19":"DA_Bard19","Bard":"DA_Bard19","DA_Rakan19":"DA_Rakan19","Rakan":"DA_Rakan19","DA_MissFortune19":"DA_MissFortune19","MissFortune":"DA_MissFortune19","DA_Samira19":"DA_Samira19","Samira":"DA_Samira19","DA_Annie19":"DA_Annie19","Annie":"DA_Annie19","DA_Tibbers19":"DA_Tibbers19","Tibbers":"DA_Tibbers19","DA_Briar19":"DA_Briar19","Briar":"DA_Briar19","阿狸":"DA_Ahri19","阿卡丽":"DA_AkaliKDA19","阿利斯塔":"DA_Alistar19","拉露恩":"DA_Alune19","阿木木":"DA_Amumu19","安妮":"DA_Annie19","厄斐琉斯":"DA_Aphelios19","艾希":"DA_Ashe19","阿萝拉":"DA_Aurora19","巴德":"DA_Bard19","纳什男爵":"DA_BaronNashor19","布隆":"DA_Braum19","贝蕾亚":"DA_Briar19","卡蜜尔":"DA_Camille19","蒙多医生":"DA_DrMundo19","德莱文":"DA_Draven19","艾克":"DA_Ekko19","伊莉丝":"DA_Elise19","伊芙琳":"DA_Evelynn19","伊泽瑞尔":"DA_Ezreal19","加里奥":"DA_Galio19","盖伦":"DA_Garen19","纳尔":"DA_Gnar19","古拉加斯":"DA_Gragas19","格雷福斯":"DA_Graves19","格温":"DA_Gwen19","俄洛伊":"DA_Illaoi19","迦娜":"DA_Janna19","贾克斯":"DA_Jax19","烬":"DA_Jhin19","金克丝":"DA_Jinx19","奎桑提":"DA_KSante19","卡莎":"DA_Kaisa19","卡尔萨斯":"DA_Karthus19","卡特琳娜":"DA_Katarina19","凯尔":"DA_Kayle19","凯隐":"DA_Kayn19","凯南":"DA_Kennen19","可酷伯":"DA_Kobuko19","李青":"DA_LeeSin19","蕾欧娜":"DA_Leona19","莉莉娅":"DA_Lillia19","洛克":"DA_Locke19","卢锡安":"DA_Lucian19","璐璐":"DA_Lulu19","拉克丝":"DA_Lux19","玛尔扎哈":"DA_Malzahar19","梅尔":"DA_Mel19","厄运小姐":"DA_MissFortune19","莫德凯撒":"DA_Mordekaiser19","内瑟斯":"DA_Nasus19","妮蔻":"DA_Neeko19","奈德丽":"DA_Nidalee19","努努和威朗普":"DA_Nunu19","奥拉夫":"DA_Olaf19","派克":"DA_Pyke19","奇亚娜":"DA_Qiyana19","洛":"DA_Rakan19","芮尔":"DA_Rell19","烈娜塔·戈拉斯克":"DA_RenataGlasc19","雷克顿":"DA_Renekton19","莎弥拉":"DA_Samira19","赛娜":"DA_Senna19","萨勒芬妮":"DA_SeraphineIndie19","瑟提":"DA_Sett19","希瓦娜":"DA_Shyvana19","史密奇":"DA_Smeech19","娑娜":"DA_Sona19","斯维因":"DA_Swain19","辛德拉":"DA_Syndra19","塔莉垭":"DA_Taliyah19","塔里克":"DA_Taric19","提莫":"DA_Teemo19","锤石":"DA_Thresh19","提伯斯":"DA_Tibbers19","崔丝塔娜":"DA_Tristana19","崔斯特":"DA_TwistedFate19","韦鲁斯":"DA_Varus19","薇恩":"DA_Vayne19","蔚":"DA_Vi19","佛耶戈":"DA_Viego19","弗拉基米尔":"DA_Vladimir19","孙悟空":"DA_Wukong19","霞":"DA_Xayah19","亚索":"DA_Yasuo19","永恩":"DA_Yone19","约里克":"DA_Yorick19","芸阿娜":"DA_Yunara19","悠米":"DA_Yuumi19","扎克":"DA_Zac19","泽丽":"DA_Zeri19","吉格斯":"DA_Ziggs19","佐伊":"DA_Zoe19"}""")

_DA_SET = frozenset(_DA_NAME_TABLE.values())


def _canon_unit_name(name):
    """把棋子名归一为比较键：DA 名去掉强化后缀，中文名映射到 DA（无法识别则返回原名）。"""
    s = str(name or '').strip()
    if s.startswith('DA_'):
        t = s.replace('_HeroAugment_Override', '').replace('_HeroAugmentOverride', '')
        for suf in ('_AP', '_AD'):
            if t.endswith(suf):
                t = t[:-3]
        return t
    if s in _DA_NAME_TABLE:
        return _DA_NAME_TABLE[s]
    return s


def rc_to_slot(row, col):
    return int(row) * BOARD_COLS + int(col)


def slot_to_rc(slot):
    return divmod(int(slot), BOARD_COLS)


class Positioner:
    def __init__(self, client, verbose=True):
        self.client = client
        self.verbose = verbose

    def log(self, msg):
        if self.verbose:
            print(msg, flush=True)

    def read_state(self):
        local_raw = self.client.read_block('wanjiadata', WANJIADATA_SIZE)
        snap_raw = self.client.read_block('kuaizhao', KUAIZHAO_SIZE)
        local = parse_local_info(local_raw)
        snap = parse_snapshot(snap_raw)
        return local, snap

    def board_snapshot(self):
        local, snap = self.read_state()
        if local is None or snap is None:
            return None
        units = local_units(snap, local)
        return {
            '游戏状态': snap['游戏状态'],
            '玩家id': local['玩家id'],
            '场上Grid': local['场上Grid'],
            '备战Grid': local['备战Grid'],
            '备战可用': snap['备战可用'],
            '棋子': [
                {'名称': u['名称'], '星级': round(u['星级'], 1), '行': u['行'], '列': u['列'],
                 '状态': u['状态'], '在场上': u['在场上'], '地址': hex(u['地址'])}
                for u in units
            ],
        }

    def _match_target_to_units(self, target, units):
        """把目标列表与当前棋子配对（同名校色优先配已在场上的，再用备战席同名棋子）。"""
        norm = []
        for item in target:
            if isinstance(item, dict):
                name = item.get('名称') or item.get('name')
                r = item.get('行', item.get('row'))
                c = item.get('列', item.get('col'))
            else:
                name, r, c = item[0], item[1], item[2]
            r, c = int(r), int(c)
            if not (0 <= r < BOARD_ROWS and 0 <= c < BOARD_COLS):
                raise ValueError(f'站位越界：{name} ({r}, {c})，行应为 0..3，列应为 0..6')
            norm.append((str(name), r, c))

        remaining = list(units)
        assigned = []
        missing = []
        for name, r, c in norm:
            # 先精确匹配（兼容快照存 DA 名或中文名、同名优先场上），匹配不到再按 中文<->DA 归一匹配
            cand = next((u for u in remaining if u['名称'] == name and u['在场上']), None)
            if cand is None:
                cand = next((u for u in remaining if u['名称'] == name), None)
            if cand is None:
                ckey = _canon_unit_name(name)
                cand = next((u for u in remaining if _canon_unit_name(u['名称']) == ckey and u['在场上']), None)
                if cand is None:
                    cand = next((u for u in remaining if _canon_unit_name(u['名称']) == ckey), None)
            if cand is None:
                missing.append(name)
            else:
                remaining.remove(cand)
                assigned.append((cand, (r, c)))
        return assigned, missing

    def plan_moves(self, target, bench_unlisted=False):
        """生成 Server_MoveActor 调用计划。

        bench_unlisted=False（默认）：只把挡在目标格上的非目标棋子腾到空闲非保留格，其余挂件不动。
        bench_unlisted=True：把不在目标阵容里的场上棋子全部下放到空闲备战席。
        """
        local, snap = self.read_state()
        if local is None or snap is None:
            raise RuntimeError('读不到 wanjiadata / kuaizhao（确认已进入游戏对局且 DLL 已注入并初始化完成）')
        field_grid = local['场上Grid']
        bench_grid = local['备战Grid']
        bench_avail = list(snap['备战可用'])
        if not field_grid or not bench_grid:
            raise RuntimeError('wanjiadata 中 场上Grid / 备战Grid 为空（对局尚未完全开始？）')

        units = local_units(snap, local)
        assigned, missing = self._match_target_to_units(target, units)
        assigned_addrs = {u['地址'] for u, _ in assigned}
        all_targets = {pos for _, pos in assigned}
        # 检查目标格是否重复指定
        if len(all_targets) != len(assigned):
            raise ValueError('目标站位中有两个棋子指定了同一个格子')

        calls = []
        pos_of = {u['地址']: (u['行'], u['列']) for u in units if u['在场上']}
        occ = {(u['行'], u['列']): u['地址'] for u in units if u['在场上']}
        units_by_addr = {u['地址']: u for u in units}
        used_bench = {u['列'] for u in units if not u['在场上'] and 0 <= u['列'] < 9}
        avail_bench = [i for i, v in enumerate(bench_avail) if v == 1 and i not in used_bench]

        def move_to_field(addr, dst, label):
            cur = pos_of.get(addr)
            holder = occ.get(dst)
            calls.append(('Server_MoveActor', (addr, field_grid, rc_to_slot(*dst)), label))
            if holder is not None and holder != addr and cur is not None:
                occ[cur] = holder
                pos_of[holder] = cur
            else:
                if cur is not None and occ.get(cur) == addr:
                    del occ[cur]
            occ[dst] = addr
            pos_of[addr] = dst

        # 1. 清理不在目标阵容的场上单位：要么全部下备战席（bench_unlisted=True），要么只挪走挡在目标格上的
        for pos in sorted(list(occ.keys())):
            addr = occ.get(pos)
            if addr is None or addr in assigned_addrs:
                continue
            should_clear = bench_unlisted or (pos in all_targets)
            if not should_clear:
                continue
            free_spot = next((p for p in sorted([(r, c) for r in range(BOARD_ROWS) for c in range(BOARD_COLS)]) if p not in occ and p not in all_targets), None)
            if free_spot is not None:
                u = units_by_addr[addr]
                move_to_field(addr, free_spot, f"腾位 {u['名称']} {pos}->{free_spot}")
            elif avail_bench:
                bslot = avail_bench.pop(0)
                u = units_by_addr[addr]
                calls.append(('Server_MoveActor', (u['地址'], bench_grid, bslot), f"下放 {u['名称']} -> 备战席[{bslot}]"))
                del occ[pos]
                pos_of.pop(addr, None)
            else:
                raise RuntimeError(f'没有空闲位置腾挪挡路的 {units_by_addr[addr]["名称"]}（位置 {pos}）')

        # 2. 顺序把目标棋子摆到目标位置
        for u, dst in assigned:
            addr = u['地址']
            is_on_field = (addr in pos_of)
            if is_on_field and pos_of[addr] == dst and occ.get(dst) == addr:
                continue
            if not is_on_field:
                # 从备战席拉上场：先把目标格上现有的场上占用者显式挪开，不依赖跨 Grid 交换行为
                holder = occ.get(dst)
                if holder is not None and holder != addr:
                    free_spot = next((p for p in sorted([(r, c) for r in range(BOARD_ROWS) for c in range(BOARD_COLS)]) if p not in occ and p not in all_targets), None)
                    if free_spot is not None:
                        move_to_field(holder, free_spot, f"腾出上场位 {units_by_addr[holder]['名称']} {dst}->{free_spot}")
                    elif avail_bench:
                        bslot = avail_bench.pop(0)
                        calls.append(('Server_MoveActor', (holder, bench_grid, bslot), f"腾出上场位 {units_by_addr[holder]['名称']} -> 备战席[{bslot}]"))
                        del occ[dst]
                        pos_of.pop(holder, None)
                    else:
                        raise RuntimeError('场上与备战席均已满且无空格腾挪，无法把备战席棋子拉上场')
            src_desc = f"({pos_of[addr][0]},{pos_of[addr][1]})" if addr in pos_of else '备战席'
            move_to_field(addr, dst, f"{u['名称']} {src_desc} -> {dst} (格{rc_to_slot(*dst)})")

        return {
            '缺失棋子': missing,
            '调用数': len(calls),
            '调用计划': calls,
        }

    def apply_moves(self, plan, verify=True, settle=0.05):
        calls = plan['调用计划']
        results = []
        ok_count = 0
        for fn, args, label in calls:
            r = self.client.call(fn, args, timeout=3.0)
            code = r.get('结果')
            results.append({
                '操作': label, '结果码': code, '说明': r.get('说明'),
                '实测参数字节': r.get('实测参数字节'), '实测参数个数': r.get('实测参数个数'),
            })
            self.log(f"  {label}  -> 结果码={code} ({r.get('说明')})")
            if code == 1:
                ok_count += 1
            time.sleep(settle)

        report = {'下发总数': len(calls), '引擎已调用数': ok_count, '明细': results}
        if verify:
            time.sleep(0.15)
            local, snap = self.read_state()
            units = local_units(snap, local) if local and snap else []
            report['执行后棋盘'] = [
                {'名称': u['名称'], '行': u['行'], '列': u['列'], '状态': u['状态']}
                for u in units if u['在场上']
            ]
        return report
