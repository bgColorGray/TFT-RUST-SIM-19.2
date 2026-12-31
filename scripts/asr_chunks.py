import sys, os, subprocess, json, time, urllib.request, uuid

def transcribe(path, start, dur):
    out = path + f".{int(start)}.wav"
    subprocess.run(["ffmpeg","-y","-loglevel","error","-ss",str(start),"-t",str(dur),"-i",path,"-ar","16000","-ac","1",out],check=True)
    try:
        boundary = uuid.uuid4().hex
        data = open(out,"rb").read()
        body = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").encode() + data + f"\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nzh\r\n--{boundary}--\r\n".encode()
        req = urllib.request.Request("http://127.0.0.1:7800/v1/asr/transcribe", data=body, headers={"Content-Type": f"multipart/form-data; boundary={boundary}"})
        with urllib.request.urlopen(req, timeout=120) as r:
            d = json.loads(r.read().decode())
        return " ".join(s.get("text","") for s in d.get("segments",[])).strip()
    finally:
        os.remove(out)

if __name__ == "__main__":
    path = sys.argv[1]; dur_each = float(sys.argv[2]) if len(sys.argv)>2 else 30.0
    total = float(subprocess.check_output(["ffprobe","-v","error","-show_entries","format=duration","-of","csv=p=0",path]).decode().strip())
    out = {}
    t = 0.0
    while t < total:
        try:
            txt = transcribe(path, t, min(dur_each, total-t))
        except Exception as e:
            txt = f"[ERR {e}]"
        out[t] = txt
        print(f"[{int(t):4d}-{int(min(t+dur_each,total)):4d}] {txt}")
        t += dur_each
    json.dump(out, open(path + ".chunks.json","w"), ensure_ascii=False, indent=0)
