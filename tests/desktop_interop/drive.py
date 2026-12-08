"""Drives the desk's Desktop page in Chrome against the Rust test agent, over the Chrome
DevTools Protocol with trusted input: two taps, offer and answer through the desk, ICE to
the ICE-lite agent, sign-off (a virtual-authenticator passkey, or DEV_ASSERT on a dev-none
desk), the picture, a click and three keys shown on the page at once, a tap ringed where it
landed, the 30 s link test reaching the agent's log, Extend (a fresh passkey touch), a
network drop until the browser calls the connection failed that comes back to the same
session, and Close.

Writes ``result.json`` and screenshots into the run folder and exits 0 only when every step
passed.

usage: drive.py <run-dir> [dev-none]
"""

from __future__ import annotations

import asyncio
import base64
import json
import subprocess
import sys
import urllib.request
from pathlib import Path
from typing import Any

import websockets

RUN = Path(sys.argv[1])
DEV = len(sys.argv) > 2 and sys.argv[2] == "dev-none"
URL = "https://localhost:18481/machine/desktop"
SHOTS = RUN / "shots"
PC = "100.64.0.1"

STATE = """(() => { const t = id => (document.getElementById(id) || {}).textContent;
  const v = document.getElementById('dsk-video');
  return {state: t('dsk-state'), msg: t('dsk-msg-text'), who: t('dsk-who'), note: t('dsk-note'),
    bar: (document.getElementById('dsk-bar') || {dataset: {}}).dataset.s,
    w: v && v.videoWidth, h: v && v.videoHeight}; })()"""

STATS = """(async () => { const r = []; const pc = window.__pc; if (!pc) return [];
  (await pc.getStats()).forEach(s => { if (['candidate-pair', 'local-candidate',
    'remote-candidate', 'inbound-rtp'].includes(s.type)) r.push(s); }); return r; })()"""

# The decoded picture's colour at (fx, fy), and how many bright pixels the scancode strip
# under the test picture's blocks holds.
PIXELS = """(() => { const v = document.getElementById('dsk-video');
  const c = document.createElement('canvas'); c.width = v.videoWidth; c.height = v.videoHeight;
  const g = c.getContext('2d'); g.drawImage(v, 0, 0);
  const p = g.getImageData(Math.floor(c.width * %f), Math.floor(c.height * %f), 1, 1).data;
  const s = g.getImageData(0, Math.floor(c.height * 0.74), Math.floor(c.width * 0.5),
    Math.floor(c.height * 0.12)).data;
  let n = 0; for (let i = 0; i < s.length; i += 4) n += s[i] > 128 ? 1 : 0;
  return {block: [p[0], p[1], p[2]], strip: n}; })()"""

# What the page shows of the typed keys, and the tap ring, before the picture catches up.
ECHO = """(() => { const e = document.getElementById('dsk-echo');
  return e.hidden ? null : e.textContent; })()"""
# Where the ring's centre is and where the cursor's corner is, both on the page.
RING = """(() => { const e = document.getElementById('dsk-tap'); if (e.hidden) return null;
  const r = e.getBoundingClientRect();
  const c = document.getElementById('dsk-cursor').getBoundingClientRect();
  return {ring: [r.x + r.width / 2, r.y + r.height / 2], cursor: [c.x, c.y]}; })()"""

# A read-only handle on the page's peer connection, for getStats and its configuration.
HOOK = """(() => { const P = window.RTCPeerConnection;
  window.RTCPeerConnection = function (c) { const pc = new P(c); window.__pc = pc;
    window.__config = JSON.stringify(c); return pc; };
  window.RTCPeerConnection.prototype = P.prototype; })();"""


class CDP:
    def __init__(self, ws: Any) -> None:
        self.ws, self.n = ws, 0
        self.events: list[dict] = []
        self.waiting: dict[int, asyncio.Future] = {}
        self.reader = asyncio.ensure_future(self._read())

    async def _read(self) -> None:
        async for raw in self.ws:
            m = json.loads(raw)
            if m.get("id") in self.waiting:
                self.waiting.pop(m["id"]).set_result(m)
            elif "method" in m:
                self.events.append(m)

    async def __call__(self, method: str, **params: Any) -> dict:
        self.n += 1
        fut = asyncio.get_running_loop().create_future()
        self.waiting[self.n] = fut
        await self.ws.send(json.dumps({"id": self.n, "method": method, "params": params}))
        m = await asyncio.wait_for(fut, 30)
        if "error" in m:
            raise RuntimeError(f"{method}: {m['error']}")
        return m.get("result", {})

    async def js(self, expr: str) -> Any:
        r = await self("Runtime.evaluate", expression=expr, returnByValue=True, awaitPromise=True)
        if "exceptionDetails" in r:
            raise RuntimeError(f"js: {r['exceptionDetails']}")
        return r["result"].get("value")

    async def shot(self, name: str) -> None:
        r = await self("Page.captureScreenshot", format="png")
        (SHOTS / f"{name}.png").write_bytes(base64.b64decode(r["data"]))

    async def click(self, x: float, y: float) -> None:
        for kind in ("mouseMoved", "mousePressed", "mouseReleased"):
            extra = {} if kind == "mouseMoved" else {"button": "left", "clickCount": 1}
            await self("Input.dispatchMouseEvent", type=kind, x=x, y=y, **extra)

    async def tap(self, x: float, y: float) -> None:
        points = [{"x": x, "y": y, "id": 1}]
        await self("Input.dispatchTouchEvent", type="touchStart", touchPoints=points)
        await self("Input.dispatchTouchEvent", type="touchEnd", touchPoints=[])

    async def key(self, key: str, code: str, vk: int, text: str) -> None:
        d = {"key": key, "code": code, "windowsVirtualKeyCode": vk}
        await self("Input.dispatchKeyEvent", type="keyDown", text=text, **d)
        await self("Input.dispatchKeyEvent", type="keyUp", **d)


async def until(c: CDP, pred: Any, timeout: float) -> tuple[dict, bool]:
    loop = asyncio.get_running_loop()
    end = loop.time() + timeout
    while True:
        st = await c.js(STATE)
        if pred(st):
            return st, True
        if loop.time() > end:
            return st, False
        await asyncio.sleep(0.25)


def link(up: bool) -> None:
    """Takes this namespace's link to the PC down or up, as a phone losing its network.
    Taking it down drops its routes, so they are added again with it."""
    if not up:
        subprocess.run(["ip", "link", "set", "ipad0", "down"], check=True)
        return
    subprocess.run(["ip", "link", "set", "ipad0", "up"], check=True)
    subprocess.run(["ip", "route", "replace", f"{PC}/32", "dev", "ipad0"], check=True)
    subprocess.run(
        ["ip", "route", "replace", "default", "dev", "ipad0", "src", "100.64.0.2"], check=True
    )


def agent_log() -> str:
    return "\n".join(
        line for line in (RUN / "agent.log").read_text().splitlines() if "OpenH264" not in line
    )


async def main() -> int:
    SHOTS.mkdir(exist_ok=True)
    out: dict[str, Any] = {"dev": DEV, "steps": []}

    def step(name: str, ok: bool, **detail: Any) -> None:
        out["steps"].append({"step": name, "ok": bool(ok), **detail})
        line = json.dumps(detail, default=str)[:300]
        print(("PASS " if ok else "FAIL ") + name, line, flush=True)

    req = urllib.request.Request("http://127.0.0.1:9333/json/new?about:blank", method="PUT")
    target = json.load(urllib.request.urlopen(req))
    async with websockets.connect(target["webSocketDebuggerUrl"], max_size=None) as ws:
        c = CDP(ws)
        for domain in ("Page", "Runtime", "Log"):
            await c(f"{domain}.enable")
        await c("Page.addScriptToEvaluateOnNewDocument", source=HOOK)
        authenticator = ""
        if not DEV:
            v = json.loads((RUN / "vauth.json").read_text())
            await c("WebAuthn.enable", enableUI=False)
            options = {
                "protocol": "ctap2",
                "transport": "internal",
                "hasResidentKey": True,
                "hasUserVerification": True,
                "isUserVerified": True,
                "automaticPresenceSimulation": True,
            }
            a = await c("WebAuthn.addVirtualAuthenticator", options=options)
            authenticator = a["authenticatorId"]
            credential = {
                "credentialId": v["credentialId"],
                "isResidentCredential": False,
                "rpId": v["rpId"],
                "privateKey": v["privateKey"],
                "signCount": 0,
            }
            await c("WebAuthn.addCredential", authenticatorId=authenticator, credential=credential)
        await c("Page.navigate", url=URL)
        await asyncio.sleep(2)
        await c.shot("01-gate")
        dev = await c.js("document.getElementById('dsk').getAttribute('data-dev')")
        step("page", dev == ("1" if DEV else "0"), data_dev=dev)

        # Two taps on "Whole screen" (tile 6): the first asks to confirm, the second opens.
        for _ in range(2):
            await c.js("document.querySelector('.dgate [data-tile=\"6\"]').click()")
            await asyncio.sleep(0.8)
        st, ok = await until(c, lambda s: (s["w"] or 0) > 0 and s["bar"] == "live", 25)
        await c.shot("02-live")
        step("live picture", ok, **st)
        if not ok:
            out["agent_log"] = agent_log()[-3000:]
            return finish(out, c)

        stats = await c.js(STATS)
        config = await c.js("window.__config")
        cands = {s["id"]: s for s in stats if s["type"].endswith("-candidate")}
        pairs = [
            (
                cands[p["localCandidateId"]].get("address"),
                cands[p["remoteCandidateId"]].get("address"),
                cands[p["remoteCandidateId"]].get("port"),
            )
            for p in stats
            if p["type"] == "candidate-pair" and p.get("nominated")
        ]
        step(
            "one pair to the agent's tailnet address, no ICE server",
            len(pairs) == 1 and pairs[0][1] == PC and '"iceServers":[]' in (config or ""),
            pairs=pairs,
            config=config,
        )
        inbound = [s for s in stats if s["type"] == "inbound-rtp"]
        frames = inbound[0].get("framesDecoded", 0) if inbound else 0
        step("H.264 decoded", frames > 0, frames=frames)
        log = agent_log()
        signed = "dev-assert conn=1: passkey check skipped" in log
        step(
            "sign-off by the expected route",
            signed if DEV else ("ready conn=1" in log and not signed),
            dev=DEV,
        )

        # A click and three keys. The test picture shows what the agent received: the
        # clicked block changes colour and the scancodes are drawn under the blocks. Both
        # are read from the decoded video.
        rect = await c.js(
            "(() => { const r = document.getElementById('dsk-video').getBoundingClientRect();"
            " return [r.x, r.y, r.width, r.height]; })()"
        )
        vw, vh = st["w"], st["h"]
        scale = min(rect[2] / vw, rect[3] / vh)  # letterboxed: object-fit contain
        ox = rect[0] + (rect[2] - vw * scale) / 2
        oy = rect[1] + (rect[3] - vh * scale) / 2
        fx, fy = 0.125, 0.6  # inside the first block
        before = await c.js(PIXELS % (fx, fy))
        await c.click(ox + vw * scale * fx, oy + vh * scale * fy)
        await asyncio.sleep(0.4)
        for key in (("h", "KeyH", 72, "h"), ("i", "KeyI", 73, "i")):
            await c.key(*key)
            await asyncio.sleep(0.1)
        echo = await c.js(ECHO)
        await c.shot("03-typed")
        await c.key("Enter", "Enter", 13, "\r")
        await asyncio.sleep(1.5)
        after = await c.js(PIXELS % (fx, fy))
        await c.shot("03-after-input")
        step(
            "click reaches the agent",
            before["block"] != after["block"],
            before=before["block"],
            after=after["block"],
        )
        step(
            "keys reach the agent",
            after["strip"] > before["strip"] + 300,
            before=before["strip"],
            after=after["strip"],
        )
        step("typed keys show on the page at once", echo == "hi", echo=echo)

        # A tap with a finger (touch as a mouse) rings where it landed and puts the cursor
        # there, before the picture shows it.
        tx, ty = ox + vw * scale * 0.375, oy + vh * scale * 0.6
        await c.tap(tx, ty)
        await asyncio.sleep(0.05)  # the ring grows about its centre, so the centre holds
        ringed = await c.js(RING)
        await c.shot("04-tapped")
        step(
            "a tap rings where it landed",
            ringed is not None
            and abs(ringed["ring"][0] - tx) < 1.5
            and abs(ringed["ring"][1] - ty) < 1.5,
            ring=ringed,
            at=[tx, ty],
        )

        # The link test (checkpoint 3.4): 30 s of the page's own figures, in the agent's log.
        await c.js("document.getElementById('dsk-test').click()")
        await asyncio.sleep(31.5)
        st = await c.js(STATE)
        reports = [line for line in agent_log().splitlines() if "link-report conn=1 s=30 " in line]
        step(
            "the link test reaches the agent's log",
            len(reports) == 1 and (st["note"] or "").startswith("Link test sent"),
            report=reports,
            note=st["note"],
        )

        if not DEV:
            await c.js("document.getElementById('dsk-extend').click()")
            await asyncio.sleep(2.5)
            st = await c.js(STATE)
            creds = await c("WebAuthn.getCredentials", authenticatorId=authenticator)
            counts = [x["signCount"] for x in creds["credentials"]]
            await c.shot("05-extended")
            step(
                "Extend asks for a fresh passkey touch",
                counts == [2] and "touch conn=1 verified=true" in agent_log(),
                sign_counts=counts,
                note=st["note"],
            )

        # The network goes (protocol.md 4.5): the browser reports 'disconnected', then
        # 'failed' (about 17 s in Chrome), so it stays down until the page is coming back,
        # and at least 12 s. The page comes back once it returns, timed from the
        # 'disconnected', and the agent carries the same session on (one passkey touch).
        loop = asyncio.get_running_loop()
        link(False)
        t0 = loop.time()
        st, lost = await until(c, lambda s: s["state"] == "Reconnecting", 30)
        noticed = round(loop.time() - t0, 1)
        await asyncio.sleep(max(0.0, 12 - (loop.time() - t0)))
        link(True)
        st, back = await until(c, lambda s: (s["w"] or 0) > 0 and s["bar"] == "live", 45)
        await c.shot("06-came-back")
        step(
            "a network drop comes back to the same session",
            lost and back and "came_back=true" in agent_log(),
            noticed_after_s=noticed,
            live_after_s=round(loop.time() - t0, 1),
            **st,
        )

        await c.js("document.getElementById('dsk-close').click()")
        st, ok = await until(c, lambda s: s["bar"] != "live", 8)
        await asyncio.sleep(1)
        await c.shot("07-closed")
        step("Close ends the session", ok and "end reason=1 word=closed" in agent_log(), **st)
        return finish(out, c)


def finish(out: dict, c: CDP) -> int:
    kinds = ("Runtime.consoleAPICalled", "Runtime.exceptionThrown", "Log.entryAdded")
    out["console"] = [str(e["params"])[:300] for e in c.events if e["method"] in kinds]
    (RUN / "result.json").write_text(json.dumps(out, indent=1, default=str))
    bad = [s["step"] for s in out["steps"] if not s["ok"]]
    print("RESULT", f"red: {bad}" if bad else "green", flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
