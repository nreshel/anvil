# Temporary: how much memory llama-server takes on a Mac beside the model.
import functools, json, re, subprocess, sys, threading, time, urllib.request, os, tarfile, hashlib
print = functools.partial(print, flush=True)
work = sys.argv[1]; os.makedirs(work, exist_ok=True)
here = "crates/anvil-setup/src/first_run/"
MIB = 1 << 20

def get(url, name, sha):
    path = os.path.join(work, name)
    if not os.path.exists(path):
        subprocess.run(["curl", "-fsSL", "--retry", "3", "--max-time", "240", "-o", path, url], check=True)
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while b := f.read(1 << 20): h.update(b)
    assert h.hexdigest() == sha, name
    return path

def vm():
    out = subprocess.run(["vm_stat"], capture_output=True, text=True).stdout
    size = int(re.search(r"page size of (\d+)", out)[1])
    n = {k.strip().strip('"'): int(v) * size for k, v in re.findall(r"^(.+?):\s+(\d+)\.", out, re.M)}
    used = n["Anonymous pages"] - n["Pages purgeable"] + n["Pages wired down"] + n["Pages occupied by compressor"]
    return used / MIB, n["Pages wired down"] / MIB

rt = json.load(open(here + "runtimes.json"))["runtimes"]["macos-arm64-metal"]
tarfile.open(get(rt["url"], rt["name"], rt["sha256"])).extractall(work, filter="data")
server = next(os.path.join(d, "llama-server") for d, _, fs in os.walk(work) if "llama-server" in fs)
print(subprocess.run([server, "--version"], capture_output=True, text=True).stderr.strip())
models = {m["name"]: m for m in json.load(open(here + "models.json"))["models"]}
text = "The quick brown fox number %d jumps over the lazy dog and counts its steps carefully. "
for name, quant, setups in [
    ("Qwen3.5 0.8B", "Q8_0", [(4096, ["--n-gpu-layers", "0"]), (4096, []), (32768, [])]),
    ("granite 4.2 3b", "IQ4_XS", [(4096, []), (8192, [])]),
]:
    m = models[name]
    part = next(f for f in m["files"] if f["quant"] == quant)["parts"][0]
    path = get(f"https://huggingface.co/{m['repo']}/resolve/{m['revision']}/{part['path']}", part["path"].split("/")[-1], part["sha256"])
    for ctx, extra in setups:
        time.sleep(3)
        before, wired = vm()
        peak = [0.0]; stop = threading.Event()
        def watch():
            while not stop.wait(0.2): peak[0] = max(peak[0], vm()[0])
        thread = threading.Thread(target=watch, daemon=True); thread.start()
        log = open(os.path.join(work, "server.log"), "w+")
        start = time.time()
        p = subprocess.Popen([server, "--model", path, "--host", "127.0.0.1", "--port", "18099", "--parallel", "1", "--flash-attn", "on", "--jinja",
            "--ctx-size", str(ctx), "--cache-ram", "512", "--ctx-checkpoints", "4", *extra], stdout=log, stderr=log)
        up = False
        while time.time() - start < 60 and p.poll() is None and not up:
            try: up = urllib.request.urlopen("http://127.0.0.1:18099/health", timeout=2).status == 200
            except Exception: time.sleep(0.3)
        print(f"\n== {name} {quant} ctx {ctx} {extra}: ready {up} after {time.time()-start:.0f} s")
        if up:
            loaded, w = vm()
            speeds = []
            for i in range(4):
                long = "".join(text % (i * 1000 + j) for j in range(60))
                body = {"messages": [{"role": "user", "content": long + "How many foxes are there? Answer briefly."}], "max_tokens": 40}
                r = urllib.request.Request("http://127.0.0.1:18099/v1/chat/completions", json.dumps(body).encode(), {"Content-Type": "application/json"})
                try:
                    t = json.load(urllib.request.urlopen(r, timeout=45))["timings"]
                    speeds.append((t["prompt_n"], round(t["prompt_per_second"]), round(t["predicted_per_second"], 1)))
                except Exception as e:
                    speeds.append(repr(e)[:120])
                    break
            after, w2 = vm()
            cache = (m["cache_fixed"] + m["cache_per_token"] * ctx) / MIB
            print(f"model {part['bytes']/MIB:.0f} + cache {cache:.0f} MiB; used: before {before:.0f}, loaded +{loaded-before:.0f}, after 5 chats +{after-before:.0f}, peak +{peak[0]-before:.0f}; wired +{w2-wired:.0f}")
            print(f"beside model and cache: loaded {loaded-before-part['bytes']/MIB-cache:.0f}, peak {peak[0]-before-part['bytes']/MIB-cache:.0f} MiB")
            print("footprint:", re.findall(r"(?:phys_footprint\S*|Footprint):\s*[\d.]+ \w+", subprocess.run(["footprint", str(p.pid)], capture_output=True, text=True, timeout=20).stdout)[:3])
            print("rss:", subprocess.run(["ps", "-o", "rss=", "-p", str(p.pid)], capture_output=True, text=True).stdout.strip(), "KiB")
            print("speeds (prompt tokens, read/s, write/s):", speeds)
        p.kill(); p.wait(); stop.set(); thread.join()
        log.seek(0); lines = log.read().splitlines()
        for line in lines:
            if re.search(r"buffer size|offloaded|recommendedMax|GPU name|fit|error|fail", line): print("  ", line[-170:])
