import gzip, json
raw = json.load(gzip.open("/opt/jcc-sim/data/image/objects.json.gz", "rt"))["objects"]
d = json.load(open("/root/fast_battle/data/fast_data.json"))

# Exact map: OwnerPrivate '@o' = ".../DA_Xxx19.DA_Xxx19" -> RoleData '@soft'
role_of_da = {}
for k, v in raw.items():
    if k.endswith("RoleDataComponent") and isinstance(v, dict):
        props = v.get("props") or {}
        owner = ((props.get("OwnerPrivate") or {}).get("@o")) or ""
        da_name = owner.split("/")[-1].split(".")[0]
        rp = (props.get("RoleData") or {}).get("@soft", "") or ""
        role_of_da[da_name] = (rp, props.get("RoleTags", {}).get("GameplayTags", []))

curves = json.load(gzip.open("/opt/jcc-sim/data/image/curves.json.gz", "rt"))["tables"]
ct_role = next(v for k, v in curves.items() if "CT_Role_Stats" in k)
def cv(row):
    keys = ct_role.get(row, {}).get("keys", [])
    for x, y in keys:
        if abs(x - 1.0) < 0.01: return float(y)
    return float(keys[0][1]) if keys else 0.0

role_table = {}
for k, v in d["champs"].items():
    rp, tags = role_of_da.get(k, ("", []))
    rname = rp.split("/")[-1].split(".")[0]
    folder = rp.split("/")[-2] if rp else ""
    tag_names = [t.get("TagName","") for t in tags]
    # Manaless iff GE_Manaless is attached to RoleData OR mana_max <= 4
    manaless = v["mana_max"] <= 4.1 or "Manaless" in tag_names or "Manaless" in rname
    has_mg = ("Tank" in tag_names or folder == "Tank" or "Tank" in rname) and not manaless
    # MPA: if manaless -> 0, else role curve value (fallback to fast_data if curve unknown)
    mpa = v["mana_per_attack"]
    mps = 0.0; as_b = 0.0
    if not manaless:
        if "Tank" in tag_names or folder == "Tank": mpa = cv("TankManaPerAttack")
        elif "Caster" in tag_names or folder == "Caster": mpa = cv("CasterManaPerAttack"); mps = cv("CasterManaPerSecond")
        elif "Fighter" in tag_names or folder == "Fighter": mpa = cv("FighterManaPerAttack"); as_b = cv("FighterAttackSpeed") - 1.0
        elif "Marksman" in tag_names or folder == "Marksman": mpa = cv("MarksmanManaPerAttack")
        elif "Assassin" in tag_names or folder == "Assassin": mpa = cv("AssassinManaPerAttack")
        elif "Specialist" in tag_names or folder == "Specialist": mpa = v["mana_per_attack"] if v["mana_per_attack"] else 10.0
    role_table[k] = {"role_da": rname, "mpa": round(mpa,2), "mps": round(mps,2), "as_b": round(as_b,3), "tank_mg": has_mg, "manaless": manaless}
    if abs(mpa - v["mana_per_attack"]) > 0.1 and not manaless:
        print(f"MPA DIFF {k:24s} tag_role={tag_names} mpa_json={v['mana_per_attack']} mpa_curve={mpa} mps={mps}")

json.dump(role_table, open("/root/fast_battle/data/role_table.json", "w"), separators=(",", ":"))
print("Role distribution by tank_mg:", sum(1 for x in role_table.values() if x["tank_mg"]), "manaless:", sum(1 for x in role_table.values() if x["manaless"]))
for k in ["DA_Nasus19","DA_Kennen19","DA_Olaf19","DA_KSante19","DA_Swain19","DA_Garen19","DA_Ahri19"]:
    print(k, role_table[k], "tags=", role_of_da.get(k,("",[]))[1])
