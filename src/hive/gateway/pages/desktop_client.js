/* The Desktop page: the six tiles, then the PC's real screen with full control.
 *
 * Runs after desktop_protocol.js (window.HiveDesktopProto). The desk only carries one
 * offer and one answer; everything after that goes straight to the PC over WebRTC, and
 * every message is sealed with keys only this page and the PC's supervisor hold
 * (docs/desktop/protocol.md sections 5 to 8). The page draws the locked, admin-prompt and
 * input-closed states and the time left from those sealed messages, never from the picture.
 * Nothing typed or pasted is ever stored.
 */
(function () {
  'use strict';
  var P = window.HiveDesktopProto;
  var root = document.getElementById('dsk');
  if (!P || !root || root.getAttribute('data-on') !== '1') return;
  var $ = function (id) { return document.getElementById(id); };
  var T = P.T;
  var IDENTITY = root.getAttribute('data-identity') || '';
  var DEV = root.getAttribute('data-dev') === '1';
  var CSRF = root.getAttribute('data-csrf') || '';
  var TILES = ['', 'Unlock the PC', 'Admin PowerShell', 'WSL terminal', 'Firstmate’s window', 'An app', 'Whole screen'];
  var RUNGS = ['', 'Sharp', 'Standard', 'Light', 'Survival'];
  var PATHS = ['Path unknown', 'Direct', 'Tailscale relay', 'Peer relay'];
  var END_WORDS = {
    1: 'You closed the desktop. The PC is locked.',
    2: 'The desktop’s time ran out. The PC is locked.',
    3: 'The desktop closed after 15 minutes without input. The PC is locked.',
    4: 'The connection was quiet for 60 seconds, so the desktop closed. The PC is locked.',
    5: 'Another device took the desktop over.',
    6: 'The desktop is turned off. The PC is locked.',
    7: 'The PC’s agent hit a fault and closed the desktop. The PC is locked.',
    8: 'The PC’s agent is stopping. The PC is locked.',
    9: 'The desktop closed: a message broke the protocol. The PC is locked.',
    10: 'This device is no longer allowed. The PC is locked.'
  };
  var REFUSE_WORDS = {
    1: 'The PC’s desktop agent needs updating to talk to this page.',
    2: 'Not now: the PC is busy, or there were too many tries. Try again in a minute.',
    3: 'Refused.',
    4: 'The desktop is turned off at the PC.',
    5: 'Setting up a device is not open at the PC.'
  };
  var TILE_RESULT = [
    'started.', 'is waiting for the PC to be unlocked.', 'was dropped after waiting 2 minutes.',
    'is not on this PC’s list.', 'could not start.', 'is not available on this PC.'
  ];

  // ---- elements --------------------------------------------------------------------------
  var gate = $('dsk-gate'), live = $('dsk-live'), gnote = $('dsk-gate-note'), gwarn = $('dsk-gate-warn');
  var stEl = $('dsk-state'), whoEl = $('dsk-who'), bar = $('dsk-bar');
  var wrap = $('dsk-wrap'), stage = $('dsk-stage'), video = $('dsk-video'), cur = $('dsk-cursor');
  var msgEl = $('dsk-msg'), msgText = $('dsk-msg-text'), msgBtn = $('dsk-msg-btn');
  var lockEl = $('dsk-lock'), noteEl = $('dsk-note'), meterEl = $('dsk-meter');
  var keysEl = $('dsk-keys'), typeEl = $('dsk-type'), pasteBox = $('dsk-paste'), pasteT = $('dsk-paste-text');
  var appsEl = $('dsk-apps'), stripEl = $('dsk-strip'), devEl = $('dsk-dev');
  var tapEl = $('dsk-tap'), echoEl = $('dsk-echo');

  // ---- state -----------------------------------------------------------------------------
  var S = null; // the current connection: { pc, ch, keys, tx, rx, ... }
  var session = null; // { id, ends, secure, offset, idle, label, path } from READY / TOUCH_RESULT
  var pass = null, passOp = '', pending = null; // the pass and what to do once signed off
  var screen = null, gen = 0, caps = 0, inputOpen = true, desktopKind = 0;
  var shapes = {}, shapeId = -1, cursorOn = false;
  var apps = null, mode = 'mouse', zoom = 1, panX = 0, panY = 0;
  var latched = {}, held = {}, mouseDown = 0, comingBack = 0, touchWait = false;
  var COME_BACK = 45000; // ms after the drop to keep trying to come back
  try { var saved = JSON.parse(sessionStorage.getItem('hive-desktop-apps') || 'null'); if (Array.isArray(saved)) apps = saved; } catch (e) { /* none kept */ }

  function note(t, keep) {
    noteEl.textContent = t || '';
    clearTimeout(note.t);
    if (t && !keep) note.t = setTimeout(function () { noteEl.textContent = ''; }, 9000);
  }
  function hm(ms) {
    try { return new Date(ms).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }); } catch (e) { return ''; }
  }
  function agentNow() { return session ? Date.now() + session.offset : Date.now(); }

  // ---- the bar's state chip --------------------------------------------------------------
  function show(phase, text) {
    var s = 'closed', label = 'Not open', who = text || '';
    if (phase === 'connecting') { s = 'wait'; label = 'Connecting'; }
    else if (phase === 'passkey') { s = 'wait'; label = 'Passkey'; }
    else if (phase === 'back') { s = 'wait'; label = 'Reconnecting'; }
    else if (phase === 'live' && session) {
      var left = Math.max(0, session.ends - agentNow());
      who = (session.title || 'Desktop') + ' · ' + session.label + ' · until ' + hm(Date.now() + left) +
        (left < 600000 ? ' (' + Math.ceil(left / 60000) + ' min left)' : '');
      if (desktopKind === 1) { s = 'lock'; label = 'Locked'; }
      else if (desktopKind === 2) { s = 'down'; label = 'Admin prompt'; }
      else { s = 'live'; label = 'Live'; }
      if (!inputOpen) { s = 'lock'; label = 'Input closed'; }
    }
    bar.setAttribute('data-s', s);
    stEl.className = 'dstate dstate--' + s;
    stEl.textContent = label;
    whoEl.textContent = who;
    lockEl.hidden = !(phase === 'live' && session && (desktopKind !== 0 || !inputOpen));
    if (!lockEl.hidden) {
      lockEl.querySelector('b').textContent = desktopKind === 2 ? 'Windows is asking for admin rights.' :
        desktopKind === 1 ? 'The PC shows its lock screen.' : 'Input is closed.';
      lockEl.querySelector('span').textContent = inputOpen ? 'You can type and tap: your last passkey touch is recent.' :
        'Touch your passkey to type or tap here.';
      lockEl.querySelector('button').hidden = inputOpen;
    }
  }
  setInterval(function () { if (session && S && S.sealedReady && !S.closed) show('live'); }, 15000);

  function overlay(t, button) {
    msgText.textContent = t || '';
    msgEl.hidden = !t;
    msgBtn.hidden = !button;
    if (button) { msgBtn.textContent = button.label; msgBtn.onclick = button.run; }
  }

  // ---- the gate: two taps on the desk, then the pass ---------------------------------------
  var armed = null; // { btn, step, rid, op, tile, arg, t }
  function disarm() {
    if (!armed) return;
    clearTimeout(armed.t);
    armed.btn.classList.remove('is-armed');
    var lab = armed.btn.querySelector('.tile__go') || armed.btn;
    lab.textContent = armed.was;
    armed = null;
    gwarn.textContent = '';
    gwarn.hidden = true;
  }
  function act(fields) {
    var p = new URLSearchParams();
    p.set('csrf', CSRF);
    p.set('next', '/machine/desktop');
    Object.keys(fields).forEach(function (k) { p.set(k, fields[k]); });
    return fetch('/act/desktop', { method: 'POST', credentials: 'same-origin', headers: { accept: 'application/json' }, body: p })
      .then(function (r) {
        if ((r.headers.get('content-type') || '').indexOf('application/json') < 0) throw r.status;
        return r.json();
      });
  }
  function tap(btn, op, tile, arg) {
    if (gate.classList.contains('is-sending')) return;
    if (!window.RTCPeerConnection || !window.crypto || !crypto.subtle || !window.WebSocket) {
      gnote.textContent = 'This browser cannot open the desktop (it needs WebRTC and WebCrypto).';
      return;
    }
    if (!IDENTITY) { gnote.textContent = 'The desk cannot read the PC agent’s identity key, so the page cannot check the PC.'; return; }
    var second = armed && armed.btn === btn;
    if (second) { op = armed.op; tile = armed.tile; arg = armed.arg; }
    var fields = { op: op };
    if (op === 'open') { fields.tile = String(tile); if (tile === 5) fields.arg = String(arg || 0); }
    if (armed && !second) disarm();
    if (second) { fields.step = armed.step; fields.rid = armed.rid; }
    gate.classList.add('is-sending');
    gnote.textContent = '';
    act(fields).then(function (j) {
      gate.classList.remove('is-sending');
      if (j.ok && j.confirm && typeof j.step === 'string') {
        var lab = btn.querySelector('.tile__go') || btn;
        armed = { btn: btn, step: j.step, rid: String(j.rid || ''), was: lab.textContent, op: op, tile: tile, arg: arg };
        btn.classList.add('is-armed');
        lab.textContent = j.label || 'Tap again';
        gwarn.textContent = j.detail || '';
        gwarn.hidden = !j.detail;
        armed.t = setTimeout(disarm, 20000);
        return;
      }
      disarm();
      if (j.ok && typeof j.pass === 'string') {
        pass = j.pass;
        passOp = op;
        pending = { op: op, tile: tile || 0, arg: arg || 0, pick: tile === 5 && arg === null };
        comingBack = 0;
        start();
        return;
      }
      gnote.textContent = j.message || 'The desktop did not open.';
    }).catch(function (s) {
      gate.classList.remove('is-sending');
      disarm();
      gnote.textContent = s === 403 ? 'This page has expired. Reload it, then try again.' :
        typeof s === 'number' ? 'The desk answered ' + s + '. Nothing was opened.' : 'No connection to the desk.';
    });
  }

  function toGate(text) {
    teardown();
    pass = null;
    session = null;
    screen = null;
    live.hidden = true;
    gate.hidden = false;
    document.body.classList.remove('dsk-on');
    gnote.textContent = text || '';
    show('closed', 'Pick what to open. Each tile asks for its own confirm.');
    if (document.fullscreenElement && document.exitFullscreen) document.exitFullscreen().catch(function () {});
  }
  // The agent's state changed under the tiles (enrolled, or turned off): the desk draws them again.
  function regate(text) {
    toGate(text);
    try { sessionStorage.setItem('hive-desktop-note', text); } catch (e) { /* not kept */ }
    location.reload();
  }

  // ---- the set-up websocket and WebRTC ---------------------------------------------------
  function start() {
    gate.hidden = true;
    live.hidden = false;
    document.body.classList.add('dsk-on');
    overlay(passOp === 'enrol' ? 'Reaching the PC to set up this device…' : passOp === 'off' ? 'Reaching the PC to turn the desktop off…' : 'Reaching the PC…');
    show(comingBack ? 'back' : 'connecting', 'Waking the PC’s desktop agent.');
    connect();
  }

  function teardown() {
    var s = S;
    S = null;
    if (!s) return;
    clearInterval(s.keepalive);
    clearInterval(s.stats);
    clearTimeout(s.linkTest);
    if (s.ws) { try { s.ws.close(); } catch (e) { /* gone */ } }
    try { s.pc.close(); } catch (e) { /* gone */ }
    video.srcObject = null;
    held = {};
    mouseDown = 0;
    if (gesture) clearTimeout(gesture.hold);
    touches = {};
    contacts = [];
    gesture = null;
    last = null;
    unecho();
    if (test) {
      test = null;
      $('dsk-test').disabled = false;
      note('');
    }
  }

  function connect() {
    teardown();
    var s = { closed: false, inbox: [], waiters: [], sealedReady: false, endText: '' };
    S = s;
    var ws;
    try { ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/machine/desktop/ws'); }
    catch (e) { return fail('The page could not reach the desk.'); }
    s.ws = ws;
    var answered = false;
    ws.onopen = function () { ws.send(JSON.stringify({ t: 'attach', pass: pass })); };
    ws.onmessage = function (ev) {
      if (S !== s) return;
      var m;
      try { m = JSON.parse(ev.data); } catch (e) { return; }
      if (!m || typeof m.t !== 'string') return;
      if (m.t === 'wait') { overlay('Waking the PC’s desktop agent…'); return; }
      if (m.t === 'go') { offer(s).catch(function () { if (S === s) fail('This browser could not start the connection.'); }); return; }
      if (m.t === 'answer' && typeof m.sdp === 'string') {
        answered = true;
        var ok = P.checkAnswer(m.sdp);
        if (!ok.ok) return fail('The PC’s answer did not come from a tailnet address, so nothing was opened.');
        s.pc.setRemoteDescription({ type: 'answer', sdp: m.sdp }).then(function () {
          overlay('Connecting to the PC…');
          try { ws.close(); } catch (e) { /* done with it */ }
        }, function () { if (S === s) fail('The PC’s answer could not be used.'); });
        return;
      }
      if (m.t === 'end') { s.endText = typeof m.text === 'string' ? m.text : ''; s.endWord = m.reason; }
    };
    ws.onclose = function (ev) {
      if (S !== s || answered) return;
      var word = s.endWord;
      if (word === 'step-up' || word === 'expired' || word === 'in-use' || ev.code === 4401 || ev.code === 4409) {
        return toGate(s.endText || 'Tap a tile to open the desktop again.');
      }
      fail(s.endText || 'The desk closed the connection. Nothing was opened.');
    };
  }

  function h264First(transceiver) {
    if (!transceiver.setCodecPreferences || !window.RTCRtpReceiver || !RTCRtpReceiver.getCapabilities) return;
    var caps = RTCRtpReceiver.getCapabilities('video');
    if (!caps) return;
    var rank = function (c) {
      var f = c.sdpFmtpLine || '', p = (/profile-level-id=([0-9a-f]{2})/i.exec(f) || [])[1] || '';
      return p === '64' ? 0 : p === '4d' ? 1 : /profile-level-id=42e0/i.test(f) ? 2 : 3;
    };
    var h = caps.codecs.filter(function (c) {
      return /^video\/h264$/i.test(c.mimeType) && /packetization-mode=1/.test(c.sdpFmtpLine || '');
    }).sort(function (a, b) { return rank(a) - rank(b); });
    var rtx = caps.codecs.filter(function (c) { return /^video\/rtx$/i.test(c.mimeType); });
    if (h.length) { try { transceiver.setCodecPreferences(h.concat(rtx)); } catch (e) { /* the browser's own order */ } }
  }

  function offer(s) {
    var pc = new RTCPeerConnection({ iceServers: [] });
    s.pc = pc;
    var tr = pc.addTransceiver('video', { direction: 'recvonly' });
    h264First(tr);
    s.ch = {
      auth: pc.createDataChannel('auth', { negotiated: true, id: 0, ordered: true }),
      ctl: pc.createDataChannel('ctl', { negotiated: true, id: 1, ordered: true }),
      ptr: pc.createDataChannel('ptr', { negotiated: true, id: 2, ordered: false, maxRetransmits: 0 })
    };
    Object.keys(s.ch).forEach(function (name) {
      var c = s.ch[name];
      c.binaryType = 'arraybuffer';
      c.onmessage = function (ev) { if (S === s) incoming(s, name, ev.data); };
      c.onclose = function () { if (S === s && !s.closed) lost(s); };
    });
    s.ch.auth.onopen = function () { if (S === s) signoff(s).catch(function (e) { signoffFailed(s, e); }); };
    pc.ontrack = function (ev) {
      if (S !== s) return;
      var stream = ev.streams && ev.streams[0] ? ev.streams[0] : new MediaStream([ev.track]);
      try { if ('jitterBufferTarget' in ev.receiver) ev.receiver.jitterBufferTarget = 0; } catch (e) { /* not here */ }
      video.srcObject = stream;
      video.play().catch(function () { /* muted autoplay */ });
    };
    pc.onconnectionstatechange = function () {
      if (S !== s) return;
      var st = pc.connectionState;
      if (st === 'failed' || st === 'closed') return lost(s);
      // A lost network shows here as 'disconnected' a few seconds after it goes, and as
      // 'failed' only well after (17 s in Chrome in tests/desktop_interop). A blip is left
      // for ICE to mend; the come-back after a 'failed' is timed from the 'disconnected'.
      if (st === 'connected') s.dropAt = 0;
      else if (st === 'disconnected' && !s.dropAt) s.dropAt = Date.now();
    };
    return pc.createOffer().then(function (o) { return pc.setLocalDescription(o); }).then(function () {
      var sdp = pc.localDescription.sdp;
      if (sdp.length > 16384) throw new Error('offer too big');
      s.ws.send(JSON.stringify({ t: 'offer', sdp: sdp }));
    });
  }

  // ---- incoming messages ------------------------------------------------------------------
  function incoming(s, name, data) {
    if (typeof data === 'string') return broken(s, 'text message');
    var b = new Uint8Array(data);
    if (name === 'ptr') return broken(s, 'ptr from agent');
    if (!s.keys) {
      if (name !== 'auth') return; // nothing but the sign-off before keys exist
      deliver(s, { unsealed: b });
      return;
    }
    // a refusal of the passkey is the one unsealed message after the keys (frames are 25+ bytes)
    if (name === 'auth' && b.length === 2 && b[0] === T.REFUSE && !s.sealedReady) { refused(s, b[1]); return; }
    var rx = s.rx[name];
    rx.accept(b).then(function (pt) {
      if (S !== s) return;
      var m = P.decode(name + ' s2c', pt);
      if (name === 'auth') authMessage(s, m); else ctlMessage(s, m);
    }).catch(function (e) { if (S === s) broken(s, e && e.message); });
  }
  // The sign-off reads the auth channel in order: before the keys, and for READY or REFUSE.
  function deliver(s, item) {
    var w = s.waiters.shift();
    if (w) w(item); else s.inbox.push(item);
  }
  function next(s, ms) {
    if (s.inbox.length) return Promise.resolve(s.inbox.shift());
    return new Promise(function (resolve, reject) {
      var t = setTimeout(function () { reject(new Error('timeout')); }, ms || 30000);
      s.waiters.push(function (item) { clearTimeout(t); resolve(item); });
    });
  }

  // ---- sign-off (section 6) ---------------------------------------------------------------
  function sendRaw(s, name, bytes) { if (s.ch[name].readyState === 'open') s.ch[name].send(bytes); }

  async function signoff(s) {
    var intent = P.INTENT[passOp] || 1;
    var eph = await P.ephemeral();
    var clientNonce = P.random(32);
    sendRaw(s, 'auth', P.encodeHello(intent, clientNonce, eph.point));
    overlay('Checking it is your PC…');
    var first = await next(s, 15000);
    var m = P.decodeUnsealed(first.unsealed);
    if (m.name === 'REFUSE') return refused(s, m.fields.reason);
    if (m.name !== 'CHALLENGE') throw new Error('expected challenge');
    var ch = m.fields;
    var identity = P.unhex(IDENTITY);
    var t = await P.transcript(intent, clientNonce, eph.point, ch.serverNonce, ch.serverEph, identity, location.origin);
    // The agent proves it holds the identity key before the passkey is ever asked (6.4 step 5).
    if (!(await P.verifyIdentity(identity, ch.identitySig, t))) {
      s.closed = true;
      teardown();
      return toGate('This is not your PC’s agent. No passkey was asked for. ' + left());
    }
    var th = await P.sha256(t);
    s.th = th;
    s.creds = ch.credentials;
    // The keys exist before the last sign-off message leaves, so the agent's first sealed
    // frames on any channel always find them.
    var keys = await P.deriveKeys(eph.privateKey, ch.serverEph, th);
    var last;
    if (intent === 3) {
      last = await enrol(s, th, ch.credentials);
    } else if (DEV) {
      last = P.encodeDevAssert();
    } else {
      overlay('Confirm with your passkey…');
      show('passkey', 'Face ID, Touch ID or your passcode.');
      last = P.encodeAssert(await passkey(s, th, ch.credentials, 'Use your passkey to open the desktop.'));
    }
    if (S !== s || !last) return;
    s.rx = { auth: new P.OrderedReceiver(keys['auth s2c']), ctl: new P.OrderedReceiver(keys['ctl s2c']) };
    s.tx = {
      auth: new P.Sender(keys['auth c2s'], function (f) { sendRaw(s, 'auth', f); }),
      ctl: new P.Sender(keys['ctl c2s'], function (f) { sendRaw(s, 'ctl', f); }),
      ptr: new P.Sender(keys['ptr c2s'], function (f) { sendRaw(s, 'ptr', f); })
    };
    s.keys = keys;
    s.waiters = [];
    sendRaw(s, 'auth', last);
    overlay(intent === 3 ? 'Waiting for the PC…' : intent === 2 ? 'Turning the desktop off…' : 'Opening the desktop…');
  }

  function signoffFailed(s, e) {
    if (S !== s) return;
    if (e && e.name === 'NotAllowedError') return toGate('The passkey was not used. ' + left());
    if (e && e.message === 'timeout') return fail('The PC did not answer the sign-off in time.');
    fail('The sign-off with the PC did not finish.');
  }

  function refused(s, reason) {
    s.closed = true;
    var text = REFUSE_WORDS[reason] || 'Refused.';
    teardown();
    toGate(text);
  }

  function creds(list) {
    return list.map(function (id) { return { type: 'public-key', id: id }; });
  }

  // navigator.credentials.get, with a button to try again inside a tap when the browser
  // wants one (Safari may refuse a passkey prompt that did not start from a tap).
  function passkey(s, challenge, list, why) {
    var ask = function () {
      return navigator.credentials.get({ publicKey: {
        challenge: challenge, rpId: location.hostname, allowCredentials: creds(list),
        userVerification: 'required', timeout: 60000 } });
    };
    var asserted = function (c) {
      return {
        credentialId: new Uint8Array(c.rawId),
        authenticatorData: new Uint8Array(c.response.authenticatorData),
        clientDataJSON: new Uint8Array(c.response.clientDataJSON),
        signature: new Uint8Array(c.response.signature)
      };
    };
    return ask().then(asserted, function (e) {
      if (!e || e.name !== 'NotAllowedError' || S !== s) throw e;
      return new Promise(function (resolve, reject) {
        overlay(why, { label: 'Use passkey', run: function () {
          overlay('Confirm with your passkey…');
          ask().then(function (c) { resolve(asserted(c)); }, reject);
        } });
      });
    });
  }

  async function enrol(s, th, listed) {
    overlay('Making a passkey for this device…');
    var made = null;
    try {
      made = await navigator.credentials.create({ publicKey: {
        challenge: th,
        rp: { id: location.hostname, name: 'Hive desk' },
        user: { id: P.random(16), name: 'hive-desktop', displayName: 'Hive desktop' },
        pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
        authenticatorSelection: { residentKey: 'required', requireResidentKey: true, userVerification: 'required' },
        attestation: 'none', excludeCredentials: creds(listed), timeout: 60000 } });
    } catch (e) {
      if (!e || e.name !== 'InvalidStateError') throw e;
    }
    if (!made) {
      // This device already holds one of the listed passkeys (6.8 step 4).
      return P.encodeAssert(await passkey(s, th, listed, 'Use the passkey this device already has.'));
    }
    if (made.response.getPublicKeyAlgorithm && made.response.getPublicKeyAlgorithm() !== -7) throw new Error('not ES256');
    var spki = made.response.getPublicKey && made.response.getPublicKey();
    if (!spki) throw new Error('no public key');
    var key = await crypto.subtle.importKey('spki', spki, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
    var point = new Uint8Array(await crypto.subtle.exportKey('raw', key));
    var id = new Uint8Array(made.rawId);
    s.enrolPrint = await P.fingerprint(point);
    sendRaw(s, 'auth', P.encodeEnrolKey(id, point));
    var got = await next(s, 30000);
    var m = P.decodeUnsealed(got.unsealed);
    if (m.name === 'REFUSE') { refused(s, m.fields.reason); return null; }
    if (m.name !== 'ENROL_PROVE') throw new Error('expected prove');
    overlay('Prove the new passkey once…');
    var proof = await passkey(s, await P.proveChallenge(th, m.fields.prove_nonce), [id], 'Use the new passkey once to prove it.');
    return P.encodeAssert(proof);
  }

  // ---- sealed messages from the agent (section 8) ------------------------------------------
  function authMessage(s, m) {
    var f = m.fields;
    switch (m.name) {
      case 'READY': {
        s.sealedReady = true;
        session = { id: f.session_id, offset: f.now_ms - Date.now(), ends: f.ends_ms, secure: f.secure_until_ms,
          idle: f.idle_s, label: f.label, path: f.path,
          title: pending && pending.tile ? TILES[pending.tile] : (session && session.title) || 'Desktop' };
        comingBack = 0;
        overlay(screen ? '' : 'Waiting for the first picture…');
        show('live');
        meter();
        s.keepalive = setInterval(function () { auth(P.enc.keepalive()); }, 5000);
        s.stats = setInterval(function () { stats(s); }, 2000);
        if (f.state === 2) note('Back on the same desktop.');
        if (pending && pending.tile) {
          if (pending.pick) showApps(true);
          else ctl(P.enc.tile(pending.tile, pending.tile === 5 ? pending.arg : 0));
        }
        pending = null;
        return;
      }
      case 'TOUCH_CHALLENGE': touchAnswer(s, f); return;
      case 'TOUCH_RESULT':
        touchWait = false;
        if (session) { session.ends = f.ends_ms; session.secure = f.secure_until_ms; }
        note(f.ok ? (f.purpose === 2 ? 'Extended: open until ' + hm(Date.now() + f.ends_ms - agentNow()) + '.' : 'Passkey checked: you can type on this screen for 5 minutes.') :
          'The passkey was not accepted.');
        show('live');
        return;
      case 'NOTICE':
        if (f.kind === 1) note('The desktop closes in ' + Math.max(1, Math.round(f.value / 60)) + ' min. Tap Extend to keep it open.', true);
        else if (f.kind === 2) note('No input for a while: the desktop closes in ' + f.value + ' s.', true);
        else if (f.kind === 3 && session) { session.path = f.value; meter(); }
        return;
      case 'END':
        s.closed = true;
        toGate(END_WORDS[f.reason] || 'The desktop closed. The PC is locked.');
        return;
      case 'OFF_DONE':
        s.closed = true;
        regate('The desktop is off. Only the PC can turn it on again.');
        return;
      case 'ENROL_WAIT':
        overlay('', null);
        var same = !s.enrolPrint || s.enrolPrint === f.fingerprint;
        overlay('Check the PC shows this fingerprint: ' + f.fingerprint + '. If it matches, type the code shown in the console at the PC.' +
          (same ? '' : ' It does NOT match the passkey this device just made: type no.'));
        return;
      case 'ENROL_DONE':
        s.closed = true;
        regate(f.ok ? 'This device is set up. Tap a tile to open the desktop.' : 'The PC did not enrol this device.');
        return;
    }
  }

  function ctlMessage(s, m) {
    var f = m.fields;
    switch (m.name) {
      case 'SCREEN': {
        var first = !screen;
        screen = f;
        gen = f.gen;
        caps = f.caps;
        inputOpen = f.input_open;
        desktopKind = f.desktop;
        if (inputOpen) touchWait = false;
        layout();
        if (first) overlay('');
        $('dsk-view').hidden = !(caps & 4);
        // the button says what a tap changes to
        $('dsk-view').textContent = f.mode === 1 ? 'Focus view' : 'Whole view';
        $('dsk-sas').hidden = !(caps & 2);
        $('dsk-mode').hidden = !(caps & 1);
        if (!(caps & 1)) setMode('mouse');
        if (s.sealedReady) show('live');
        meter();
        return;
      }
      case 'CURSOR_SHAPE': {
        var c = document.createElement('canvas');
        c.width = f.width; c.height = f.height;
        var img = new ImageData(new Uint8ClampedArray(f.rgba), f.width, f.height);
        c.getContext('2d').putImageData(img, 0, 0);
        shapes[f.shape] = { canvas: c, hx: f.hot_x, hy: f.hot_y };
        if (Object.keys(shapes).length > 256) shapes = {};
        if (f.shape === shapeId) drawCursor();
        return;
      }
      case 'CURSOR_USE': shapeId = f.shape; cursorOn = f.visible; drawCursor(); return;
      case 'TILE_RESULT': {
        var name = f.tile === 5 && apps && apps[f.arg] ? apps[f.arg] : TILES[f.tile] || 'That tile';
        note(name + ' ' + (TILE_RESULT[f.result] || 'answered.'));
        return;
      }
      case 'APPS':
        apps = f.labels;
        try { sessionStorage.setItem('hive-desktop-apps', JSON.stringify(apps)); } catch (e) { /* not kept */ }
        paintApps();
        return;
    }
  }

  function broken(s, why) {
    if (S !== s || s.closed) return;
    s.closed = true;
    if (s.tx) { try { s.tx.auth.push(P.enc.close()); } catch (e) { /* closing anyway */ } }
    setTimeout(function () { if (S === s) toGate('The connection broke a protocol rule and was closed. The PC locks within a minute.'); }, 300);
  }

  function left() {
    return session ? 'The desktop stays open on the PC until it locks itself, within a minute.' : 'Nothing was opened.';
  }

  // A try that did not reach the PC: while coming back it is tried again, else it ends at the tiles.
  function fail(text) {
    if (comingBack && session && pass) return again();
    toGate(text);
  }

  // A dropped connection: the session lives on for 60 s; sign off again with one touch.
  function lost(s) {
    if (S !== s || s.closed) return;
    s.closed = true;
    if (!session || !pass) return toGate(s.endText || 'The connection to the PC was lost. Nothing was opened.');
    if (!comingBack) comingBack = s.dropAt || Date.now();
    again();
  }
  // The agent ends the session 60 s after the last auth message it got. A keepalive goes
  // every 5 s and 'disconnected' is reported a few seconds after the network goes, so the
  // drop is seen up to about 10 s after that message: trying for COME_BACK (45 s) after
  // the drop leaves the last try time to sign off.
  function again() {
    if (Date.now() - comingBack > COME_BACK) return toGate('The connection was lost for too long. The PC locks itself; tap a tile to open it again.');
    teardown();
    overlay('Connection lost. Coming back…');
    show('back', 'The desktop stays open for 60 s while this reconnects.');
    pending = null;
    setTimeout(function () { if (pass && session && !S) connect(); }, 1200);
  }

  // ---- sending ------------------------------------------------------------------------------
  function auth(b) { if (S && S.tx && !S.closed) S.tx.auth.push(b); }
  function ctl(b) { if (S && S.sealedReady && !S.closed) S.tx.ctl.push(b); }
  function ptr(b) { if (S && S.sealedReady && !S.closed) S.tx.ptr.push(b); }
  function ready() { return !!(S && S.sealedReady && !S.closed && screen); }

  // Input on a secure screen needs a recent passkey touch: ask for one instead of sending.
  function mayInput() {
    if (!ready()) return false;
    if (inputOpen) { session && (session.lastInput = Date.now()); return true; }
    askTouch(1);
    return false;
  }
  function askTouch(purpose) {
    if (touchWait || !ready()) return;
    touchWait = true;
    auth(P.enc.touchReq(purpose));
    setTimeout(function () { touchWait = false; }, 65000);
  }
  function touchAnswer(s, f) {
    P.touchChallenge(s.th, f.purpose, P.unhex(f.touch_nonce)).then(function (c) {
      if (DEV) { note('DEV: no passkey, so this touch cannot be answered.'); touchWait = false; return null; }
      return passkey(s, c, s.creds || [], f.purpose === 2 ? 'Touch your passkey to extend the desktop.' : 'Touch your passkey to type on this screen.');
    }).then(function (a) {
      if (!a || S !== s) return;
      overlay('');
      auth(P.encodeTouchAssert(a));
    }).catch(function () { touchWait = false; overlay(''); note('The passkey was not used.'); });
  }

  // ---- the picture and positions -------------------------------------------------------------
  // The video's content box on screen (object-fit: contain), transforms included.
  function contentRect() {
    var r = video.getBoundingClientRect();
    var vw = (screen && screen.view[2]) || video.videoWidth || 16, vh = (screen && screen.view[3]) || video.videoHeight || 9;
    var k = Math.min(r.width / vw, r.height / vh), w = vw * k, h = vh * k;
    return { left: r.left + (r.width - w) / 2, top: r.top + (r.height - h) / 2, width: w, height: h };
  }
  function posOf(clientX, clientY) {
    var c = contentRect();
    var fx = (clientX - c.left) / c.width, fy = (clientY - c.top) / c.height;
    // the centre of the first pixel is 0, of the last 65535
    var vw = screen ? screen.view[2] : 1, vh = screen ? screen.view[3] : 1;
    var px = fx * vw - 0.5, py = fy * vh - 0.5;
    return { x: P.toPos(vw > 1 ? px / (vw - 1) : 0), y: P.toPos(vh > 1 ? py / (vh - 1) : 0), inside: fx >= 0 && fx <= 1 && fy >= 0 && fy <= 1 };
  }
  function layout() {
    stage.style.transform = 'translate(' + panX + 'px,' + panY + 'px) scale(' + zoom + ')';
    $('dsk-fit').setAttribute('aria-pressed', zoom === 1 ? 'true' : 'false');
  }
  function setZoom(z, cx, cy) {
    var r = wrap.getBoundingClientRect();
    z = Math.max(1, Math.min(6, z));
    if (cx === undefined) { cx = r.left + r.width / 2; cy = r.top + r.height / 2; }
    var ox = cx - r.left, oy = cy - r.top;
    panX = ox - (ox - panX) * (z / zoom);
    panY = oy - (oy - panY) * (z / zoom);
    zoom = z;
    clampPan();
    layout();
  }
  function clampPan() {
    var r = wrap.getBoundingClientRect();
    panX = Math.min(0, Math.max(r.width * (1 - zoom), panX));
    panY = Math.min(0, Math.max(r.height * (1 - zoom), panY));
    if (zoom === 1) { panX = 0; panY = 0; }
  }

  var pointer = { x: -1, y: -1 };
  function drawCursor() {
    var sh = shapes[shapeId], ctx = cur.getContext('2d');
    if (!sh || !cursorOn || pointer.x < 0 || mode === 'touch') { cur.hidden = true; wrap.style.cursor = ''; return; }
    cur.hidden = false;
    wrap.style.cursor = 'none'; // the PC's own cursor is drawn; one arrow, not two
    if (cur.width !== sh.canvas.width || cur.height !== sh.canvas.height) { cur.width = sh.canvas.width; cur.height = sh.canvas.height; }
    ctx.clearRect(0, 0, cur.width, cur.height);
    ctx.drawImage(sh.canvas, 0, 0);
    var r = wrap.getBoundingClientRect();
    cur.style.transform = 'translate(' + (pointer.x - r.left - sh.hx) + 'px,' + (pointer.y - r.top - sh.hy) + 'px)';
  }

  // ---- local echo ----------------------------------------------------------------------------
  // Over a 200 ms round trip the PC's picture shows a tap or a key a quarter of a second or
  // more after it. So the page shows them at once: the pointer moves to where a finger clicked,
  // a ring marks the tap, and what is typed shows at the foot of the picture until the picture
  // has had time to catch up. On the lock screen and an admin prompt the characters are dots.
  function pointAt(x, y) {
    pointer = { x: x, y: y };
    drawCursor();
  }
  function ring(x, y) {
    var r = wrap.getBoundingClientRect();
    // left and top, not a transform: the ring's own scale would scale a translate too
    tapEl.style.left = (x - r.left) + 'px';
    tapEl.style.top = (y - r.top) + 'px';
    tapEl.classList.remove('is-on');
    void tapEl.offsetWidth; // starts the animation again
    tapEl.classList.add('is-on');
    tapEl.hidden = false;
    clearTimeout(ring.t);
    ring.t = setTimeout(function () { tapEl.hidden = true; tapEl.classList.remove('is-on'); }, 450);
  }
  var ECHO_MS = 1500, ECHO_MAX = 24, echoed = [];
  function echo(text) {
    var chars = Array.from(text);
    if (desktopKind !== 0) chars = chars.map(function () { return '\u2022'; });
    echoed = echoed.concat(chars).slice(-ECHO_MAX);
    paintEcho();
  }
  function unecho(n) {
    echoed = n ? echoed.slice(0, -n) : [];
    paintEcho();
  }
  function paintEcho() {
    clearTimeout(paintEcho.t);
    echoEl.textContent = echoed.join('');
    echoEl.hidden = !echoed.length;
    if (echoed.length) paintEcho.t = setTimeout(unecho, ECHO_MS);
  }

  // MOVE and TOUCH_MOVE together at most 120 a second; the last position of the mouse and of
  // each contact always goes out, in the order they first waited.
  var moveAt = 0, moveT = 0, moveLast = {}, moveQ = [];
  function move(p, contact) {
    var k = contact === undefined ? 'm' : contact;
    if (!(k in moveLast)) moveQ.push(k);
    moveLast[k] = { p: p, gen: gen };
    pump();
  }
  function unmove(k) {
    if (!(k in moveLast)) return;
    delete moveLast[k];
    moveQ.splice(moveQ.indexOf(k), 1);
  }
  function pump() {
    clearTimeout(moveT);
    if (!ready()) { moveLast = {}; moveQ = []; return; }
    if (!moveQ.length) return;
    var wait = 8.4 - (performance.now() - moveAt);
    if (wait > 0) { moveT = setTimeout(pump, Math.ceil(wait)); return; }
    var k = moveQ.shift(), w = moveLast[k];
    delete moveLast[k];
    moveAt = performance.now();
    ptr(k === 'm' ? P.enc.move(w.gen, w.p.x, w.p.y) : P.enc.touchMove(w.gen, k, w.p.x, w.p.y));
    pump();
  }
  function click(p, button) {
    ctl(P.enc.button(gen, button, true, p.x, p.y));
    ctl(P.enc.button(gen, button, false, p.x, p.y));
  }

  // ---- pointer, mouse and touch ------------------------------------------------------------
  // Mouse buttons follow e.buttons, so one pressed or let go while another is held is not missed.
  function mouseButtons(buttons, p) {
    P.buttonChanges(mouseDown, buttons & 31).forEach(function (c) {
      var bit = 1 << c.button;
      if (c.down) {
        if (!mayInput()) return;
        ptr(P.enc.move(gen, p.x, p.y));
        mouseDown |= bit;
      } else mouseDown &= ~bit; // a release is always applied, whatever the screen shows (section 8.6)
      ctl(P.enc.button(gen, c.button, c.down, p.x, p.y));
    });
  }
  var touches = {}, contacts = [], gesture = null;
  function setMode(m) {
    mode = m;
    var b = $('dsk-mode');
    b.setAttribute('aria-pressed', m === 'touch' ? 'true' : 'false');
    drawCursor();
  }
  function contactFor(id) {
    for (var i = 0; i < 10; i++) if (contacts[i] === undefined) { contacts[i] = id; return i; }
    return -1;
  }

  wrap.addEventListener('contextmenu', function (e) { e.preventDefault(); });
  wrap.addEventListener('pointerdown', function (e) {
    if (!ready()) return;
    e.preventDefault();
    wrap.focus({ preventScroll: true });
    try { wrap.setPointerCapture(e.pointerId); } catch (x) { /* fine */ }
    pointer = { x: e.clientX, y: e.clientY };
    var p = posOf(e.clientX, e.clientY);
    if (e.pointerType !== 'touch') {
      drawCursor();
      mouseButtons(e.buttons, p);
      return;
    }
    touches[e.pointerId] = { x0: e.clientX, y0: e.clientY, x: e.clientX, y: e.clientY, t: Date.now() };
    if (mode === 'touch') {
      if (!mayInput()) return;
      var c = contactFor(e.pointerId);
      if (c < 0) return;
      touches[e.pointerId].contact = c;
      ctl(P.enc.touch(gen, 0, c, p.x, p.y));
      ring(e.clientX, e.clientY);
      return;
    }
    touchMouseDown(e);
  });
  wrap.addEventListener('pointermove', function (e) {
    if (!ready()) return;
    pointer = { x: e.clientX, y: e.clientY };
    var p = posOf(e.clientX, e.clientY);
    if (e.pointerType !== 'touch') {
      drawCursor();
      if (e.button >= 0) mouseButtons(e.buttons, p);
      if (inputOpen) move(p);
      return;
    }
    var t = touches[e.pointerId];
    if (!t) return;
    t.x = e.clientX; t.y = e.clientY;
    if (mode === 'touch') { if (t.contact !== undefined && inputOpen) move(p, t.contact); return; }
    touchMouseMove(e, p);
  });
  function pointerEnd(e, cancelled) {
    var p = posOf(e.clientX, e.clientY);
    if (e.pointerType !== 'touch') {
      mouseButtons(cancelled ? 0 : e.buttons, p);
      return;
    }
    var t = touches[e.pointerId];
    delete touches[e.pointerId];
    if (!t) return;
    if (mode === 'touch') {
      if (t.contact !== undefined) { contacts[t.contact] = undefined; unmove(t.contact); ctl(P.enc.touch(gen, cancelled ? 2 : 1, t.contact, p.x, p.y)); }
      return;
    }
    touchMouseUp(e, t, p, cancelled);
  }
  wrap.addEventListener('pointerup', function (e) { pointerEnd(e, false); });
  wrap.addEventListener('pointercancel', function (e) { pointerEnd(e, true); });
  wrap.addEventListener('wheel', function (e) {
    if (!ready()) return;
    e.preventDefault();
    if (e.ctrlKey) { setZoom(zoom * Math.exp(-e.deltaY / 200), e.clientX, e.clientY); return; } // a trackpad pinch
    if (!mayInput()) return;
    // 120 is one notch (section 8.3): a notch is about 100 px, or 3 lines
    var k = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 360 : 1.2;
    var p = posOf(e.clientX, e.clientY);
    ctl(P.enc.wheel(gen, e.deltaX * k, -e.deltaY * k, p.x, p.y));
  }, { passive: false });

  // Touch as a mouse: tap is a click, hold is a right click, drag drags, two fingers scroll
  // (or pan a zoomed picture), pinch zooms the picture here, a two-finger tap is a right click.
  function touchMouseDown(e) {
    var ids = Object.keys(touches);
    if (ids.length === 1) {
      gesture = { kind: 'one', id: e.pointerId, dragging: false };
      gesture.hold = setTimeout(function () {
        if (!gesture || gesture.kind !== 'one' || gesture.dragging) return;
        gesture.kind = 'held';
        var t = touches[gesture.id];
        if (t && mayInput()) {
          var p = posOf(t.x, t.y);
          ptr(P.enc.move(gen, p.x, p.y));
          click(p, 1);
          pointAt(t.x, t.y);
          ring(t.x, t.y);
          note('Right click');
        }
      }, 550);
      return;
    }
    if (gesture && gesture.kind === 'one' && gesture.dragging) return; // a drag carries on
    if (gesture) clearTimeout(gesture.hold);
    var a = touches[ids[0]], b = touches[ids[1]];
    gesture = { kind: 'two', moved: false, t: Date.now(), d0: dist(a, b), z0: zoom,
      cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2, px: panX, py: panY, acc: 0 };
  }
  function dist(a, b) { return Math.hypot(a.x - b.x, a.y - b.y) || 1; }
  function touchMouseMove(e, p) {
    if (!gesture) return;
    if (gesture.kind === 'one' && e.pointerId === gesture.id) {
      var t = touches[e.pointerId];
      if (!gesture.dragging && Math.hypot(t.x - t.x0, t.y - t.y0) > 8) {
        clearTimeout(gesture.hold);
        if (!mayInput()) { gesture.kind = 'none'; return; }
        gesture.dragging = true;
        var p0 = posOf(t.x0, t.y0);
        ptr(P.enc.move(gen, p0.x, p0.y));
        ctl(P.enc.button(gen, 0, true, p0.x, p0.y));
        held.drag = true;
      }
      if (gesture.dragging) { drawCursor(); move(p); }
      return;
    }
    if (gesture.kind !== 'two') return;
    var ids = Object.keys(touches);
    if (ids.length < 2) return;
    var a = touches[ids[0]], b = touches[ids[1]];
    var cx = (a.x + b.x) / 2, cy = (a.y + b.y) / 2, ratio = dist(a, b) / gesture.d0;
    if (Math.abs(ratio - 1) > 0.12 || gesture.pinch) {
      gesture.pinch = true; gesture.moved = true;
      setZoom(gesture.z0 * ratio, cx, cy);
      return;
    }
    var dy = cy - gesture.cy, dx = cx - gesture.cx;
    if (Math.hypot(dx, dy) > 6) gesture.moved = true;
    if (!gesture.moved) return;
    if (zoom > 1) {
      panX = gesture.px + dx; panY = gesture.py + dy; clampPan(); layout();
      return;
    }
    // scroll: 40 px of finger travel is one notch
    var notch = Math.trunc((dy - gesture.acc) / 40);
    if (notch && mayInput()) {
      var pc = posOf(cx, cy);
      ctl(P.enc.wheel(gen, 0, notch * 120, pc.x, pc.y));
      gesture.acc += notch * 40;
    }
  }
  function touchMouseUp(e, t, p, cancelled) {
    if (!gesture) return;
    if (gesture.kind === 'one' && e.pointerId === gesture.id) {
      clearTimeout(gesture.hold);
      if (gesture.dragging) {
        delete held.drag;
        ctl(P.enc.button(gen, 0, false, p.x, p.y));
      } else if (!cancelled && mayInput()) {
        ptr(P.enc.move(gen, p.x, p.y));
        click(p, 0);
        pointAt(e.clientX, e.clientY);
        ring(e.clientX, e.clientY);
      }
      gesture = null;
      return;
    }
    if (gesture.kind === 'two') {
      if (!gesture.moved && !cancelled && Date.now() - gesture.t < 400 && mayInput()) {
        var q = posOf(gesture.cx, gesture.cy);
        click(q, 1);
        pointAt(gesture.cx, gesture.cy);
        ring(gesture.cx, gesture.cy);
        note('Right click');
      }
      if (!Object.keys(touches).length) gesture = null;
      else gesture.kind = 'done';
      return;
    }
    if (!Object.keys(touches).length) gesture = null;
  }

  // ---- keys --------------------------------------------------------------------------------
  var MODS = { ctrl: 'ControlLeft', alt: 'AltLeft', shift: 'ShiftLeft', win: 'MetaLeft' };
  function key(code, down) {
    var k = P.scancode(code);
    if (!k) return false;
    if (down && !mayInput()) return true;
    if (down) held[code] = true; else delete held[code];
    ctl(P.enc.key(gen, k.scancode, down, k.extended));
    return true;
  }
  // A key from the row, with any latched modifiers held round it.
  function press(code) {
    var mods = Object.keys(latched).filter(function (m) { return latched[m]; });
    if (!mayInput()) return;
    mods.forEach(function (m) { key(MODS[m], true); });
    key(code, true);
    key(code, false);
    mods.slice().reverse().forEach(function (m) { key(MODS[m], false); });
    unlatch();
  }
  function unlatch() {
    latched = {};
    keysEl.querySelectorAll('[data-mod]').forEach(function (b) { b.setAttribute('aria-pressed', 'false'); });
  }
  function release() {
    ctl(P.enc.release());
    moveLast = {};
    moveQ = [];
    held = {};
    mouseDown = 0;
    unlatch();
  }
  function typing(e) {
    var t = e.target;
    return t && (t === pasteT || (t.tagName === 'INPUT' && t !== typeEl) || t.tagName === 'TEXTAREA' && t !== typeEl);
  }
  document.addEventListener('keydown', function (e) {
    if (!ready() || typing(e) || e.isComposing) return;
    if (e.target === typeEl && !e.code) return; // the on-screen keyboard: its input event types
    var mods = Object.keys(latched).filter(function (m) { return latched[m]; });
    if (mods.length && !e.repeat && P.scancode(e.code) && !/^(Control|Alt|Shift|Meta|OS)/.test(e.code)) {
      e.preventDefault();
      press(e.code);
      return;
    }
    if (key(e.code, true)) {
      e.preventDefault();
      if (ready() && inputOpen) echoKey(e);
    }
  });
  // A key from a keyboard, shown as it types: a character, Backspace takes one back, Enter
  // and Escape end the line. Shortcuts show nothing.
  function echoKey(e) {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    if (e.code === 'Backspace') unecho(1);
    else if (e.code === 'Enter' || e.code === 'NumpadEnter' || e.code === 'Escape') unecho();
    else if (e.key && Array.from(e.key).length === 1) echo(e.key);
  }
  document.addEventListener('keyup', function (e) {
    if (!S || typing(e)) return;
    if (held[e.code]) { key(e.code, false); e.preventDefault(); }
  });
  // The on-screen keyboard (iPad, phone): what it types goes as TEXT; Backspace and Enter as keys.
  typeEl.addEventListener('beforeinput', function (e) {
    if (!ready()) return;
    e.preventDefault();
    if (e.inputType === 'deleteContentBackward') { if (ready() && inputOpen) unecho(1); press('Backspace'); return; }
    if (e.inputType === 'insertLineBreak' || e.inputType === 'insertParagraph') { if (ready() && inputOpen) unecho(); press('Enter'); return; }
    var data = e.data || (e.dataTransfer && e.dataTransfer.getData('text')) || '';
    if (data && sendText(data)) echo(data);
  });
  typeEl.addEventListener('input', function () { typeEl.value = ''; });
  function sendText(text) {
    if (!mayInput()) return false;
    var parts = P.textPieces(text);
    parts.forEach(function (part) { ctl(P.enc.text(gen, part)); });
    return parts.length > 0;
  }

  keysEl.addEventListener('mousedown', function (e) { if (e.target.closest('button')) e.preventDefault(); });
  keysEl.addEventListener('click', function (e) {
    var b = e.target.closest('button');
    if (!b || b.disabled) return;
    var mod = b.getAttribute('data-mod'), k = b.getAttribute('data-key');
    if (mod) { latched[mod] = !latched[mod]; b.setAttribute('aria-pressed', latched[mod] ? 'true' : 'false'); return; }
    if (k) { press(k); return; }
    var what = b.id;
    if (what === 'dsk-sas') { if (mayInput()) { auth(P.enc.sas()); note('Ctrl+Alt+Del sent.'); } return; }
    if (what === 'dsk-kbd') { typeEl.focus(); return; }
    if (what === 'dsk-paste-open') { openPaste(); return; }
  });

  // ---- paste: check it, then it is typed as characters ---------------------------------------
  function openPaste() {
    pasteBox.hidden = false;
    pasteT.value = '';
    var go = function () { pasteT.focus(); };
    if (navigator.clipboard && navigator.clipboard.readText) {
      navigator.clipboard.readText().then(function (t) { pasteT.value = t || ''; go(); }, go);
    } else go();
  }
  $('dsk-paste-send').addEventListener('click', function () {
    var t = pasteT.value;
    if (!t) return;
    if (sendText(t)) { pasteT.value = ''; pasteBox.hidden = true; note('Typed ' + t.length + ' characters on the PC.'); }
  });
  $('dsk-paste-cancel').addEventListener('click', function () { pasteT.value = ''; pasteBox.hidden = true; });

  // ---- the strip: tiles during a session, the app list, view, zoom, extend, close -----------
  var stripArmed = null;
  stripEl.addEventListener('click', function (e) {
    var b = e.target.closest('button[data-tile]');
    if (!b || !ready()) return;
    var tile = +b.getAttribute('data-tile');
    if (tile === 5) { showApps(appsEl.hidden); return; }
    if (stripArmed !== b) {
      if (stripArmed) stripArmed.classList.remove('is-armed');
      stripArmed = b;
      b.classList.add('is-armed');
      clearTimeout(stripEl.t);
      stripEl.t = setTimeout(function () { if (stripArmed) stripArmed.classList.remove('is-armed'); stripArmed = null; }, 6000);
      note('Tap ' + TILES[tile] + ' again to open it on the PC.');
      return;
    }
    b.classList.remove('is-armed');
    stripArmed = null;
    if (session) session.title = TILES[tile];
    ctl(P.enc.tile(tile, 0));
    show('live');
  });
  function showApps(on) {
    appsEl.hidden = !on;
    paintApps();
  }
  function paintApps() {
    var list = appsEl.querySelector('ul');
    list.textContent = '';
    if (!apps || !apps.length) {
      var li = document.createElement('li');
      li.className = 'mute';
      li.textContent = apps ? 'This PC has no apps on its list.' : 'The PC sends its app list once the desktop is open.';
      list.appendChild(li);
      return;
    }
    apps.forEach(function (label, i) {
      var li = document.createElement('li'), b = document.createElement('button');
      b.type = 'button';
      b.className = 'btn btn--s';
      b.textContent = label;
      b.setAttribute('data-app', String(i));
      li.appendChild(b);
      list.appendChild(li);
    });
  }
  appsEl.addEventListener('click', function (e) {
    var b = e.target.closest('button[data-app]');
    if (b) {
      var i = +b.getAttribute('data-app');
      if (!gate.hidden) { appsEl.hidden = true; tap($('dsk-tile-5'), 'open', 5, i); return; }
      if (!ready()) return;
      if (session) session.title = apps[i];
      ctl(P.enc.tile(5, i));
      appsEl.hidden = true;
      show('live');
      return;
    }
    if (e.target.closest('#dsk-apps-close')) appsEl.hidden = true;
  });
  $('dsk-close').addEventListener('click', function () {
    if (!S || !S.tx) return toGate('Closed. ' + left());
    var s = S;
    auth(P.enc.close());
    overlay('Closing and locking the PC…');
    setTimeout(function () { if (S === s) toGate(END_WORDS[1]); }, 4000);
  });
  $('dsk-extend').addEventListener('click', function () { if (ready()) askTouch(2); });
  lockEl.querySelector('button').addEventListener('click', function () { if (ready()) askTouch(1); });
  $('dsk-view').addEventListener('click', function () { if (ready() && screen) ctl(P.enc.view(screen.mode === 1 ? 0 : 1)); });
  $('dsk-mode').addEventListener('click', function () { setMode(mode === 'touch' ? 'mouse' : 'touch'); });
  $('dsk-fit').addEventListener('click', function () { zoom = 1; panX = panY = 0; layout(); });
  $('dsk-zoom').addEventListener('click', function () { setZoom(zoom * 1.5); });
  var fsB = $('dsk-full');
  if (!document.fullscreenEnabled || !live.requestFullscreen) fsB.hidden = true;
  fsB.addEventListener('click', function () {
    if (document.fullscreenElement) document.exitFullscreen().catch(function () {});
    else live.requestFullscreen().catch(function () { note('Full screen is not available here.'); });
  });

  // ---- the link meter and the link test (ladder.md section 6) --------------------------------
  var last = null, sample = { rtt: 0, loss: 0, kbps: 0, fps: 0 }, test = null;
  function stats(s) {
    if (!s.pc || S !== s) return;
    s.pc.getStats().then(function (rep) {
      var inb = null, pair = null;
      rep.forEach(function (r) {
        if (r.type === 'inbound-rtp' && r.kind === 'video') inb = r;
        if (r.type === 'candidate-pair' && r.nominated && r.state === 'succeeded') pair = r;
      });
      var now = performance.now();
      if (inb) {
        if (last) {
          var dt = (now - last.t) / 1000, got = inb.packetsReceived - last.rx, lostN = inb.packetsLost - last.lost;
          sample.kbps = Math.max(0, (inb.bytesReceived - last.bytes) * 8 / 1000 / dt);
          sample.loss = got + lostN > 0 ? Math.max(0, lostN) * 1000 / (got + lostN) : 0;
        }
        sample.fps = inb.framesPerSecond || 0;
        last = { t: now, bytes: inb.bytesReceived, rx: inb.packetsReceived, lost: inb.packetsLost };
      }
      if (pair && pair.currentRoundTripTime !== undefined) sample.rtt = pair.currentRoundTripTime * 1000;
      if (test) { test.rtt.push(sample.rtt); test.kbps.push(sample.kbps); test.fps.push(sample.fps); test.loss.push(sample.loss); }
      meter();
    }).catch(function () { /* stats are best effort */ });
  }
  function meter() {
    if (!session) { meterEl.textContent = ''; return; }
    var parts = [PATHS[session.path] || PATHS[0]];
    if (sample.rtt) parts.push(Math.round(sample.rtt) + ' ms');
    parts.push((sample.loss / 10).toFixed(1) + '% loss');
    parts.push((sample.kbps / 1000).toFixed(1) + ' Mbit/s');
    parts.push(Math.round(sample.fps) + ' fps');
    if (screen && RUNGS[screen.rung]) parts.push(RUNGS[screen.rung]);
    meterEl.textContent = parts.join(' · ');
    meterEl.setAttribute('data-path', String(session.path));
  }
  function pct(list, p) {
    var a = list.filter(function (x) { return x > 0; }).sort(function (x, y) { return x - y; });
    return a.length ? a[Math.min(a.length - 1, Math.floor(p * a.length))] : 0;
  }
  function avg(list) { return list.length ? list.reduce(function (x, y) { return x + y; }, 0) / list.length : 0; }
  $('dsk-test').addEventListener('click', function () {
    if (!ready() || test) return;
    var b = $('dsk-test');
    b.disabled = true;
    test = { rtt: [], kbps: [], fps: [], loss: [], at: Date.now() };
    note('Measuring the link for 30 s…', true);
    S.linkTest = setTimeout(function () {
      var t = test;
      test = null;
      b.disabled = false;
      if (!t || !ready()) return;
      var f = { seconds: 30, rtt_p50: pct(t.rtt, 0.5), rtt_p95: pct(t.rtt, 0.95), loss_permille: avg(t.loss),
        kbps: avg(t.kbps), fps: avg(t.fps), rung: screen ? screen.rung : 0 };
      auth(P.enc.linkReport(f));
      note('Link test sent to the PC’s log: ' + Math.round(f.rtt_p50) + ' ms median, ' + Math.round(f.rtt_p95) +
        ' ms at worst, ' + (f.loss_permille / 10).toFixed(1) + '% loss, ' + (f.kbps / 1000).toFixed(1) + ' Mbit/s.');
    }, 30000);
  });

  // ---- the page losing focus lets go of everything held --------------------------------------
  window.addEventListener('blur', function () { if (ready()) release(); });
  document.addEventListener('visibilitychange', function () { if (document.hidden && ready()) release(); });
  // Leaving the page for good closes the desktop (and so locks the PC); a suspended page
  // falls silent and comes back within 60 s instead.
  window.addEventListener('pagehide', function (e) {
    if (e.persisted || !S || !S.tx) return;
    release();
    auth(P.enc.close());
  });
  window.addEventListener('resize', function () { clampPan(); layout(); drawCursor(); });

  // ---- the gate's own buttons ------------------------------------------------------------------
  gate.addEventListener('click', function (e) {
    var b = e.target.closest('button[data-op]');
    if (!b || b.disabled) return;
    var op = b.getAttribute('data-op'), tile = +(b.getAttribute('data-tile') || 0);
    if (op === 'open' && tile === 5 && !(armed && armed.btn === b)) {
      // The app list comes from the PC; the last one seen is offered, else pick once open.
      if (apps && apps.length) { showApps(true); return; }
      tap(b, 'open', 5, null);
      return;
    }
    tap(b, op, tile, tile === 5 ? 0 : undefined);
  });
  if (devEl) devEl.hidden = !DEV;
  show('closed', 'Pick what to open. Each tile asks for its own confirm.');
  try {
    gnote.textContent = sessionStorage.getItem('hive-desktop-note') || '';
    sessionStorage.removeItem('hive-desktop-note');
  } catch (e) { /* none kept */ }
  paintApps();
})();
