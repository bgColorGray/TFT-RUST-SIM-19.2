import gzip, json

raw = json.load(gzip.open("/opt/jcc-sim/data/image/objects.json.gz", "rt"))["objects"]
curves = json.load(gzip.open("/opt/jcc-sim/data/image/curves.json.gz", "rt"))["tables"]
cs = {tk.split("/")[-1].split(".")[0]: {rk: rv.get("keys") for rk, rv in tv.items() if isinstance(rv, dict)} for tk, tv in curves.items()}
d = json.load(open("/root/fast_battle/data/fast_data.json"))

def curve_val(rows, star):
    if not rows: return 0.0
    x = float(star)
    if x <= rows[0][0]: return float(rows[0][1])
    for i in range(len(rows)-1):
        x0,y0 = rows[i]; x1,y1 = rows[i+1]
        if x <= x1: return float(y0) + (x-x0)/max(1e-9, x1-x0)*(float(y1)-float(y0))
    return float(rows[-1][1])

ATTRS = {"AbilityPower":"ap", "HealthMax":"hp", "AttackDamage":"ad", "Armor":"arm", "MagicResist":"mr",
         "MagicDamageCalc1":"ref_m1", "PhysicalDamageCalc1":"ref_p1", "MagicDamageCalc2":"ref_m2", "PhysicalDamageCalc2":"ref_p2"}

def eval_mag_by_star(m, star):
    t = m.get("MagnitudeCalculationType")
    if t == 0:
        sf = m.get("ScalableFloatMagnitude", {})
        crow = ((sf.get("Curve") or {}).get("RowName", ""))
        ctab = ((((sf.get("Curve") or {}).get("CurveTable")) or {}).get("@o","")).split("/")[-1].split(".")[0]
        if crow and crow != "None":
            return ("const", float(sf.get("Value", 1.0)) * curve_val(cs.get(ctab,{}).get(crow, []), star))
        return ("const", float(sf.get("Value", 0.0)))
    if t == 1:
        a = m.get("AttributeBasedMagnitude", {})
        sf = a.get("Coefficient",{})
        crow = ((sf.get("Curve") or {}).get("RowName", ""))
        ctab = ((((sf.get("Curve") or {}).get("CurveTable")) or {}).get("@o","")).split("/")[-1].split(".")[0]
        cbase = float(sf.get("Value", 1.0))
        rows = cs.get(ctab,{}).get(crow, []) if crow else []
        coef = cbase * curve_val(rows, star) if rows else cbase
        pre_sf = a.get("PreMultiplyAdditiveValue",{})
        pre = float(pre_sf.get("Value", 0.0))
        post_sf = a.get("PostMultiplyAdditiveValue",{})
        post = float(post_sf.get("Value", 0.0))
        attr = a.get("BackingAttribute",{}).get("AttributeToCapture",{}).get("AttributeName", "")
        return (attr, coef, pre, post)
    return ("other", 0.0)

def apply_op(terms, op, entry):
    # terms: dict of weights [ap, hp, ad, arm, mr, const] (linearized ignoring pre/post for cross-terms or applying const to const term)
    if isinstance(entry[1], float) or entry[0] == "const":
        cval = entry[1] if entry[0]=="const" else entry[1]
        et = {"const": cval}
    elif entry[0] == "other":
        return terms
    else:
        _, coef, pre, post = entry
        attr = entry[0]
        et = {attr: coef}
        # pre/post additive values scale with attribute or const
        if pre != 0: et[attr] = et.get(attr,0) + pre
        if post != 0: et["const"] = post
    if not terms:
        if op in (0, 7):
            return et
        elif op == 3:
            return dict(et)
        elif op in (1, 6):
            # multiply by et (numeric approx on non-const terms)
            return {k: v * (1.0 + (et.get("const", 0.0) - 1.0 if "const" in et else 0.0)) for k,v in terms.items()}
        return dict(et)
    out = dict(terms)
    if op in (0, 7):
        for k, v in et.items(): out[k] = out.get(k, 0.0) + v
    elif op == 3:
        out = dict(et)
    elif op in (1, 6):
        # multiply by sum of et (use const if only const, else approx)
        f = et.get("const", 0.0) + et.get("ap", 0.0)*0.05
        if et.get("const", 0) == 0 and et.get("ap",0)==0: f = 1.0
        for k in out: out[k] *= f
    return out

# Map DA_<Name>19 -> Calculations dict
out_map = {}
# Build champ name -> CalcComponent
calc_by_da = {}
for k, v in raw.items():
    if k.endswith("CalcComponent") and isinstance(v, dict) and v.get("class") == "TFTCalcDataComponent":
        props = v.get("props", {})
        owner = props.get("OwnerPrivate", {}).get("@o", "")
        da_name = owner.split(".")[-1] if owner else ""
        calc_by_da[da_name] = props.get("Calculations", [])

missing = []
for da_key, ch in d["champs"].items():
    # Find matching DA in calc_by_da
    calcs = calc_by_da.get(da_key)
    if not calcs:
        # try variant without 19 or alias
        short = da_key[3:]
        cand = [v for kk, v in calc_by_da.items() if short.lower().replace("_","") in kk.lower().replace("da_","").replace("_","") and kk.startswith("DA_")]
        calcs = cand[0] if cand else []
    # Group by attribute in order of appearance
    grouped = {}
    for c in calcs:
        attr = c.get("Attribute", {}).get("AttributeName", "")
        grouped.setdefault(attr, []).append((c.get("ModifierOp", 0), c.get("ModifierMagnitude", {})))
    entry = {}
    for target_attr in ["ShieldCalc1", "HealthCalc1", "MagicDamageCalc1", "PhysicalDamageCalc1", "MagicDamageCalc2", "PhysicalDamageCalc2"]:
        rows_by_s = []
        for star in (1, 2, 3):
            terms = {}
            for op, mm in grouped.get(target_attr, []):
                # skip internal recursive references for linear vector approximation, track ref separately
                ev = eval_mag_by_star(mm, star)
                if ev[0] in ("MagicDamageCalc1","PhysicalDamageCalc1","MagicDamageCalc2","PhysicalDamageCalc2","HealthCalc2","MagicDamageCalc3"):
                    continue
                if op in (0,7,3):
                    if ev[0] == "const":
                        v = ev[1]
                        if op == 3: terms = {"const": v}
                        else: terms["const"] = terms.get("const",0.0) + v
                    elif ev[0] in ATTRS:
                        kname = ATTRS[ev[0]]
                        _, coef, pre, post = ev
                        w = coef + (pre if pre else 0.0)
                        if op == 3: terms = {kname: w, "const": terms.get("const",0.0) if False else post}
                        else:
                            terms[kname] = terms.get(kname, 0.0) + w
                            if post: terms["const"] = terms.get("const",0.0) + post
            rows_by_s.append([round(terms.get("ap",0),3), round(terms.get("hp",0),5), round(terms.get("ad",0),3), round(terms.get("arm",0),4), round(terms.get("mr",0),4), round(terms.get("const",0),2)])
        if any(any(abs(x)>1e-6 for x in r) for r in rows_by_s):
            entry[target_attr] = rows_by_s
    out_map[da_key] = entry

json.dump(out_map, open("/root/fast_battle/data/calc_coeffs.json", "w"), indent=1)
print("wrote calc_coeffs.json for", len(out_map), "champs")
for k in ["DA_Zac19","DA_Swain19","DA_Yorick19","DA_Braum19","DA_Galio19","DA_Amumu19","DA_Ahri19","DA_Ezreal19","DA_Lucian19"]:
    print(k, "sh=", out_map[k].get("ShieldCalc1"), "heal=", out_map[k].get("HealthCalc1"), "m1=", out_map[k].get("MagicDamageCalc1"), "p1=", out_map[k].get("PhysicalDamageCalc1"))
