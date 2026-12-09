// A minimal browser, just enough to run the Desktop page's client against a scripted PC agent.
// Usage: node desktop_dom.js <desktop_protocol.js> <desktop_client.js> <v1.json> <scenario>
// The agent side is played from the test vectors (docs/desktop/vectors/v1.json): the page's
// random nonce and key are pinned to the vectors' values, so the vectors' CHALLENGE verifies
// and the sealed READY and SCREEN open. Opens the whole screen in the dev profile (no passkey),
// loses the connection, then plays the named scenario and prints what the page did as JSON.
'use strict';
const fs = require('fs');
const [, , protoPath, clientPath, vectorsPath, scenario] = process.argv;
const V = JSON.parse(fs.readFileSync(vectorsPath, 'utf8'));

// ---- a clock the test moves ---------------------------------------------------------------
const realTimeout = setTimeout;
const realNow = Date.now;
let clock = 0, timerId = 0;
const timers = new Map();
Date.now = () => realNow() + clock;
performance.now = () => 1000 + clock;
globalThis.setTimeout = (fn, ms) => { timers.set(++timerId, { fn, at: clock + (ms || 0) }); return timerId; };
globalThis.setInterval = (fn, ms) => { timers.set(++timerId, { fn, at: clock + ms, every: ms }); return timerId; };
globalThis.clearTimeout = globalThis.clearInterval = (id) => { timers.delete(id); };
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => realTimeout(r, 1)); };
async function advance(ms) {
  const end = clock + ms;
  for (;;) {
    let due = null;
    for (const [id, t] of timers) if (t.at <= end && (!due || t.at < due.t.at)) due = { id, t };
    if (!due) break;
    clock = Math.max(clock, due.t.at);
    if (due.t.every) due.t.at += due.t.every; else timers.delete(due.id);
    due.t.fn();
    await settle();
  }
  clock = end;
  await settle();
}

// ---- the page ---------------------------------------------------------------------------------
const made = [], drawn = [];
class El {
  constructor(tag, attrs = {}) {
    made.push(this);
    this.tagName = tag.toUpperCase();
    this.attrs = attrs;
    this.textContent = '';
    this.hidden = false;
    this.style = {};
    this.listeners = {};
    this.kids = {};
    const classes = new Set();
    this.classList = { add: (c) => classes.add(c), remove: (c) => classes.delete(c), contains: (c) => classes.has(c) };
  }
  getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); }
  fire(type, ev = {}) {
    const e = { target: this, preventDefault() {}, ...ev };
    (this.listeners[type] || []).forEach((fn) => fn(e));
  }
  querySelector(sel) { return this.kids[sel] || (this.kids[sel] = new El('div')); }
  querySelectorAll() { return []; }
  closest() { return null; }
  appendChild(c) { return c; }
  focus() {}
  setPointerCapture() {}
  getBoundingClientRect() { return { left: 0, top: 0, width: 1920, height: 1440 }; }
  getContext() { return { clearRect() {}, drawImage() {}, putImageData() {}, fillText(t) { drawn.push(String(t)); }, strokeText(t) { drawn.push(String(t)); } }; }
}
globalThis.ImageData = class {};
const els = {
  dsk: new El('div', {
    'data-on': '1', 'data-dev': '1', 'data-csrf': 'csrf', 'data-identity': V.keys.agent_identity.public,
  }),
};
const byId = (id) => els[id] || (els[id] = new El('div', { id }));
const doc = new El('#document');
doc.getElementById = byId;
doc.createElement = (tag) => new El(tag);
doc.body = new El('body');
doc.fullscreenElement = null;
const win = new El('#window');
const store = {};
Object.assign(globalThis, {
  window: globalThis,
  document: doc,
  addEventListener: (type, fn) => win.addEventListener(type, fn),
  location: { protocol: 'https:', origin: V.config.origin, host: new URL(V.config.origin).host, hostname: V.config.rp_id, reload() {} },
  sessionStorage: { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = v; }, removeItem: (k) => { delete store[k]; } },
  fetch: async () => ({ status: 200, headers: { get: () => 'application/json' }, json: async () => ({ ok: true, pass: 'pass' }) }),
});

// ---- the desk's websocket and the connection to the PC ------------------------------------------
const sockets = [], peers = [];
globalThis.WebSocket = class {
  constructor() { this.sent = []; sockets.push(this); }
  send(text) { this.sent.push(JSON.parse(text)); }
  close() {}
};
class Channel {
  constructor() { this.readyState = 'open'; this.sent = []; }
  send(frame) { this.sent.push(frame); }
}
globalThis.RTCPeerConnection = class {
  constructor() { this.connectionState = 'new'; this.ch = {}; peers.push(this); }
  addTransceiver() { return {}; }
  createDataChannel(name) { return (this.ch[name] = new Channel()); }
  async createOffer() { return { type: 'offer', sdp: 'v=0\r\n' }; }
  async setLocalDescription(o) { this.localDescription = o; }
  async setRemoteDescription() {}
  async getStats() { return new Map(); }
  close() {}
};
const ANSWER = 'v=0\r\na=candidate:1 1 udp 2130706431 100.101.102.103 41641 typ host\r\n';

new Function(fs.readFileSync(protoPath, 'utf8'))();
const P = globalThis.HiveDesktopProto;
const frame = (name) => P.unhex(V.messages.find((m) => m.name === name).bytes);
const agentKey = (name) => crypto.subtle.importKey('raw', P.unhex(V.signoff.keys[name]), 'AES-GCM', false, ['encrypt']);

// The desk hands over the offer and the answer, then the page signs off up to its last message.
async function signOff(n) {
  const ws = sockets[n];
  ws.onopen();
  ws.onmessage({ data: JSON.stringify({ t: 'go' }) });
  await settle();
  ws.onmessage({ data: JSON.stringify({ t: 'answer', sdp: ANSWER }) });
  await settle();
  const pc = peers[peers.length - 1];
  pc.ch.auth.onopen();
  await settle();
  pc.ch.auth.onmessage({ data: P.unhex(V.signoff.challenge).buffer });
  await settle();
  return pc;
}
// The agent accepts the sign-off: READY on auth, then the first SCREEN on ctl.
async function ready(pc) {
  pc.ch.auth.onmessage({ data: (await P.seal(await agentKey('auth s2c'), 0, frame('READY'))).buffer });
  await settle();
}
async function screen(pc, counter = 0, gen = 7, desktop = 0) {
  const b = frame('SCREEN');
  b[2] = gen;
  b[3] = desktop;
  pc.ch.ctl.onmessage({ data: (await P.seal(await agentKey('ctl s2c'), counter, b)).buffer });
  await settle();
}
async function accept(pc) {
  await ready(pc);
  await screen(pc);
}
// What an owner's hands do in a second: a key, a mouse move, and the window losing focus.
async function input() {
  doc.fire('keydown', { code: 'KeyA' });
  byId('dsk-wrap').fire('pointermove', { pointerType: 'mouse', clientX: 400, clientY: 300, button: -1, buttons: 0 });
  win.fire('blur');
  await settle();
}
// What the page sealed on one channel, opened as the agent would.
async function opened(pc, name) {
  const key = await crypto.subtle.importKey('raw', P.unhex(V.signoff.keys[name + ' c2s']), 'AES-GCM', false, ['decrypt']);
  const out = [];
  for (const f of pc.ch[name].sent) out.push((await P.openFrame(key, f)).plaintext);
  return out;
}
const finger = (type, id, x, y) => byId('dsk-wrap').fire(type, { pointerType: 'touch', pointerId: id, clientX: x, clientY: y });
const sentInput = (pc) => pc.ch.ctl.sent.length + pc.ch.ptr.sent.length;
const page = () => ({
  gate: !byId('dsk-gate').hidden,
  note: byId('dsk-gate-note').textContent,
  state: byId('dsk-state').textContent,
  sockets: sockets.length,
});

(async () => {
  const pub = P.unhex(V.keys.client_ephemeral.public);
  const priv = await crypto.subtle.importKey('jwk', {
    kty: 'EC', crv: 'P-256', ext: true, d: P.b64url(P.unhex(V.keys.client_ephemeral.private)),
    x: P.b64url(pub.slice(1, 33)), y: P.b64url(pub.slice(33)),
  }, { name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
  P.ephemeral = async () => ({ privateKey: priv, point: pub });
  P.random = () => P.unhex(V.signoff.client_nonce);
  new Function(fs.readFileSync(clientPath, 'utf8'))();

  const tile = new El('button', { 'data-op': 'open', 'data-tile': '6' });
  byId('dsk-gate').fire('click', { target: { closest: () => tile } });
  await settle();
  if (scenario === 'lan-answer-in-the-dev-profile') {
    sockets[0].onopen();
    sockets[0].onmessage({ data: JSON.stringify({ t: 'go' }) });
    await settle();
    sockets[0].onmessage({ data: JSON.stringify({ t: 'answer', sdp: ANSWER.replace('100.101.102.103', '192.168.1.5') }) });
    await settle();
    process.stdout.write(JSON.stringify({ dev: !byId('dsk-dev').hidden, refused: page() }));
    process.exit(0);
  }
  const first = await signOff(0);
  await accept(first);
  const out = { open: page() };
  await input();
  out.openInput = sentInput(first);

  if (scenario === 'touch-moves-are-paced') {
    byId('dsk-mode').fire('click');
    finger('pointerdown', 1, 100, 100);
    finger('pointerdown', 2, 900, 900);
    await advance(100);
    const before = first.ch.ptr.sent.length;
    for (let i = 1; i <= 10; i++) {
      finger('pointermove', 1, 100 + 10 * i, 100);
      finger('pointermove', 2, 900, 900 - 10 * i);
    }
    await settle();
    out.atOnce = first.ch.ptr.sent.length - before;
    await advance(8);
    out.within8ms = first.ch.ptr.sent.length - before;
    await advance(100);
    out.moves = (await opened(first, 'ptr')).slice(before).map((b) => [b[0] === P.T.TOUCH_MOVE ? 'TOUCH_MOVE' : b[0], b[3], b[4] * 256 + b[5], b[6] * 256 + b[7]]);
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'nothing-moves-after-a-touch-up') {
    const moves = async () => (await opened(first, 'ptr')).filter((b) => b[0] === P.T.TOUCH_MOVE).length;
    byId('dsk-mode').fire('click');
    finger('pointerdown', 1, 100, 100);
    await advance(100);
    finger('pointermove', 1, 110, 100);
    finger('pointermove', 1, 120, 100);
    finger('pointerup', 1, 130, 100);
    await advance(100);
    out.afterUp = await moves();
    finger('pointerdown', 2, 100, 100);
    await advance(100);
    finger('pointermove', 2, 110, 100);
    finger('pointermove', 2, 120, 100);
    win.fire('blur');
    await advance(100);
    out.afterRelease = await moves();
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'a-tap-shows-at-once-and-nothing-typed-shows') {
    // The PC's cursor shape and its use, then a tap with touch as a mouse, then keys.
    for (const [counter, name] of [[1, 'CURSOR_SHAPE'], [2, 'CURSOR_USE']]) {
      first.ch.ctl.onmessage({ data: (await P.seal(await agentKey('ctl s2c'), counter, frame(name))).buffer });
      await settle();
    }
    const tapEl = byId('dsk-tap'), cur = byId('dsk-cursor');
    const look = () => ({ cursor: cur.hidden ? null : cur.style.transform, ring: tapEl.hidden ? null : [tapEl.style.left, tapEl.style.top] });
    finger('pointerdown', 1, 500, 400);
    finger('pointerup', 1, 500, 400);
    await settle();
    out.tapped = look();
    await advance(500);
    out.later = look();
    // Typed with a keyboard and with the on-screen keyboard, on the desktop then the lock screen.
    const secrets = ['zqx', 'jXqZzQ', 'xjq', 'QzJxqZ'];
    const texts = () => made.flatMap((el) => [el.textContent, el.value, ...Object.values(el.attrs)]).concat(drawn).filter((t) => t != null).map(String);
    const shown = new Set(texts());
    const painted = () => {
      const fresh = texts().filter((t) => !shown.has(t));
      return secrets.filter((s) => Array.from(s).some((ch) => fresh.some((t) => t.includes(ch))));
    };
    const type = async (keys, text) => {
      for (const ch of keys) {
        const code = 'Key' + ch.toUpperCase();
        doc.fire('keydown', { code, key: ch });
        doc.fire('keyup', { code, key: ch });
      }
      byId('dsk-type').fire('beforeinput', { inputType: 'insertText', data: text });
      await settle();
    };
    const before = first.ch.ctl.sent.length;
    await type(secrets[0], secrets[1]);
    out.paintedOnDesktop = painted();
    await advance(200);
    await screen(first, 3, 7, 1);
    await type(secrets[2], secrets[3]);
    out.paintedOnLock = painted();
    await advance(2000);
    out.paintedLater = painted();
    out.typedFrames = first.ch.ctl.sent.length - before;
    out.echoElement = 'dsk-echo' in els;
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'a-paste-is-typed-and-the-box-closes') {
    const box = byId('dsk-paste'), text = byId('dsk-paste-text'), secret = 'zqXjQZ';
    const open = new El('button', { id: 'dsk-paste-open' });
    open.id = 'dsk-paste-open';
    byId('dsk-keys').fire('click', { target: { closest: () => open } });
    await settle();
    out.opened = !box.hidden;
    text.value = secret;
    const before = first.ch.ctl.sent.length;
    byId('dsk-paste-send').fire('click');
    await settle();
    out.typedFrames = first.ch.ctl.sent.length - before;
    out.box = { hidden: box.hidden, text: text.value };
    out.note = byId('dsk-note').textContent;
    out.painted = made.flatMap((el) => [el.textContent, el.value, ...Object.values(el.attrs)]).concat(drawn)
      .some((t) => t != null && String(t).includes(secret));
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'a-waiting-move-keeps-its-gen') {
    const mouse = (x) => byId('dsk-wrap').fire('pointermove', { pointerType: 'mouse', clientX: x, clientY: 300, button: -1, buttons: 0 });
    await advance(100);
    const before = first.ch.ptr.sent.length;
    mouse(500);
    mouse(600);
    await screen(first, 1, 8);
    await advance(100);
    mouse(700);
    await advance(100);
    out.gens = (await opened(first, 'ptr')).slice(before).map((b) => b[1] * 256 + b[2]);
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'disconnected-blip' || scenario === 'disconnected-drop' || scenario === 'disconnected-past-the-budget') {
    const state = (st) => { first.connectionState = st; first.onconnectionstatechange(); };
    state('disconnected');
    await advance(10000);
    out.disconnected = page();
    if (scenario === 'disconnected-blip') {
      state('connected');
      await advance(60000);
      out.after = page();
    } else {
      await advance(5000);
      state('failed');
      await advance(1200);
      out.lost = page();
      if (scenario === 'disconnected-drop') {
        await accept(await signOff(1));
        out.back = page();
      } else {
        await advance(31000);
        sockets[1].onclose({ code: 1006 });
        await advance(1200);
        out.failed = page();
      }
    }
    process.stdout.write(JSON.stringify(out));
    process.exit(0);
  }
  if (scenario === 'finger-lifts-while-coming-back') finger('pointerdown', 1, 100, 100);
  if (scenario === 'link-test-cut-short') {
    byId('dsk-test').fire('click');
    await settle();
    out.testing = { disabled: !!byId('dsk-test').disabled, note: byId('dsk-note').textContent };
  }

  first.connectionState = 'failed';
  first.onconnectionstatechange();
  if (scenario === 'finger-lifts-while-coming-back') finger('pointerup', 1, 100, 100);
  await advance(1200);
  out.lost = page();

  if (scenario === 'input-before-ready') {
    const back = await signOff(1);
    await input();
    out.beforeReady = sentInput(back);
    await accept(back);
    await input();
    out.afterReady = sentInput(back);
    out.back = page();
  } else if (scenario === 'finger-lifts-while-coming-back') {
    const back = await signOff(1);
    await accept(back);
    finger('pointerdown', 2, 500, 500);
    finger('pointerup', 2, 500, 500);
    await settle();
    out.tap = (await opened(back, 'ctl')).map((b) => [b[0] === P.T.BUTTON ? 'BUTTON' : b[0], b[3], b[4]]);
  } else if (scenario === 'link-test-cut-short') {
    await accept(await signOff(1));
    out.after = { disabled: !!byId('dsk-test').disabled, note: byId('dsk-note').textContent };
    byId('dsk-test').fire('click');
    await settle();
    out.again = { disabled: !!byId('dsk-test').disabled, note: byId('dsk-note').textContent };
  } else if (scenario === 'bar-before-ready') {
    const back = await signOff(1);
    await advance(15000);
    out.refreshed = page();
    await screen(back);
    out.screenFirst = page();
    await ready(back);
    out.back = page();
  } else if (scenario === 'desk-fails-then-answers') {
    sockets[1].onclose({ code: 1006 });
    await settle();
    out.failed = page();
    await advance(1200);
    out.retried = page();
    await accept(await signOff(2));
    out.back = page();
  } else if (scenario === 'desk-fails-past-the-budget') {
    await advance(45000);
    sockets[1].onclose({ code: 1006 });
    await advance(1200);
    out.failed = page();
  } else if (scenario === 'close-while-coming-back') {
    sockets[1].onclose({ code: 1006 });
    await settle();
    byId('dsk-close').fire('click');
    await advance(1200);
    out.closed = page();
  } else throw new Error('unknown scenario ' + scenario);
  process.stdout.write(JSON.stringify(out));
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
