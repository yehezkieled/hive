/* The Desktop protocol, version 1, as the desk's page speaks it (docs/desktop/protocol.md).
 *
 * Pure: bytes in, bytes out, and WebCrypto. No page, no network. The page script
 * (desktop_client.js) drives it; tests/desktop_protocol/client_vectors.mjs checks every
 * byte against docs/desktop/vectors/v1.json under Node. Section numbers are protocol.md's.
 * All multi-byte integers are big-endian. Every decoder refuses a wrong length, an unknown
 * type or a field out of range by throwing, which the page treats as a protocol error.
 */
(function (root) {
  'use strict';
  var subtle = root.crypto.subtle;
  var utf8 = new TextEncoder();
  var VERSION = 1;
  var NONCE = 32, POINT = 65;

  // ---- message types (sections 6.3 and 8) --------------------------------------------------
  var T = {
    HELLO: 0x01, CHALLENGE: 0x02, ASSERT: 0x03, REFUSE: 0x04, ENROL_KEY: 0x05, ENROL_PROVE: 0x06,
    DEV_ASSERT: 0x07,
    KEEPALIVE: 0x10, TOUCH_REQ: 0x11, TOUCH_ASSERT: 0x12, CLOSE: 0x13, LINK_REPORT: 0x14, SAS: 0x15,
    READY: 0x20, TOUCH_CHALLENGE: 0x21, TOUCH_RESULT: 0x22, NOTICE: 0x23, END: 0x24,
    OFF_DONE: 0x25, ENROL_WAIT: 0x26, ENROL_DONE: 0x27,
    KEY: 0x30, BUTTON: 0x31, WHEEL: 0x32, TOUCH: 0x33, TILE: 0x34, VIEW: 0x35, TEXT: 0x36,
    RELEASE: 0x37,
    MOVE: 0x40, TOUCH_MOVE: 0x41,
    SCREEN: 0x50, CURSOR_SHAPE: 0x51, CURSOR_USE: 0x52, TILE_RESULT: 0x53, APPS: 0x54
  };
  var INTENT = { open: 1, off: 2, enrol: 3 };
  var KEY_NAMES = ['auth c2s', 'auth s2c', 'ctl c2s', 'ctl s2c', 'ptr c2s'];
  var LIMIT = {
    credentialId: 255, credentials: 8, authData: 256, clientData: 1024, signature: 72,
    text: 4096, cursor: 64, apps: 16, label: 32, frame: 16640
  };

  function ProtocolError(message) {
    var e = new Error('protocol: ' + message);
    e.protocol = true;
    return e;
  }

  // ---- bytes -------------------------------------------------------------------------------
  function bytes(v) {
    if (v instanceof Uint8Array) return v;
    if (v instanceof ArrayBuffer) return new Uint8Array(v);
    if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
    throw ProtocolError('not bytes');
  }
  function cat() {
    var n = 0, i, parts = [];
    for (i = 0; i < arguments.length; i++) { parts.push(bytes(arguments[i])); n += parts[i].length; }
    var out = new Uint8Array(n), at = 0;
    for (i = 0; i < parts.length; i++) { out.set(parts[i], at); at += parts[i].length; }
    return out;
  }
  function hex(b) {
    b = bytes(b);
    var s = '';
    for (var i = 0; i < b.length; i++) s += (b[i] < 16 ? '0' : '') + b[i].toString(16);
    return s;
  }
  function unhex(s) {
    if (typeof s !== 'string' || s.length % 2 || /[^0-9a-fA-F]/.test(s)) throw ProtocolError('hex');
    var out = new Uint8Array(s.length / 2);
    for (var i = 0; i < out.length; i++) out[i] = parseInt(s.substr(i * 2, 2), 16);
    return out;
  }
  function b64url(b) {
    b = bytes(b);
    var s = '';
    for (var i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  function fromB64url(s) {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    var raw = atob(s), out = new Uint8Array(raw.length);
    for (var i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
  }
  function equal(a, b) {
    if (a.length !== b.length) return false;
    var d = 0;
    for (var i = 0; i < a.length; i++) d |= a[i] ^ b[i];
    return d === 0;
  }
  function random(n) {
    var out = new Uint8Array(n);
    root.crypto.getRandomValues(out);
    return out;
  }

  // A writer of fixed-layout messages.
  function W(type) { this.p = [type]; }
  W.prototype.u8 = function (n) { this.p.push(n & 255); return this; };
  W.prototype.u16 = function (n) { this.p.push((n >>> 8) & 255, n & 255); return this; };
  W.prototype.i16 = function (n) { return this.u16(n < 0 ? n + 65536 : n); };
  W.prototype.u32 = function (n) {
    this.p.push((n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255);
    return this;
  };
  W.prototype.raw = function (b) {
    b = bytes(b);
    for (var i = 0; i < b.length; i++) this.p.push(b[i]);
    return this;
  };
  W.prototype.short = function (b, limit) {
    b = bytes(b);
    if (!(b.length > 0 && b.length <= limit)) throw ProtocolError('length');
    return this.u8(b.length).raw(b);
  };
  W.prototype.long = function (b, limit) {
    b = bytes(b);
    if (!(b.length > 0 && b.length <= limit)) throw ProtocolError('length');
    return this.u16(b.length).raw(b);
  };
  W.prototype.done = function () { return new Uint8Array(this.p); };

  // A reader that refuses truncation and trailing bytes.
  function R(b) { this.b = bytes(b); this.at = 0; }
  R.prototype.take = function (n) {
    if (n < 0 || this.at + n > this.b.length) throw ProtocolError('truncated');
    var out = this.b.slice(this.at, this.at + n);
    this.at += n;
    return out;
  };
  R.prototype.u8 = function () { return this.take(1)[0]; };
  R.prototype.u16 = function () { var b = this.take(2); return (b[0] << 8) | b[1]; };
  R.prototype.i16 = function () { var n = this.u16(); return n >= 32768 ? n - 65536 : n; };
  R.prototype.u32 = function () { var b = this.take(4); return ((b[0] << 24) >>> 0) + (b[1] << 16) + (b[2] << 8) + b[3]; };
  R.prototype.u64 = function () {
    var hi = this.u32(), lo = this.u32();
    if (hi >= 0x200000) throw ProtocolError('u64 too large');
    return hi * 4294967296 + lo;
  };
  R.prototype.short = function (limit) {
    var n = this.u8();
    if (!(n > 0 && n <= limit)) throw ProtocolError('length');
    return this.take(n);
  };
  R.prototype.end = function () { if (this.at !== this.b.length) throw ProtocolError('trailing bytes'); };

  // ---- sign-off (sections 6.2 to 6.5) ------------------------------------------------------
  var LABEL_SIGNOFF = utf8.encode('hive-desktop/1 signoff\0');
  var LABEL_TOUCH = utf8.encode('hive-desktop/1 touch\0');
  var LABEL_PROVE = utf8.encode('hive-desktop/1 enrol-prove\0');

  function sha256(b) {
    return subtle.digest('SHA-256', bytes(b)).then(function (d) { return new Uint8Array(d); });
  }

  // A fresh P-256 key pair for one sign-off; the private key never leaves WebCrypto.
  function ephemeral() {
    return subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits'])
      .then(function (pair) {
        return subtle.exportKey('raw', pair.publicKey).then(function (raw) {
          return { privateKey: pair.privateKey, point: new Uint8Array(raw) };
        });
      });
  }

  function encodeHello(intent, clientNonce, clientEph) {
    if (bytes(clientNonce).length !== NONCE || bytes(clientEph).length !== POINT) throw ProtocolError('length');
    if (intent !== 1 && intent !== 2 && intent !== 3) throw ProtocolError('intent');
    return new W(T.HELLO).u8(VERSION).u8(intent).raw(clientNonce).raw(clientEph).done();
  }

  function decodeChallenge(b) {
    var r = new R(b);
    if (r.u8() !== T.CHALLENGE) throw ProtocolError('challenge');
    if (r.u8() !== VERSION) throw ProtocolError('version');
    var out = { serverNonce: r.take(NONCE), serverEph: r.take(POINT), identitySig: r.take(64), credentials: [] };
    var count = r.u8();
    if (count > LIMIT.credentials) throw ProtocolError('too many credentials');
    for (var i = 0; i < count; i++) out.credentials.push(r.short(LIMIT.credentialId));
    r.end();
    if (out.serverEph[0] !== 4) throw ProtocolError('point');
    return out;
  }

  // T: every field fixed length, so the concatenation has one reading.
  function transcript(intent, clientNonce, clientEph, serverNonce, serverEph, identity, origin) {
    var fields = [[clientNonce, NONCE], [serverNonce, NONCE], [clientEph, POINT], [serverEph, POINT], [identity, POINT]];
    for (var i = 0; i < fields.length; i++) {
      if (bytes(fields[i][0]).length !== fields[i][1]) throw ProtocolError('transcript field length');
    }
    return sha256(utf8.encode(origin)).then(function (originHash) {
      return cat(LABEL_SIGNOFF, new Uint8Array([VERSION, intent]), clientNonce, clientEph,
        serverNonce, serverEph, identity, originHash);
    });
  }

  // The agent's signature over T with its pinned identity key, as 64 bytes r || s.
  function verifyIdentity(identityPoint, signature, t) {
    if (bytes(signature).length !== 64) return Promise.resolve(false);
    return subtle.importKey('raw', bytes(identityPoint), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify'])
      .then(function (key) {
        return subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, bytes(signature), bytes(t));
      })
      .catch(function () { return false; });
  }

  // key(name) = HKDF-SHA-256(ECDH X coordinate, salt th, info "hive-desktop/1 key " name).
  function deriveFromShared(shared, th, extractable) {
    return subtle.importKey('raw', bytes(shared), 'HKDF', false, ['deriveKey', 'deriveBits']).then(function (ikm) {
      return Promise.all(KEY_NAMES.map(function (name) {
        return subtle.deriveKey(
          { name: 'HKDF', hash: 'SHA-256', salt: bytes(th), info: utf8.encode('hive-desktop/1 key ' + name) },
          ikm, { name: 'AES-GCM', length: 256 }, !!extractable, ['encrypt', 'decrypt']);
      })).then(function (keys) {
        var out = {};
        KEY_NAMES.forEach(function (name, i) { out[name] = keys[i]; });
        return out;
      });
    });
  }
  function sharedSecret(privateKey, peerPoint) {
    return subtle.importKey('raw', bytes(peerPoint), { name: 'ECDH', namedCurve: 'P-256' }, false, [])
      .then(function (peer) { return subtle.deriveBits({ name: 'ECDH', public: peer }, privateKey, 256); })
      .then(function (bits) { return new Uint8Array(bits); });
  }
  function deriveKeys(privateKey, serverEph, th) {
    return sharedSecret(privateKey, serverEph).then(function (shared) { return deriveFromShared(shared, th); });
  }

  function touchChallenge(th, purpose, nonce) {
    return sha256(cat(LABEL_TOUCH, th, new Uint8Array([purpose]), nonce));
  }
  function proveChallenge(th, proveNonce) { return sha256(cat(LABEL_PROVE, th, proveNonce)); }

  // ASSERT's four fields (and TOUCH_ASSERT's, after its own type byte).
  function assertionBody(a) {
    return new W(0).short(a.credentialId, LIMIT.credentialId).long(a.authenticatorData, LIMIT.authData)
      .long(a.clientDataJSON, LIMIT.clientData).short(a.signature, LIMIT.signature).done().slice(1);
  }
  function encodeAssert(a) { return cat(new Uint8Array([T.ASSERT]), assertionBody(a)); }
  function encodeTouchAssert(a) { return cat(new Uint8Array([T.TOUCH_ASSERT]), assertionBody(a)); }
  function encodeEnrolKey(credentialId, point) {
    if (bytes(point).length !== POINT || bytes(point)[0] !== 4) throw ProtocolError('point');
    return new W(T.ENROL_KEY).short(credentialId, LIMIT.credentialId).raw(point).done();
  }
  function encodeDevAssert() { return new Uint8Array([T.DEV_ASSERT]); }

  // The first 10 bytes of SHA-256 of the 65-byte key, as five groups of four hex digits.
  function fingerprint(point) {
    return sha256(point).then(function (d) { return fingerprintText(d.slice(0, 10)); });
  }
  function fingerprintText(ten) {
    var h = hex(ten).toUpperCase();
    return [0, 4, 8, 12, 16].map(function (i) { return h.substr(i, 4); }).join('-');
  }

  // The unsealed agent messages of section 6.3, in the order a sign-off meets them.
  function decodeUnsealed(b) {
    b = bytes(b);
    if (!b.length) throw ProtocolError('empty');
    var r;
    switch (b[0]) {
      case T.CHALLENGE: return { name: 'CHALLENGE', fields: decodeChallenge(b) };
      case T.REFUSE:
        if (b.length !== 2) throw ProtocolError('refuse');
        return { name: 'REFUSE', fields: { reason: b[1] } };
      case T.ENROL_PROVE:
        r = new R(b); r.u8();
        var nonce = r.take(NONCE); r.end();
        return { name: 'ENROL_PROVE', fields: { prove_nonce: nonce } };
      default: throw ProtocolError('unsealed type');
    }
  }

  // ---- sealing (section 7) -----------------------------------------------------------------
  function nonceOf(counter) {
    var head = new Uint8Array(8), hi = Math.floor(counter / 4294967296), lo = counter >>> 0;
    head[0] = hi >>> 24 & 255; head[1] = hi >>> 16 & 255; head[2] = hi >>> 8 & 255; head[3] = hi & 255;
    head[4] = lo >>> 24 & 255; head[5] = lo >>> 16 & 255; head[6] = lo >>> 8 & 255; head[7] = lo & 255;
    return head;
  }
  function counterOf(head) {
    var hi = ((head[0] << 24) >>> 0) + (head[1] << 16) + (head[2] << 8) + head[3];
    var lo = ((head[4] << 24) >>> 0) + (head[5] << 16) + (head[6] << 8) + head[7];
    if (hi >= 0x200000) return -1;
    return hi * 4294967296 + lo;
  }
  function seal(key, counter, plaintext) {
    var head = nonceOf(counter);
    return subtle.encrypt({ name: 'AES-GCM', iv: cat(new Uint8Array(4), head) }, key, bytes(plaintext))
      .then(function (ct) { return cat(head, ct); });
  }
  function openFrame(key, frame) {
    frame = bytes(frame);
    if (frame.length < 25 || frame.length > LIMIT.frame) return Promise.reject(ProtocolError('frame size'));
    var head = frame.slice(0, 8), counter = counterOf(head);
    if (counter < 0) return Promise.reject(ProtocolError('counter'));
    return subtle.decrypt({ name: 'AES-GCM', iv: cat(new Uint8Array(4), head) }, key, frame.slice(8))
      .then(function (pt) { return { counter: counter, plaintext: new Uint8Array(pt) }; },
        function () { throw ProtocolError('seal'); });
  }

  // One direction of one channel: a sender never reuses a counter. Sends are chained so
  // frames leave in counter order even though WebCrypto is asynchronous.
  function Sender(key, send) {
    this.key = key; this.next = 0; this.send = send; this.chain = Promise.resolve();
  }
  Sender.prototype.push = function (plaintext) {
    var self = this, counter = this.next++;
    this.chain = this.chain.then(function () { return seal(self.key, counter, plaintext); })
      .then(function (frame) { self.send(frame); });
    return this.chain;
  };

  // auth and ctl: exactly the next counter, else the session is broken (section 7.2).
  function OrderedReceiver(key) { this.key = key; this.next = 0; this.chain = Promise.resolve(); }
  OrderedReceiver.prototype.accept = function (frame) {
    var self = this;
    var p = this.chain.then(function () { return openFrame(self.key, frame); }).then(function (o) {
      if (o.counter !== self.next) throw ProtocolError('counter');
      self.next++;
      return o.plaintext;
    });
    this.chain = p.catch(function () {});
    return p;
  };

  // ---- sealed messages (section 8) ---------------------------------------------------------
  function pos(n) {
    n = Math.round(n);
    return n < 0 ? 0 : n > 65535 ? 65535 : n;
  }
  function u16of(n, what) {
    if (!(n >= 0 && n <= 65535 && n === Math.floor(n))) throw ProtocolError(what);
    return n;
  }
  var enc = {
    key: function (gen, scancode, down, extended) {
      if (!(scancode >= 1 && scancode <= 0x7f)) throw ProtocolError('scancode');
      return new W(T.KEY).u16(u16of(gen, 'gen')).u8((down ? 1 : 0) | (extended ? 2 : 0)).u8(scancode).done();
    },
    button: function (gen, button, down, x, y) {
      if (!(button >= 0 && button <= 4)) throw ProtocolError('button');
      return new W(T.BUTTON).u16(u16of(gen, 'gen')).u8(button).u8(down ? 1 : 0).u16(pos(x)).u16(pos(y)).done();
    },
    wheel: function (gen, dx, dy, x, y) {
      var c = function (n) { n = Math.round(n); return n < -32768 ? -32768 : n > 32767 ? 32767 : n; };
      return new W(T.WHEEL).u16(u16of(gen, 'gen')).i16(c(dx)).i16(c(dy)).u16(pos(x)).u16(pos(y)).done();
    },
    touch: function (gen, phase, contact, x, y) {
      if ([0, 1, 2].indexOf(phase) < 0 || !(contact >= 0 && contact <= 9)) throw ProtocolError('touch');
      return new W(T.TOUCH).u16(u16of(gen, 'gen')).u8(phase).u8(contact).u16(pos(x)).u16(pos(y)).done();
    },
    tile: function (tile, arg) {
      if (!(tile >= 1 && tile <= 6) || !(arg >= 0 && arg <= 255)) throw ProtocolError('tile');
      return new W(T.TILE).u8(tile).u8(arg).done();
    },
    view: function (mode) {
      if (mode !== 0 && mode !== 1) throw ProtocolError('view');
      return new W(T.VIEW).u8(mode).done();
    },
    text: function (gen, text) {
      var raw = utf8.encode(text);
      if (!(raw.length > 0 && raw.length <= LIMIT.text)) throw ProtocolError('text');
      if (!textAllowed(text)) throw ProtocolError('text characters');
      return new W(T.TEXT).u16(u16of(gen, 'gen')).u16(raw.length).raw(raw).done();
    },
    release: function () { return new Uint8Array([T.RELEASE]); },
    move: function (gen, x, y) { return new W(T.MOVE).u16(u16of(gen, 'gen')).u16(pos(x)).u16(pos(y)).done(); },
    touchMove: function (gen, contact, x, y) {
      if (!(contact >= 0 && contact <= 9)) throw ProtocolError('touch');
      return new W(T.TOUCH_MOVE).u16(u16of(gen, 'gen')).u8(contact).u16(pos(x)).u16(pos(y)).done();
    },
    keepalive: function () { return new Uint8Array([T.KEEPALIVE]); },
    touchReq: function (purpose) {
      if (purpose !== 1 && purpose !== 2) throw ProtocolError('purpose');
      return new Uint8Array([T.TOUCH_REQ, purpose]);
    },
    close: function () { return new Uint8Array([T.CLOSE]); },
    sas: function () { return new Uint8Array([T.SAS]); },
    linkReport: function (f) {
      var c = function (n, max) { n = Math.round(n || 0); return n < 0 ? 0 : n > max ? max : n; };
      return new W(T.LINK_REPORT).u8(c(f.seconds, 255)).u16(c(f.rtt_p50, 65535)).u16(c(f.rtt_p95, 65535))
        .u16(c(f.loss_permille, 65535)).u32(c(f.kbps, 4294967295)).u8(c(f.fps, 255)).u8(c(f.rung, 255)).done();
    }
  };

  // TEXT may hold a line feed and a tab; any other character below U+0020, and U+007F, is
  // a protocol error (section 8.3).
  function textAllowed(text) { return !/[\u0000-\u0008\u000b-\u001f\u007f]/.test(text); }

  // What the page has to send as TEXT: CR LF and CR become LF, other control characters
  // go, and the rest is cut into pieces of at most 4096 bytes on character boundaries.
  function textPieces(text) {
    var clean = String(text).replace(/\r\n?/g, '\n').replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, '');
    var out = [], cur = '', size = 0;
    for (var ch of clean) {
      var n = utf8.encode(ch).length;
      if (size + n > LIMIT.text) { out.push(cur); cur = ''; size = 0; }
      cur += ch; size += n;
    }
    if (cur) out.push(cur);
    return out;
  }

  var decoders = {
    'auth s2c': function (r, type) {
      switch (type) {
        case T.READY: {
          var f = { session_id: hex(r.take(16)), state: r.u8(), now_ms: r.u64(), ends_ms: r.u64(),
            secure_until_ms: r.u64(), idle_s: r.u16(), silence_s: r.u16(), path: r.u8() };
          var label = r.short(LIMIT.label);
          if (f.state !== 1 && f.state !== 2) throw ProtocolError('ready state');
          if (f.path > 3) throw ProtocolError('path');
          if (!/^[A-Za-z0-9 ._-]+$/.test(String.fromCharCode.apply(null, label))) throw ProtocolError('label');
          f.label = String.fromCharCode.apply(null, label);
          return ['READY', f];
        }
        case T.TOUCH_CHALLENGE: {
          var purpose = r.u8();
          if (purpose !== 1 && purpose !== 2) throw ProtocolError('purpose');
          return ['TOUCH_CHALLENGE', { purpose: purpose, touch_nonce: hex(r.take(NONCE)) }];
        }
        case T.TOUCH_RESULT: {
          var tr = { purpose: r.u8(), ok: r.u8(), ends_ms: r.u64(), secure_until_ms: r.u64() };
          if (tr.ok > 1 || (tr.purpose !== 1 && tr.purpose !== 2)) throw ProtocolError('touch result');
          tr.ok = tr.ok === 1;
          return ['TOUCH_RESULT', tr];
        }
        case T.NOTICE: {
          var kind = r.u8();
          if (kind < 1 || kind > 3) throw ProtocolError('notice');
          return ['NOTICE', { kind: kind, value: r.u64() }];
        }
        case T.END: {
          var reason = r.u8();
          if (reason < 1 || reason > 10) throw ProtocolError('end reason');
          return ['END', { reason: reason }];
        }
        case T.OFF_DONE: return ['OFF_DONE', {}];
        case T.ENROL_WAIT: return ['ENROL_WAIT', { fingerprint: fingerprintText(r.take(10)) }];
        case T.ENROL_DONE: {
          var ok = r.u8();
          if (ok > 1) throw ProtocolError('enrol done');
          return ['ENROL_DONE', { ok: ok === 1 }];
        }
      }
      throw ProtocolError('auth type');
    },
    'ctl s2c': function (r, type) {
      switch (type) {
        case T.SCREEN: {
          var s = { gen: r.u16(), desktop: r.u8(), input_open: r.u8(), mode: r.u8(),
            source: [r.u16(), r.u16()], view: [r.u16(), r.u16(), r.u16(), r.u16()],
            encoded: [r.u16(), r.u16()], rung: r.u8(), fps: r.u8(), caps: r.u16(), layout: r.u32() };
          if (s.desktop > 2 || s.input_open > 1 || s.mode > 1) throw ProtocolError('screen');
          if (!s.view[2] || !s.view[3]) throw ProtocolError('screen view');
          s.input_open = s.input_open === 1;
          return ['SCREEN', s];
        }
        case T.CURSOR_SHAPE: {
          var c = { shape: r.u16(), hot_x: r.u8(), hot_y: r.u8(), width: r.u8(), height: r.u8() };
          if (!(c.width >= 1 && c.width <= LIMIT.cursor && c.height >= 1 && c.height <= LIMIT.cursor)) throw ProtocolError('cursor size');
          if (c.hot_x >= c.width || c.hot_y >= c.height) throw ProtocolError('cursor hot spot');
          c.rgba = r.take(c.width * c.height * 4);
          return ['CURSOR_SHAPE', c];
        }
        case T.CURSOR_USE: {
          var u = { shape: r.u16(), visible: r.u8() };
          if (u.visible > 1) throw ProtocolError('cursor use');
          u.visible = u.visible === 1;
          return ['CURSOR_USE', u];
        }
        case T.TILE_RESULT: {
          var t = { tile: r.u8(), arg: r.u8(), result: r.u8() };
          if (t.result > 5) throw ProtocolError('tile result');
          return ['TILE_RESULT', t];
        }
        case T.APPS: {
          var n = r.u8(), labels = [], dec = new TextDecoder('utf-8', { fatal: true });
          if (n > LIMIT.apps) throw ProtocolError('too many apps');
          for (var i = 0; i < n; i++) {
            try { labels.push(dec.decode(r.short(LIMIT.label))); } catch (e) { throw e.protocol ? e : ProtocolError('app label'); }
          }
          return ['APPS', { labels: labels }];
        }
      }
      throw ProtocolError('ctl type');
    }
  };

  // One opened agent message: { name, fields }. Throws on anything section 8 refuses.
  function decode(channel, plaintext) {
    var fn = decoders[channel];
    if (!fn) throw ProtocolError('channel');
    var r = new R(plaintext);
    var out = fn(r, r.u8());
    r.end();
    return { name: out[0], fields: out[1] };
  }

  // ---- positions (section 8.6) -------------------------------------------------------------
  // A fraction of the view (0 at its first pixel's centre, 1 at its last's) as 0..65535.
  function toPos(fraction) { return pos(fraction * 65535); }
  // Where the agent puts a position: the same integer arithmetic as the agent's.
  function agentPixel(x, y, view) {
    return [view[0] + Math.floor((x * (view[2] - 1) + 32767) / 65535),
      view[1] + Math.floor((y * (view[3] - 1) + 32767) / 65535)];
  }

  // ---- the answer's one candidate (section 5.4) --------------------------------------------
  function ipv4(text) {
    var m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(text);
    if (!m) return null;
    var n = 0;
    for (var i = 1; i <= 4; i++) {
      var p = +m[i];
      if (p > 255 || (m[i].length > 1 && m[i][0] === '0')) return null;
      n = n * 256 + p;
    }
    return n;
  }
  function inRange(ip, cidr) {
    var parts = cidr.split('/'), base = ipv4(parts[0]), bits = +parts[1];
    if (ip === null || base === null || !(bits >= 0 && bits <= 32)) return false;
    var size = Math.pow(2, 32 - bits);
    return Math.floor(ip / size) === Math.floor(base / size);
  }
  var TAILNET = ['100.64.0.0/10'];
  // The answer must carry exactly one candidate, and its address must be in the tailnet's range.
  function checkAnswer(sdp) {
    if (typeof sdp !== 'string' || sdp.length > 16384) return { ok: false, why: 'answer' };
    var lines = sdp.split(/\r?\n/), found = [];
    for (var i = 0; i < lines.length; i++) {
      if (lines[i].indexOf('a=candidate:') === 0) found.push(lines[i]);
    }
    if (found.length !== 1) return { ok: false, why: 'candidates' };
    var f = found[0].slice(12).split(' ');
    // foundation component transport priority address port "typ" type
    if (f.length < 8 || f[6] !== 'typ' || f[7] !== 'host' || !/^udp$/i.test(f[2])) return { ok: false, why: 'candidate' };
    var ip = ipv4(f[4]), port = +f[5];
    if (ip === null || !(port > 0 && port < 65536)) return { ok: false, why: 'candidate' };
    var allowed = TAILNET.some(function (c) { return inRange(ip, c); });
    return allowed ? { ok: true, address: f[4], port: port } : { ok: false, why: 'address' };
  }

  // ---- mouse buttons (section 8.3) -----------------------------------------------------------
  // Pointer Events report a button that changes while another is held only as a pointermove,
  // so the page compares MouseEvent.buttons with the buttons it has sent down. Bit i of
  // ``buttons`` is BUTTON's button i: 0 left, 1 right, 2 middle, 3 back, 4 forward.
  function buttonChanges(sent, buttons) {
    var out = [];
    for (var i = 0; i < 5; i++) {
      var bit = 1 << i;
      if ((sent ^ buttons) & bit) out.push({ button: i, down: (buttons & bit) !== 0 });
    }
    return out;
  }

  // ---- keys: KeyboardEvent.code to scan code set 1 (section 8.3) ---------------------------
  // [make code, extended]. Pause needs more than one prefixed code and is left out.
  var SCAN = {
    Escape: [0x01], Digit1: [0x02], Digit2: [0x03], Digit3: [0x04], Digit4: [0x05], Digit5: [0x06],
    Digit6: [0x07], Digit7: [0x08], Digit8: [0x09], Digit9: [0x0a], Digit0: [0x0b], Minus: [0x0c],
    Equal: [0x0d], Backspace: [0x0e], Tab: [0x0f], KeyQ: [0x10], KeyW: [0x11], KeyE: [0x12],
    KeyR: [0x13], KeyT: [0x14], KeyY: [0x15], KeyU: [0x16], KeyI: [0x17], KeyO: [0x18], KeyP: [0x19],
    BracketLeft: [0x1a], BracketRight: [0x1b], Enter: [0x1c], ControlLeft: [0x1d], KeyA: [0x1e],
    KeyS: [0x1f], KeyD: [0x20], KeyF: [0x21], KeyG: [0x22], KeyH: [0x23], KeyJ: [0x24], KeyK: [0x25],
    KeyL: [0x26], Semicolon: [0x27], Quote: [0x28], Backquote: [0x29], ShiftLeft: [0x2a],
    Backslash: [0x2b], KeyZ: [0x2c], KeyX: [0x2d], KeyC: [0x2e], KeyV: [0x2f], KeyB: [0x30],
    KeyN: [0x31], KeyM: [0x32], Comma: [0x33], Period: [0x34], Slash: [0x35], ShiftRight: [0x36],
    NumpadMultiply: [0x37], AltLeft: [0x38], Space: [0x39], CapsLock: [0x3a], F1: [0x3b], F2: [0x3c],
    F3: [0x3d], F4: [0x3e], F5: [0x3f], F6: [0x40], F7: [0x41], F8: [0x42], F9: [0x43], F10: [0x44],
    NumLock: [0x45], ScrollLock: [0x46], Numpad7: [0x47], Numpad8: [0x48], Numpad9: [0x49],
    NumpadSubtract: [0x4a], Numpad4: [0x4b], Numpad5: [0x4c], Numpad6: [0x4d], NumpadAdd: [0x4e],
    Numpad1: [0x4f], Numpad2: [0x50], Numpad3: [0x51], Numpad0: [0x52], NumpadDecimal: [0x53],
    IntlBackslash: [0x56], F11: [0x57], F12: [0x58], IntlRo: [0x73], IntlYen: [0x7d],
    NumpadEnter: [0x1c, 1], ControlRight: [0x1d, 1], NumpadDivide: [0x35, 1], PrintScreen: [0x37, 1],
    AltRight: [0x38, 1], Home: [0x47, 1], ArrowUp: [0x48, 1], PageUp: [0x49, 1], ArrowLeft: [0x4b, 1],
    ArrowRight: [0x4d, 1], End: [0x4f, 1], ArrowDown: [0x50, 1], PageDown: [0x51, 1], Insert: [0x52, 1],
    Delete: [0x53, 1], MetaLeft: [0x5b, 1], MetaRight: [0x5c, 1], ContextMenu: [0x5d, 1],
    OSLeft: [0x5b, 1], OSRight: [0x5c, 1]
  };
  function scancode(code) {
    var s = SCAN[code];
    return s ? { scancode: s[0], extended: !!s[1] } : null;
  }

  root.HiveDesktopProto = {
    VERSION: VERSION, T: T, INTENT: INTENT, KEY_NAMES: KEY_NAMES, LIMIT: LIMIT, TAILNET: TAILNET,
    hex: hex, unhex: unhex, b64url: b64url, fromB64url: fromB64url, cat: cat, equal: equal,
    random: random, sha256: sha256, ephemeral: ephemeral, encodeHello: encodeHello,
    decodeChallenge: decodeChallenge, decodeUnsealed: decodeUnsealed, transcript: transcript,
    verifyIdentity: verifyIdentity, sharedSecret: sharedSecret, deriveFromShared: deriveFromShared,
    deriveKeys: deriveKeys, touchChallenge: touchChallenge, proveChallenge: proveChallenge,
    encodeAssert: encodeAssert, encodeTouchAssert: encodeTouchAssert, encodeEnrolKey: encodeEnrolKey,
    encodeDevAssert: encodeDevAssert, fingerprint: fingerprint, seal: seal, openFrame: openFrame,
    Sender: Sender, OrderedReceiver: OrderedReceiver, enc: enc, decode: decode,
    textAllowed: textAllowed, textPieces: textPieces, toPos: toPos, agentPixel: agentPixel,
    checkAnswer: checkAnswer, inRange: inRange, buttonChanges: buttonChanges, scancode: scancode, SCAN: SCAN
  };
})(typeof window !== 'undefined' ? window : globalThis);
