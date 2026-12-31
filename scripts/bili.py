import sys, json, subprocess, urllib.request, urllib.parse, time, datetime

UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
HDR = {"User-Agent": UA, "Referer": "https://www.bilibili.com/"}

def get(url):
    req = urllib.request.Request(url, headers=HDR)
    for i in range(3):
        try:
            with urllib.request.urlopen(req, timeout=20) as r:
                return json.loads(r.read().decode("utf-8", "ignore"))
        except Exception as e:
            time.sleep(1.5)
            err = e
    return {"error": str(err)}

def ts(x):
    try:
        return datetime.datetime.fromtimestamp(int(x)).strftime("%Y-%m-%d %H:%M")
    except Exception:
        return "?"

def video(bvid):
    d = get("https://api.bilibili.com/x/web-interface/view?bvid=" + bvid)
    if d.get("code") != 0:
        print(bvid, "ERR", d.get("code"), d.get("message")); return None
    v = d["data"]
    print("="*100)
    print(bvid, "|", v.get("title"))
    print("UP:", v["owner"]["name"], "| pub:", ts(v["pubdate"]), "| views:", v["stat"]["view"], "| likes:", v["stat"]["like"], "| danmaku:", v["stat"]["danmaku"], "| replies:", v["stat"]["reply"], "| coins:", v["stat"]["coin"], "| fav:", v["stat"]["favorite"], "| share:", v["stat"]["share"])
    print("desc:", v.get("desc", "")[:1200])
    if v.get("dynamic"):
        print("dynamic:", v["dynamic"][:300])
    print("cid:", v["cid"], "| aid:", v["aid"], "| duration:", v["duration"])
    return v

def comments(aid, ps=20, pn=1, sort=2):
    d = get(f"https://api.bilibili.com/x/v2/reply?type=1&oid={aid}&sort={sort}&ps={ps}&pn={pn}")
    if d.get("code") != 0:
        print("reply ERR", d.get("code"), d.get("message")); return
    reps = (d.get("data") or {}).get("replies") or []
    for r in reps:
        print(f"  [{r['like']}赞] {r['member']['uname']}: {r['content']['message'][:400].replace(chr(10),' ')}")
        for sub in (r.get("replies") or [])[:3]:
            print(f"     └ [{sub['like']}赞] {sub['member']['uname']}: {sub['content']['message'][:300].replace(chr(10),' ')}")

if __name__ == "__main__":
    mode = sys.argv[1]
    for b in sys.argv[2:]:
        if mode == "v":
            v = video(b)
            time.sleep(0.6)
        elif mode == "c":
            v = video(b)
            if v:
                print("--- HOT COMMENTS ---")
                comments(v["aid"])
            time.sleep(0.6)
