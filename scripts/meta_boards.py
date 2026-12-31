import sys, pathlib
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from paths import SIM_DIR, MODEL_DIR, META_DATA_DIR
import json

vocab = json.load(open(MODEL_DIR / 'model/vocab.json'))
champs_ok = set(vocab['champions'])
vocab_lc = {c.lower(): c for c in vocab['champions']}
u19 = json.load(open(SIM_DIR / 'data/units_set19.json'))['units']
real_lc = {k.lower(): k for k, v in u19.items() if v.get('class') == 'TFTChampionData' and not k.endswith('Override') and k != 'DA_Nidalee19_Cougar'}
fix = {'DA_19_Ahri': 'DA_Ahri19', 'DA_Seraphine19_Indie': 'DA_SeraphineIndie19'}
items_lc = {i.lower(): i for i in vocab['items']}

# Verify units_set19.json also contains exact vocab names (data key == image short name)
sim_image_names = set(u19.keys())

def canon_unit(key):
    key = fix.get(key, key)
    kl = key.lower()
    model_name = key if key in champs_ok else vocab_lc.get(kl)
    sim_name = key if key in sim_image_names else real_lc.get(kl)
    assert model_name and sim_name, f"cannot map unit {key} -> {model_name} {sim_name}"
    return model_name, sim_name

def canon_item(i):
    return i if i in items_lc.values() else items_lc[i.lower()]

comps = json.load(open(META_DATA_DIR / 'data/s19/stats/comps.json'))
by_name = {c['name']: c for c in comps}

def build_from_comp(name, fill_tanks_row=3):
    """Build (units_for_model, units_for_sim) using OP.GG comp card + conventional positioning.
    Conventional positioning: tanks in front row (3) center-out; carry in back row (0) safe spot;
    melee 'other' in row 2; ranged 'other'/'cap' in row 1/0.
    """
    c = by_name[name]
    level = c['final_level']
    units_m, units_s = [], []
    used = set()
    # ranged determination from units_set19.json 'ranged'
    placed = []
    # order: tank, carry, other by priority
    order = sorted(c['units'], key=lambda u: ({'tank':0,'carry':1}.get(u.get('role'),2), u.get('priority') or 99))
    pref_tank = [(3,3),(3,2),(3,4),(3,1),(3,5),(3,0),(3,6),(2,3),(2,2),(2,4)]
    pref_carry = [(0,5),(0,1),(0,4),(0,2),(0,0),(0,6),(1,5),(1,1)]
    pref_other_melee = [(2,2),(2,4),(2,3),(2,1),(2,5),(3,0),(3,6),(1,3),(1,2)]
    pref_other_ranged = [(0,2),(0,4),(1,2),(1,4),(1,3),(0,3),(0,1),(0,5)]
    for u in order:
        mn, sn = canon_unit(u['key'])
        items = []
        for it in u.get('items', [])[:3]:
            try:
                ci = canon_item(it)
                if ci in vocab['items']:
                    items.append(ci)
            except Exception:
                pass
        is_ranged = bool(u19[sn].get('projectile'))
        role = u.get('role')
        if role == 'tank':
            prefs = pref_tank
        elif role == 'carry':
            prefs = pref_carry if is_ranged else [(2,2),(2,4),(3,2),(3,4),(1,2),(1,4),(0,2),(0,4)]
        else:
            prefs = pref_other_ranged if is_ranged else pref_other_melee
        # fallback: any free cell
        prefs = prefs + [(r,c) for r in [3,2,1,0] for c in range(7)]
        cell = next(p for p in prefs if p not in used)
        used.add(cell)
        placed.append((mn, u['star'], cell[0], cell[1], items))
    for mn, star, r, col, items in placed:
        units_m.append([mn, star, r, col, items])
        units_s.append([mn, star, r, col, items])
    return level, units_m, units_s, placed

if __name__ == '__main__':
    for nm in ['古典乐 烬', '花式射手 薇恩', '爵士乐 金克丝', '舞者 亚索']:
        lv, um, us, placed = build_from_comp(nm)
        print(nm, 'lv', lv, 'n_units', len(um))
        for row in placed: print('   ', row)
