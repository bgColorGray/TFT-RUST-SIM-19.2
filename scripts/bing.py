import sys, urllib.request, urllib.parse, re, html
UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
def search(q, n=12):
    url = "https://www.bing.com/search?q=" + urllib.parse.quote(q) + "&setlang=zh-hans&count=20"
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept-Language": "zh-CN,zh;q=0.9"})
    t = urllib.request.urlopen(req, timeout=25).read().decode("utf-8","ignore")
    items = re.findall(r'<li class="b_algo".*?</li>', t, flags=re.S)
    out=[]
    for it in items:
        m = re.search(r'<h2[^>]*>.*?<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>', it, flags=re.S)
        if not m: continue
        link = html.unescape(m.group(1)); title = re.sub('<[^>]+>','',m.group(2)); title = html.unescape(title)
        snip = re.sub('<[^>]+>','',it)
        snip = html.unescape(snip)
        snip = re.sub(r'\s+',' ',snip).strip()
        out.append((title, link, snip[:400]))
    return out
for q in sys.argv[1:]:
    print("="*20, q)
    try:
        for title, link, snip in search(q)[:10]:
            print(f"- {title}\n  {link}\n  {snip[:300]}")
    except Exception as e:
        print("ERR", e)
