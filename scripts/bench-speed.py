#!/usr/bin/env python3
"""The part of scripts/bench-speed.sh that runs inside scripts/headless.sh: serves the benchmarks
from this computer, starts one browser on them, and prints what it measured as "RESULT name value".
usage: bench-speed.py BROWSER TEST BENCHMARKS PROFILE [NUMBER]
BROWSER is "firefox", "chromium" or the path of R3DBrowser. TEST is prime, speedometer, jetstream,
startup or pages. NUMBER is Speedometer's iterations, or the starts or loads to take the median of."""
import functools, http.server, json, os, queue, signal, socket, statistics, subprocess, sys, threading, time, urllib.request

browser, test, benchmarks, profile = sys.argv[1:5]
number = int(sys.argv[5]) if len(sys.argv) > 5 else 0
events = queue.Queue()

# Added to each benchmark's page as it is served, the same for every browser: the page says when
# it is done, so nothing has to reach into a browser to read the score.
REPORT = {
    "/speedometer/index.html": """<script>setInterval(() => {
  const client = globalThis.benchmarkClient;
  if (!client || !client._hasResults || globalThis.sent) return;
  globalThis.sent = true;
  const score = client._metrics.Score;
  const times = Object.values(client._metrics).filter((m) => m.unit === "ms" && !m.name.startsWith("Iteration-")).map((m) => [m.name, m.mean]);
  const result = score ? { score: score.mean, delta: score.delta, times } : { error: "Speedometer failed" };
  fetch("/result", { method: "POST", body: JSON.stringify(result) });
}, 1000);</script>""",
    "/jetstream/index.html": """<script>setInterval(() => {
  const score = document.querySelector("#result-summary .score");
  if (globalThis.sent || (!score && globalThis.allIsGood !== false)) return;
  globalThis.sent = true;
  const result = score ? { score: parseFloat(score.textContent) } : { error: "JetStream failed" };
  fetch("/result", { method: "POST", body: JSON.stringify(result) });
}, 1000);</script>""",
}
# Says when it has been drawn.
PAINTED = """<!doctype html><title>Start</title><h1>Hello</h1><p>A page with next to nothing on it.<script>
new PerformanceObserver((list, observer) => { observer.disconnect(); fetch("/painted" + location.search); })
  .observe({ type: "paint", buffered: true });</script>"""


class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map, ".mjs": "text/javascript", ".js": "text/javascript", ".wasm": "application/wasm"}

    def log_message(self, *args):
        pass

    def answer(self, body, kind="text/html"):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/painted":
            events.put(("painted", self.path.split("?")[-1], time.monotonic()))
            self.answer(b"")
        elif path == "/start.html":
            self.answer(PAINTED.encode())
        elif path in REPORT:
            with open(benchmarks + path, "rb") as page:
                self.answer(page.read().replace(b"</head>", REPORT[path].encode() + b"</head>", 1))
        else:
            super().do_GET()

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path == "/result":
            events.put(("result", json.loads(body), time.monotonic()))
        self.answer(b"")  # JetStream also posts its details to /report, which nobody reads here.


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def wait(kind, seconds, match=None):
    """The next event of this kind, or the end of the run if it does not come."""
    end = time.monotonic() + seconds
    while True:
        try:
            event = events.get(timeout=max(0.1, end - time.monotonic()))
        except queue.Empty:
            sys.exit(f"{browser}: no {kind} within {seconds} s")
        if event[0] == kind and (match is None or event[1] == match):
            return event


firefox_dir, chromium_dir = profile + "/ff", profile + "/cr"
r3d_data = profile + "/data/r3dbrowser"
FIREFOX_PREFS = {
    "browser.aboutwelcome.enabled": False, "datareporting.policy.dataSubmissionEnabled": False,
    "termsofuse.bypassNotification": True, "browser.startup.homepage_override.mstone": "ignore",
    "browser.shell.checkDefaultBrowser": False, "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False, "app.update.auto": False,
}


def command(extra=()):
    """How this browser is started. Firefox and Chromium get a home of their own as well, so that
    neither can find a real profile."""
    if browser == "firefox":
        os.makedirs(firefox_dir, exist_ok=True)
        with open(firefox_dir + "/user.js", "w") as prefs:
            for name, value in FIREFOX_PREFS.items():
                prefs.write(f'user_pref("{name}", {json.dumps(value)});\n')
        return ["firefox", "--profile", firefox_dir, "--width", "1280", "--height", "900", *extra]
    if browser == "chromium":
        return ["chromium", *chromium_flags(), *extra]
    return [browser, *extra]


def chromium_flags():
    drawing = "--ozone-platform=wayland" if os.environ.get("BENCH_CARD") else "--disable-gpu"
    return [f"--user-data-dir={chromium_dir}", "--no-first-run", "--no-default-browser-check", drawing,
            "--hide-crash-restore-bubble", "--password-store=basic", "--window-size=1280,900"]


def environment():
    env = dict(os.environ)
    if browser in ("firefox", "chromium"):
        env["HOME"] = profile + "/home"
        os.makedirs(env["HOME"], exist_ok=True)
    return env


def start(*arguments):
    return subprocess.Popen(command(arguments), env=environment(), start_new_session=True,
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def stop(process):
    """Ends the browser started here and what it started. Nothing else runs in this sandbox."""
    for sign, patience in ((signal.SIGTERM, 10), (signal.SIGKILL, 5)):
        try:
            os.killpg(process.pid, sign)
        except ProcessLookupError:
            pass
        try:
            process.wait(patience)
        except subprocess.TimeoutExpired:
            continue
        time.sleep(1)
    # What a browser that was stopped leaves to find at its next start.
    for left in (firefox_dir + "/lock", firefox_dir + "/.parentlock", chromium_dir + "/SingletonLock",
                 chromium_dir + "/SingletonSocket", chromium_dir + "/SingletonCookie", r3d_data + "/session.json"):
        try:
            os.remove(left)
        except OSError:
            pass


def result(name, value):
    print(f"RESULT {name} {value}", flush=True)


def score(path, seconds):
    process = start(base + path)
    outcome = wait("result", seconds)[1]
    stop(process)
    if "error" in outcome:
        sys.exit(f"{browser}: {outcome['error']}")
    return outcome


def prime():
    """A browser that has run before: its first start is a special case in each of them, and
    R3DBrowser's fetches the ad filters."""
    process = start(base + "/start.html?prime")
    wait("painted", 120)
    if browser not in ("firefox", "chromium"):
        for _ in range(180):
            if os.path.exists(r3d_data + "/filters/lists"):
                break
            time.sleep(1)
        else:
            sys.exit("R3DBrowser: the ad filters did not arrive")
    time.sleep(15)
    stop(process)


def startup():
    cold, warm = [], []
    for n in range(number or 5):
        began = time.monotonic()
        process = start(f"{base}/start.html?cold{n}")
        cold.append(wait("painted", 120, f"cold{n}")[2] - began)
        time.sleep(4)
        # A link opened from another program while the browser runs.
        began = time.monotonic()
        second = start(f"{base}/start.html?warm{n}")
        warm.append(wait("painted", 120, f"warm{n}")[2] - began)
        # It has handed the address over and is gone, or soon will be.
        try:
            second.wait(10)
        except subprocess.TimeoutExpired:
            pass
        stop(process)
    result("cold-start-ms", round(statistics.median(cold) * 1000))
    result("warm-start-ms", round(statistics.median(warm) * 1000))


# The time from asking for a page to the end of its load event, as the page itself counts it.
LOADED = "performance.getEntriesByType('navigation')[0].loadEventEnd"
SEEN = "performance.getEntriesByName('first-contentful-paint')[0]?.startTime"


def marionette():
    """Firefox's own remote control: each message is its length, a colon, and JSON."""
    port = free_port()
    FIREFOX_PREFS["marionette.port"] = port
    process = subprocess.Popen([*command(), "--marionette"], env=environment(), start_new_session=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(120):
        try:
            link = socket.create_connection(("127.0.0.1", port))
            break
        except OSError:
            time.sleep(0.5)
    else:
        sys.exit("firefox: Marionette did not start")
    stream = link.makefile("rwb")

    def read():
        size = b""
        while (byte := stream.read(1)) != b":":
            size += byte
        return json.loads(stream.read(int(size)))

    def call(name, **parameters):
        message = json.dumps([0, 1, name, parameters]).encode()
        stream.write(str(len(message)).encode() + b":" + message)
        stream.flush()
        _, _, error, answer = read()
        if error:
            sys.exit(f"firefox: {name}: {error}")
        return answer.get("value") if isinstance(answer, dict) else answer

    read()
    call("WebDriver:NewSession")
    load = lambda url: call("WebDriver:Navigate", url=url)
    run = lambda script: call("WebDriver:ExecuteScript", script="return " + script, args=[])
    return process, load, run


def chromedriver():
    port = free_port()
    driver = subprocess.Popen(["chromedriver", f"--port={port}"], env=environment(), start_new_session=True,
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def call(path, **body):
        request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", json.dumps(body).encode(), {"Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=120) as answer:
            return json.load(answer)["value"]

    for _ in range(60):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/status", timeout=2)
            break
        except OSError:
            time.sleep(0.5)
    options = {"binary": "/usr/bin/chromium", "args": chromium_flags()}
    session = call("/session", capabilities={"alwaysMatch": {"goog:chromeOptions": options}})["sessionId"]
    load = lambda url: call(f"/session/{session}/url", url=url)
    run = lambda script: call(f"/session/{session}/execute/sync", script="return " + script, args=[])
    return driver, load, run


def pages(addresses):
    """Loads each page several times: the first with nothing kept from before, the rest as a
    visit to a site seen before."""
    process, load, run = marionette() if browser == "firefox" else chromedriver()
    for n, address in enumerate(addresses):
        times, seen = [], []
        for _ in range(number or 5):
            load(address)
            for _ in range(100):
                if (took := run(LOADED)) > 0:
                    break
                time.sleep(0.1)
            times.append(took)
            seen.append(run(SEEN) or 0)
            load("about:blank")
        result(f"page{n}-first-ms", round(times[0]))
        result(f"page{n}-again-ms", round(statistics.median(times[1:])))
        result(f"page{n}-first-seen-ms", round(seen[0]))
        result(f"page{n}-again-seen-ms", round(statistics.median(seen[1:])))
    stop(process)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Handler, directory=benchmarks))
threading.Thread(target=server.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{server.server_port}"
if test == "prime":
    prime()
elif test == "speedometer":
    outcome = score(f"/speedometer/index.html?startAutomatically=true&iterationCount={number or 10}", 2400)
    result("speedometer", round(outcome["score"], 2))
    result("speedometer-spread", round(outcome["delta"], 2))
    if os.environ.get("BENCH_VERBOSE"):
        for name, took in outcome["times"]:
            result("ms:" + name.replace(" ", "-"), round(took, 2))
elif test == "jetstream":
    result("jetstream", score("/jetstream/index.html?report=true", 2400)["score"])
elif test == "startup":
    startup()
elif test == "pages":
    pages(sys.argv[6:])
else:
    sys.exit(f"no test {test}")
