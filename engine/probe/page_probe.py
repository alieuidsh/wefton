import os, sys, subprocess, json, time, shutil, glob
out = []
def say(*a): out.append(" ".join(str(x) for x in a))
PAGE = """<!DOCTYPE html><html lang="zh-Hant"><head><meta charset="utf-8"><title>M0 頁面</title>
<style>body{font-family:sans-serif;font-size:32px;margin:30px;background:#fff;color:#111}button{font-size:28px;padding:12px}</style></head>
<body><h1 id="h">loading</h1><p id="p">waiting</p><button id="b">按一下 Click</button>
<script>
document.getElementById('h').textContent = '腳本寫入的文字：繁體中文測試';
setTimeout(function(){ document.getElementById('p').textContent = 'written by a timer 計時器寫入'; }, 100);
document.getElementById('b').addEventListener('click', function(){ document.getElementById('h').textContent = '按鈕已按下：內容改變了 clicked'; });
</script></body></html>"""
os.makedirs("site", exist_ok=True)
open("site/index.html", "w", encoding="utf-8").write(PAGE)
server = subprocess.Popen([sys.executable, "-m", "http.server", "18765", "--bind", "127.0.0.1", "-d", "site"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1.0)
def engine_memory():
    peak = []
    for d in glob.glob("/proc/[0-9]*"):
        try:
            if b"--wefton-browser-engine" not in open(d + "/cmdline", "rb").read().split(b"\0")[1:2][0]: continue
            s = open(d + "/status").read()
            peak.append({k: s.split(k + ":")[1].split("\n")[0].strip() for k in ("VmRSS", "VmHWM")})
        except Exception: pass
    return peak
def run(label, *args):
    t = time.time()
    r = subprocess.run(["wefton", "browser", *args], capture_output=True, text=True, timeout=90)
    say("%s rc=%s %.2fs %s" % (label, r.returncode, time.time() - t, (r.stdout + r.stderr).strip().replace("\n", " / ")[:700]))
    say("MEM after", label, engine_memory())
    try: return json.loads(r.stdout)
    except Exception: return {}
opened = run("OPEN", "open", "http://127.0.0.1:18765/index.html")
before = run("SNAP", "snap", "--all")
ref = next((l.split()[0] for l in before.get("items", []) if "button" in l), None)
say("ref", ref)
if ref: run("CLICK", "act", ref.split("=")[-1], "click")
run("READ-AGAIN", "snap", "--all")
shot = run("SHOT", "shot")
path = shot.get("path")
if path and os.path.exists(path):
    shutil.copy(path, "m0-shot.png"); say("SHOT bytes", os.path.getsize(path), path)
run("FILE-OUTSIDE", "open", "file:///etc/passwd")
run("LAN", "open", "http://10.0.0.1/")
run("INTERNET", "open", "https://example.com/")
run("CLOSE", "close")
time.sleep(1)
say("LEFT", engine_memory())
server.terminate(); server.wait(timeout=10)
print("\n".join(out))
