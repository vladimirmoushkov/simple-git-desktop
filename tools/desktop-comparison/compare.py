"""One disposable hosted VM per fixture. Publish timing samples only.

Simple Git Desktop emits its own presented-frame events. GitHub Desktop runs from
the unmodified release, in split view. A local observer watches the fixture rows,
then records the next animation frame and a task just after that callback.
"""

import contextlib
import json
import os
import statistics
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

import psutil
from websockets.sync.client import connect

if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or sys.platform != "win32":
    raise SystemExit("Use the disposable Windows benchmark job")
script = Path(__file__).resolve().parent
root = Path(os.environ["RUNNER_TEMP"]) / "trials"
os.chdir(root)

for d in ["home", "home/tmp", "home/AppData/Local", "home/AppData/Roaming"]:
    (root / d).mkdir(parents=True, exist_ok=True)
cfg = root / "home/.gitconfig"
if not cfg.exists():
    cfg.write_text(
        "[user]\n name = Alex Morgan\n email = alex@example.com\n[core]\n autocrlf = false\n[credential]\n helper =\n",
        encoding="utf-8",
    )


def now():
    return time.time_ns() / 1e6


def report(*items):
    print(time.strftime("%H:%M:%S"), *items, flush=True)


def write(dest, obj):
    dest.write_text(json.dumps(obj, indent=2), encoding="utf-8")


class Host:
    def __init__(self, mode, tier, label):
        self.mode, self.tier, self.label = mode, tier, label
        self.profile = root / "profile"
        self.profile.mkdir(exist_ok=True)
        self.results = {"tier": tier, "app": mode}
        self.ws = None
        self.seq = 0

    def __enter__(self):
        args = [
            "pwsh.exe",
            "-NoProfile",
            "-File",
            str(script / "host.ps1"),
            "-Mode",
            self.mode,
            "-Tier",
            self.tier,
            "-Label",
            self.label,
        ]
        self.p = subprocess.Popen(
            args,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            creationflags=subprocess.CREATE_NO_WINDOW,
            text=True,
        )
        line = self.p.stdout.readline().strip()
        if not line.startswith("START "):
            raise RuntimeError("private launch unavailable " + line[:80] + " " + self.p.stderr.read()[:350])
        _, utc, pid = line.split()
        self.start = int(utc)
        self.results["launch"] = self.start
        self.proc = psutil.Process(int(pid))
        if self.mode not in ("stable", "rc1"):
            try:
                self.attach()
            except Exception:
                self.__exit__(*sys.exc_info())
                raise
        return self

    def attach(self):
        path = self.profile / "DevToolsActivePort"
        local = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        deadline = time.monotonic() + 45
        seen = "new profile"
        while time.monotonic() < deadline and self.proc.is_running():
            if path.exists() and path.stat().st_mtime * 1000 >= self.start - 10:
                try:
                    port = int(path.read_text().splitlines()[0])
                    public = "http://127.0.0.1:" + str(port)
                    seen = "private profile started"
                    with local.open(public + "/json/list", timeout=1) as r:
                        tabs = json.load(r)
                    tab = next(
                        (
                            x
                            for x in tabs
                            if x["type"] == "page"
                            and x["url"].startswith("file:")
                            and "/resources/app/" in x["url"].replace("\\", "/").lower()
                        ),
                        None,
                    )
                    if tab is not None:
                        parsed = urllib.parse.urlparse(tab["webSocketDebuggerUrl"])
                        assert parsed.hostname in ("127.0.0.1", "localhost") and parsed.port == port
                        self.ws = connect(
                            "ws://127.0.0.1:" + str(port) + parsed.path,
                            proxy=None,
                            open_timeout=3,
                            close_timeout=2,
                            max_size=1048576,
                        )
                        self.results["attached"] = now() - self.start
                        return
                    seen = str([(tab["type"], urllib.parse.urlparse(tab["url"]).scheme) for tab in tabs][:3])
                except (ValueError, IndexError, OSError):
                    pass
            time.sleep(0.015)
        raise RuntimeError("No private measurement page: " + seen)

    def call(self, op, props):
        self.seq += 1
        self.ws.send(json.dumps(dict(id=self.seq, method=op, params=props)))
        while True:
            d = json.loads(self.ws.recv(timeout=65))
            if d.get("id") == self.seq:
                break
        if "error" in d:
            raise RuntimeError(d["error"]["message"][:160])
        r = d["result"]
        if "exceptionDetails" in r:
            raise RuntimeError(
                r["exceptionDetails"].get("exception", {}).get("description", "js exception")[:200]
            )
        return r.get("result", {}).get("value")

    def js(self, expr):
        return self.call("Runtime.evaluate", dict(expression=expr, awaitPromise=True, returnByValue=True))

    def mem(self):
        ps = [self.proc] + self.proc.children(recursive=True)
        m = []
        for p in ps:
            try:
                if p.name().lower() == "githubdesktop.exe":
                    m.append(p.memory_info().private / 1048576)
            except psutil.NoSuchProcess:
                pass
        return round(sum(m), 1), len(m)

    def __exit__(self, typ, val, tb):
        if self.ws:
            with contextlib.suppress(Exception):
                self.js("setTimeout(()=>window.close(),0);true")
                time.sleep(0.2)
                self.ws.close()
        if self.mode not in ("stable", "rc1"):
            with contextlib.suppress(Exception):
                self.p.stdin.write("done\n")
                self.p.stdin.flush()
        out, err = self.p.communicate(timeout=420)
        if self.p.returncode != 0:
            raise RuntimeError("host error " + str(self.p.returncode) + " " + err[:320])
        stop = [l for l in out.splitlines() if l.startswith("STOP ")]
        if stop:
            _, natural, cpu = stop[-1].split()
            self.results["cpu"] = round(float(cpu.replace(",", ".")), 1)
            self.results["closed"] = natural == "True"


def prepare(tier):
    # Use a new, signed-out profile for this generated fixture only.
    with Host("setup", tier, "first-launch") as h:
        wait_value(h, "!!document.querySelector('#welcome')", 30)
        h.js(
            "localStorage.setItem('show-side-by-side-diff','1'); localStorage.setItem('has-shown-welcome-flow','1')"
        )
        time.sleep(2)
    with Host("open", tier, "add-repo") as h:
        wait_value(h, "!!document.querySelector('#add-existing-repository,#repository')", 30)
        if h.js("!!document.querySelector('#add-existing-repository')"):
            expected = json.dumps(str(root / "fixture" / "repo"))
            wait_value(
                h,
                "[...document.querySelectorAll('#add-existing-repository input')].some(e=>e.value.toLowerCase()===("
                + expected
                + ").toLowerCase())",
            )
            h.js("document.querySelector('#add-existing-repository button[type=submit]:enabled').click()")
        wait_value(
            h,
            "!!document.querySelector('.side-by-side-diff .row .content,.side-by-side-diff .row .content-wrapper')",
            45,
        )
        time.sleep(1)


def wait_value(h, expression, timeout=10):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        v = h.js(expression)
        if v:
            return v
        time.sleep(0.04)
    raise RuntimeError("No matching fixture UI for " + expression[:65])


def position(h, expr, tries=0):
    p = h.js(
        """(async()=>{
    let el="""
        + expr
        + """;
    if(!el)return null;
    el.scrollIntoView({block:'center'});
    await new Promise(r=>setTimeout(r,250));
    await new Promise(r=>requestAnimationFrame(r));
    el="""
        + expr
        + """;
    if(!el)return null;
    const box=el.getBoundingClientRect();
    const x=box.x+box.width*.52,y=box.y+box.height*.52;
    const at=document.elementFromPoint(x,y);
    if(!at||!el.contains(at)||at.closest('label,input,[role=checkbox]'))return ['miss',el.className,x,y,at?.tagName,at?.className,at?.parentNode?.className,el.closest('.list-item')?.className];
    return [x,y]
    })()"""
    )
    if not p and "#repository-sidebar .file" in expr and not tries:
        h.js(
            "document.querySelector('#repository-sidebar .ReactVirtualized__Grid').scrollTop="
            + ("0" if "Valvevalve050" in expr else "2000")
        )
        time.sleep(0.2)
        return position(h, expr, 1)
    if not p or p[0] == "miss":
        raise RuntimeError("Target not visible: " + expr[-44:] + str(p))
    return p


def arm(h, kind, old="", initial=False):
    code = (
        """(()=>{
      const now=()=>performance.timeOrigin+performance.now();
      const lines=()=>document.querySelector('.side-by-side-diff .row:not(.hunk-info) .content,.side-by-side-diff .row:not(.hunk-info) .content-wrapper');
      const sig=()=>[...document.querySelectorAll('.side-by-side-diff [role=row]')].slice(0,5).map(x=>x.innerText).join('|').slice(0,2000);
      window.benchSig=sig;
      const previous="""
        + json.dumps(old)
        + """;
      const what="""
        + json.dumps(kind)
        + """;
      function ready(){
        if(what==='history')return document.querySelector('#commit-list .commit .info')?'commit':null;
        if(what==='rewrite' && document.querySelector('.panel.large-diff'))return 'prompt';
        if(!lines())return null;
        if(previous && sig()===previous)return null;
        return 'rows'
      }
      window.benchResult=new Promise(resolve=>{
        function armAfter(start){
          let complete=false;
          function confirm(already){
            if(complete)return;
            let response=ready();
            if(!response)return;
            complete=true;
            ob.disconnect();
            const appeared=now();
            requestAnimationFrame(()=>{
              const stamp=now();
              const ch=new MessageChannel();
              ch.port1.onmessage=()=>{
                const result={start,appeared,frame:stamp,end:now(),response,already};
                ch.port1.close();ch.port2.close();
                resolve(result);
              };
              ch.port2.postMessage(null);
            })
          }
          const ob=new MutationObserver(()=>confirm(false));
          ob.observe(document,{subtree:true,childList:true,characterData:true});
          confirm(true);
          setTimeout(()=>{if(!complete){ob.disconnect();resolve({error:'no rows'})}},20000);
        }
        if("""
        + json.dumps(initial)
        + """) armAfter(0);
        else window.addEventListener('mousedown',()=>armAfter(now()),{once:true,capture:true});
        setTimeout(()=>resolve({error:'input absent'}),22000);
      });
      return [document.readyState,devicePixelRatio,document.visibilityState]
    })()"""
    )
    return h.js(code)


def finish(h, key):
    res = h.js("window.benchResult")
    if not res or "error" in res:
        raise RuntimeError(str((key, res)))
    start = res["start"] or h.start
    r = {k: round(res[k] - start, 2) for k in ("appeared", "frame", "end")}
    r.update(response=res["response"], already=res["already"])
    h.results.setdefault(key, []).append(r)
    return r


def click(h, expr, kind, old=""):
    p = position(h, expr)
    x, y = p
    arm(h, kind, old)
    for event in ("mousePressed", "mouseReleased"):
        h.call(
            "Input.dispatchMouseEvent",
            dict(
                type=event, x=x, y=y, button="left", clickCount=1, buttons=1 if event == "mousePressed" else 0
            ),
        )
    return finish(h, kind)


names = [
    "Valvevalve050.cs",
    "Readingtarget091.cs",
    "Schedulesensor036.cs",
    "Reportreport001.json",
    "Eveningforecast048.cs",
    "Orchardvalve096.ts",
    "Eveningseason064.cs",
    "Moistureretry053.cs",
    "Treetarget061.cs",
    "Moisturesensor064.ts",
    "Schedulewater028.cs",
]


def github(tier, label):
    with Host("gh", tier, label) as h:
        # Electron advertises the target before it swaps out its initial blank document.
        # Subscribe in the app document. The timer still starts before process creation.
        wait_value(h, "!!document.querySelector('#desktop-app-container')", 30)
        h.results["meta"] = arm(h, "startup", initial=True)
        started = finish(h, "startup")
        if started["already"]:
            report("First rows already present at attachment", label)
        h.results["view"] = h.js(
            "[devicePixelRatio,innerWidth,innerHeight,document.visibilityState,document.querySelector('.side-by-side-diff-container')?.className]"
        )
        wait = max(0, (h.start + started["end"] + 500 - now()) / 1000)
        time.sleep(wait)
        h.results["memory"], h.results["processes"] = h.mem()
        h.results["sampleDelay"] = round(now() - h.start - started["end"], 1)
        time.sleep(0.48)
        if tier != "changes":
            click(h, "document.querySelector('#history-tab')", "history")
            time.sleep(1)
            if tier == "large":
                target = "[...document.querySelectorAll('#commit-list .commit')].find(e=>e.innerText.includes('bench: rewrite 60k-line file'))"
                wait_value(h, "!!(" + target + ")")
                prev = h.js("window.benchSig()")
                r = click(h, target, "rewrite", prev)
                if r["response"] == "prompt":
                    time.sleep(0.25)
                    if h.js("!!document.querySelector('.panel.large-diff button')"):
                        click(h, "document.querySelector('.panel.large-diff button')", "show")
                assert h.js(
                    "!!document.querySelector('#commit-list .list-item.selected .commit')?.innerText.includes('bench: rewrite 60k-line file')"
                )
                time.sleep(1.5)
            # Always leave the profile in Changes for the next process.
            h.js("document.querySelector('#changes-tab').click()")
            time.sleep(0.5)
        else:
            # Same tracked unstaged rows as file_select in crates/sgd_app/src/bench.rs.
            for name in names[1:] + names[:1]:
                p = (
                    "[...document.querySelectorAll('#repository-sidebar .file')].find(e=>e.textContent.includes("
                    + json.dumps(name)
                    + "))"
                )
                prior = h.js("window.benchSig()")
                if not prior:
                    raise RuntimeError("Missing prior diff")
                click(h, p, "change", prior)
                assert h.js(
                    "document.querySelector('.list-item.selected .file')?.textContent.includes("
                    + json.dumps(name)
                    + ")"
                )
                time.sleep(0.35)
    return h.results


def native(tier, label, app):
    with Host(app, tier, label) as h:
        fn = root / label / "trace.jsonl"
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            data = fn.read_text(encoding="utf-8-sig")
            rows = [
                json.loads(line)
                for line in data.splitlines()
                if '"ev":"first"' in line and line.endswith("}")
            ]
            if rows:
                break
            if not h.proc.is_running():
                raise RuntimeError("Application closed before first diff")
            time.sleep(0.005)
        if not rows:
            raise RuntimeError("No initial diff")
        first = rows[0]["utc"]
        time.sleep(max(0, (first + 500 - now()) / 1000))
        h.results["memory"] = round(h.proc.memory_info().private / 1048576, 1)
        h.results["processes"] = 1
        h.results["sampleDelay"] = round(now() - first, 1)
    events = [json.loads(l) for l in fn.read_text(encoding="utf-8-sig").splitlines()]
    assert any(e["ev"] == "end" for e in events) and not any(e["ev"] in ("error", "timeout") for e in events)
    actions = {e["id"]: e for e in events if e["ev"] == "action"}
    for e in events:
        if e["ev"] == "first":
            key = (
                "startup"
                if e["id"] == "startup"
                else {
                    "history.enter": "history",
                    "changes.selectFile": "change",
                    "largeDiff.select": "rewrite",
                }.get(actions[e["id"]]["name"])
            )
            if key:
                t = h.start if key == "startup" else actions[e["id"]]["utc"]
                h.results.setdefault(key, []).append({"end": round(e["utc"] - t, 2)})
        if e["ev"] == "frame" and e.get("phase") == "idle-raf":
            h.results["idleFrameMs"] = e["median"]
        if e["ev"] == "done" and e.get("id") in actions and actions[e["id"]]["name"] == "refresh":
            h.results.setdefault("refresh", []).append({"end": round(e["utc"] - actions[e["id"]]["utc"], 2)})
    return h.results


def measure(tier, app, run):
    label = f"{tier}-{run:02d}-{app}"
    time.sleep(1)
    item = github(tier, label) if app == "gh" else native(tier, label, app)
    expected = {"startup": 1}
    if tier == "medium":
        expected["history"] = 1
    if tier == "large":
        expected["rewrite"] = 1
    if tier == "changes":
        expected["change"] = 11
    if tier == "refresh":
        expected["refresh"] = 5
    for name, count in expected.items():
        values = [e["end"] for e in item[name]]
        if len(values) != count or min(values) < 0:
            raise ValueError((label, name, values))
        report(label, name, statistics.median(values))
    item["run"] = run
    return item


def series(tier, samples):
    # Rotate first position equally among three apps and reverse the order
    # every other block. Refresh has no equivalent action on the third app.
    apps = ["stable", "rc1"] if tier == "refresh" else ["stable", "rc1", "gh"]
    for i in range(13):
        if len(apps) == 2:
            order = apps if i % 2 else apps[::-1]
        else:
            rot = (i - 1) % 3
            order = apps[rot:] + apps[:rot]
            if ((i - 1) // 3) % 2:
                order = order[::-1]
        for app in order:
            sample = measure(tier, app, i)
            if i:
                samples.append(sample)
                write(root / "samples.json", samples)


if __name__ == "__main__":
    tier = sys.argv[1]
    if tier not in ("medium", "changes", "large"):
        raise SystemExit("Unknown tier")
    prepare(tier)
    samples = []
    series(tier, samples)
    if tier == "medium":
        series("refresh", samples)
