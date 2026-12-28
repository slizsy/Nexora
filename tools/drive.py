"""Uses the real app on an invisible desktop, with its own settings: python tools/drive.py path/to/Nexora.exe empty-folder some.png some.mp4
Instant Replay stays off, so nothing is recorded."""
import ctypes as C, ctypes.wintypes as W, json, os, sys, time
from pathlib import Path
u, k, ps = C.WinDLL("user32", use_last_error=True), C.WinDLL("kernel32", use_last_error=True), C.WinDLL("psapi")
u.CreateDesktopW.restype = W.HANDLE
u.CreateDesktopW.argtypes = [W.LPCWSTR, C.c_void_p, C.c_void_p, W.DWORD, W.DWORD, C.c_void_p]
u.SetThreadDesktop.argtypes = [W.HANDLE]
u.FindWindowW.restype = W.HWND
u.PostMessageW.argtypes = [W.HWND, W.UINT, C.c_size_t, C.c_ssize_t]
u.IsWindowVisible.argtypes = [W.HWND]
class SI(C.Structure):
    _fields_ = [("cb", W.DWORD), ("r", W.LPWSTR), ("desk", W.LPWSTR), ("t", W.LPWSTR), ("n", W.DWORD * 8), ("sw", W.WORD), ("c2", W.WORD), ("p", C.c_void_p), ("h", W.HANDLE * 3)]
class PI(C.Structure):
    _fields_ = [("p", W.HANDLE), ("t", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]
class MEM(C.Structure):
    _fields_ = [("cb", W.DWORD), ("f", W.DWORD)] + [(n, C.c_size_t) for n in ("peak", "ws", "a", "b", "c", "d", "pf", "ppf", "private")]
exe, tmp = str(Path(sys.argv[1]).resolve()), Path(sys.argv[2]).resolve()
sf = tmp / "Nexora" / "settings.json"; sf.parent.mkdir(parents=True, exist_ok=True)
sf.write_text(json.dumps({"replay_on": False, "replay_secs": 120, "folder": str(tmp / "caps")}))
os.environ["APPDATA"] = str(tmp)
os.environ["NEXORA_TEST"] = "1"  # filters must not color the real screen
game = tmp / "caps" / "Some game"; game.mkdir(parents=True, exist_ok=True)
if len(sys.argv) > 4: (game / "a.png").write_bytes(Path(sys.argv[3]).read_bytes()); time.sleep(.05); (game / "b.mp4").write_bytes(Path(sys.argv[4]).read_bytes())
desk = u.CreateDesktopW("NexoraTest", None, None, 0, 0x10000000, None)
assert desk and u.SetThreadDesktop(desk)
def start(args=""):
    si, pi = SI(), PI(); si.cb = C.sizeof(si); si.desk = "NexoraTest"
    assert k.CreateProcessW(exe, C.create_unicode_buffer(f'"{exe}" {args}'), None, None, False, 0, None, None, C.byref(si), C.byref(pi)); return pi
def cpu(p):
    t = [W.FILETIME() for _ in range(4)]; k.GetProcessTimes(W.HANDLE(p.p), *map(C.byref, t)); return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) for x in t[2:]) / 1e7
def mb(p):
    m = MEM(); m.cb = C.sizeof(m); ps.GetProcessMemoryInfo(W.HANDLE(p.p), C.byref(m), m.cb); return m.ws / 1e6, m.private / 1e6
def alive(p): return k.WaitForSingleObject(W.HANDLE(p.p), 0) == 258
bad = []
def check(name, ok): print("ok  " if ok else "FAIL", name); ok or bad.append(name)
t0 = time.perf_counter(); app = start(); h = None
while not h and time.perf_counter() - t0 < 5: h = u.FindWindowW("NexoraMenu", None); time.sleep(.002)
print(f"window after {(time.perf_counter() - t0) * 1000:.0f} ms"); time.sleep(4.5)
check("runs", alive(app)); check("menu starts hidden", not u.IsWindowVisible(h))
c = cpu(app); time.sleep(5); print(f"idle: {(cpu(app) - c) / 5 * 100:.3f}% of one core, memory {mb(app)[0]:.0f} MB in use, {mb(app)[1]:.0f} MB private")
S = C.c_uint(); dpi = u.GetDpiForWindow; dpi.argtypes = [W.HWND]; s = dpi(h) / 96
post = lambda m, w=0, l=0: u.PostMessageW(h, m, w, l)
xy = lambda x, y: int(y * s) << 16 | int(x * s)
def click(x, y): post(0x200, 0, xy(x, y)); time.sleep(.05); post(0x202, 0, xy(x, y)); time.sleep(.45)
def key(v): post(0x100, v); time.sleep(.1)
def rect0(): r = W.RECT(); u.GetWindowRect.argtypes = [W.HWND, C.c_void_p]; u.GetWindowRect(h, C.byref(r)); return (r.bottom - r.top) / s
read = lambda: json.loads(sf.read_text())
OPEN = 0x8003
post(OPEN); time.sleep(.6); check("opens", u.IsWindowVisible(h))
GEAR, BACK = 440, 28
row = lambda n, heads=0: 56 + 44 * heads + 64 * n + 32
click(GEAR, 28); click(200, row(0))                   # settings, video
click(512 - 30, row(3)); check("length goes up", read().get("replay_secs") == 180)
for _ in range(5): key(0x28)
key(0x25); check("arrow keys change a choice", read().get("fps") == 30)
click(512 - 30, row(2)); check("screenshot size changes", read()["shot_height"] == 720)
click(512 - 30, row(1)); time.sleep(.6); check("video size changes, and the quality with it", read()["video_height"] == 720 and read()["mbps"] < 30)
click(BACK, 28); click(200, row(4))                   # statistics
click(512 - 30, row(1)); check("statistics become a row", read()["stats_layout"] == 1)
click(188 + 13 + 26 * 3, row(5) - 0); check("their color changes", read()["stats_color"] >= 1)
post(0x20A, (-3000 & 0xffff) << 16); time.sleep(.5); n = len(read()["stats_items"]); click(200, 1040 / 1080 * rect0()); check("another reading is added", len(read()["stats_items"]) != n)
click(BACK, 28); click(200, row(6)); time.sleep(.2); check("help opens", alive(app))
click(BACK, 28); click(200, row(5))                   # look
click(480, row(0, 1)); check("white and dark switch", read()["light"] is True)
click(218 + 15 + 60, row(1, 1)); check("color changes", read()["accent"] == 2)
click(BACK, 28); click(200, row(3))                   # filters
post(0x200, 0, xy(326, row(2, 1))); post(0x201, 1, xy(326, row(2, 1)))
for x in range(326, 440, 6): post(0x200, 1, xy(x, row(2, 1))); time.sleep(.01)
post(0x202, 0, xy(432, row(2, 1))); time.sleep(.3)
f = read()["filter"]; check("slider drags to the end and turns the filter on", f["bright"] == 1 and read()["filter_on"])
click(512 - 30, row(1)); check("preset replaces it", read()["filter"]["vivid"] == .5 and read()["filter"]["bright"] == 0)
click(BACK, 28); click(200, row(2))                   # shortcuts
click(400, row(2, 1)); post(0x100, 0x41); time.sleep(.2); check("a plain letter is refused", read()["keys"]["record"]["vk"] != 0x41)
post(0x100, 0x76); time.sleep(.2); check("F7 is taken as the new key", read()["keys"]["record"]["vk"] == 0x76)
click(400, row(3, 1)); post(0x100, 0x2E); time.sleep(.2); check("delete clears one", read()["keys"]["save"]["vk"] == 0)
click(400, row(4, 1)); key(0x1B); check("escape only cancels", u.IsWindowVisible(h) and read()["keys"]["replay"]["vk"] == 0x79)
post(0x20A, (-480 & 0xffff) << 16); time.sleep(.3)
key(0x1B); time.sleep(.4); check("escape goes back first", u.IsWindowVisible(h))
key(0x1B); time.sleep(.4)
# the mixer shows the real programs, so it's only opened and never touched
click(200, 56 + 64 + 90 + 17 + 64 * 4 + 17 + 64 + 32 - 0); time.sleep(.5); check("the mixer opens", alive(app))
c = cpu(app); time.sleep(2); print(f"mixer open: {(cpu(app) - c) / 2 * 100:.1f}% of one core")
key(0x1B); time.sleep(.4)
click(200, row(0)); time.sleep(.6)                    # gallery: the clip is first, then the picture
top = 56 + 60 + 44
click(262 + 210, top + 127 + 20); check("one click on the bin only asks", (game / "a.png").exists())
click(24 + 206, top + 20); check("the star makes a favorite", [Path(f).name for f in read()["favorites"]] == ["b.mp4"])
u.GetWindowRect.argtypes = [W.HWND, C.c_void_p]
v = u.FindWindowW("NexoraView", None)
def rect(): r = W.RECT(); u.GetWindowRect(v, C.byref(r)); return r.right - r.left, r.bottom - r.top
click(24 + 100, top + 60); time.sleep(.8); beside = rect()
check("a click opens the player next to the menu", u.IsWindowVisible(v) and u.IsWindowVisible(h) and beside[0] > 300)
u.SendMessageW.argtypes = [W.HWND, W.UINT, C.c_size_t, C.c_ssize_t]
check("a click on the player leaves the keyboard with the menu", u.SendMessageW(v, 0x21, h, 0x0201 << 16 | 1) == 3)
def vclick(x, y):
    for m in (0x200, 0x201, 0x202): u.PostMessageW(v, m, 0, xy(x, y)); time.sleep(.03)
    time.sleep(.35)
W_, H_ = beside[0] / s, beside[1] / s
for x, y in [(W_ / 2, 62), (8, H_ / 2), (W_ - 8, H_ / 2), (W_ / 2, H_ - 100), (W_ * .3, H_ - 71), (W_ * .8, H_ - 71), (W_ / 2, H_ / 2), (W_ / 2, H_ / 2), (W_ / 2 - 48, H_ - 30), (W_ / 2 + 48, H_ - 30), (W_ / 2 - 48, H_ - 30)]:
    vclick(x, y)
    if not (u.IsWindowVisible(v) and u.IsWindowVisible(h)): check(f"a click at {x:.0f},{y:.0f} doesn't close anything", False); break
else: check("clicking all over the player closes nothing", True)
if rect() != beside: key(0x46); time.sleep(.3)
c = cpu(app); time.sleep(2); print(f"playing: {(cpu(app) - c) / 2 * 100:.1f}% of one core, {mb(app)[0]:.0f} MB in use")
key(0x46); time.sleep(.3); check("F goes fullscreen", rect()[0] > beside[0])
key(0x20); time.sleep(.3); c = cpu(app); time.sleep(1.5); print(f"paused: {(cpu(app) - c) / 1.5 * 100:.1f}% of one core")
key(0x27); key(0x25); key(0x20); key(0x1B); time.sleep(.3); check("escape leaves fullscreen", rect() == beside and u.IsWindowVisible(v))
key(0x22); time.sleep(.4); check("page down shows the next one", u.IsWindowVisible(v) and alive(app))
key(0x1B); time.sleep(.3); check("escape closes the player, not the menu", not u.IsWindowVisible(v) and u.IsWindowVisible(h))
time.sleep(.5); print(f"after watching: {mb(app)[0]:.0f} MB in use")
key(0x1B); time.sleep(.4); key(0x1B); time.sleep(.5); check("then closes", not u.IsWindowVisible(h))
post(OPEN); time.sleep(.6); click(52 + 60, 56 + 64 + 40); time.sleep(.6); check("the strip on the main page opens one too", u.IsWindowVisible(v))
u.PostMessageW(h, 0x312, 0, 0); time.sleep(.5); check("the menu shortcut closes everything", not u.IsWindowVisible(v) and not u.IsWindowVisible(h))
u.PostMessageW(h, 0x312, 6, 0); time.sleep(1.5); check("statistics turn on", read()["stats"] and alive(app))
c = cpu(app); time.sleep(3); print(f"statistics on: {(cpu(app) - c) / 3 * 100:.2f}% of one core")
u.PostMessageW(h, 0x312, 6, 0); time.sleep(.5); check("and off", not read()["stats"])
m0 = mb(app)[1]
for i in range(20):
    post(OPEN); time.sleep(.06 + i % 5 * .05); post(0x100, 0x1B); time.sleep(.05 + i % 3 * .12)
time.sleep(.6); check("survives being opened and closed 20 times", alive(app)); check("ends hidden", not u.IsWindowVisible(h))
print(f"memory after that: {mb(app)[1] - m0:+.1f} MB"); check("doesn't leak", mb(app)[1] - m0 < 15)
post(OPEN); time.sleep(.6); c = cpu(app); time.sleep(3); print(f"menu open, nothing moving: {(cpu(app) - c) / 3 * 100:.3f}% of one core")
q = start("--quit"); time.sleep(1.5); check("--quit stops it", not alive(app))
if alive(app): k.TerminateProcess(W.HANDLE(app.p), 1)
sys.exit(bool(bad))
