// The desk page's protocol code (src/hive/gateway/pages/desktop_protocol.js) against the
// test vectors (docs/desktop/vectors/v1.json), under Node's WebCrypto. Run by
// tests/desktop_protocol/test_client_js.py; prints one line per failure and exits non-zero.
//
//   node tests/desktop_protocol/client_vectors.mjs <desktop_protocol.js> <v1.json>
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const [, , protoPath, vectorsPath] = process.argv;
vm.runInThisContext(readFileSync(protoPath, 'utf8'), { filename: protoPath });
const P = globalThis.HiveDesktopProto;
const V = JSON.parse(readFileSync(vectorsPath, 'utf8'));
const hex = P.hex;
const unhex = P.unhex;
const utf8 = new TextEncoder();
const failures = [];
let checks = 0;

function eq(name, got, want) {
  checks++;
  const g = typeof got === 'string' ? got : JSON.stringify(got);
  const w = typeof want === 'string' ? want : JSON.stringify(want);
  if (g !== w) failures.push(`${name}: got ${g.slice(0, 200)} want ${w.slice(0, 200)}`);
}
function ok(name, cond) {
  checks++;
  if (!cond) failures.push(`${name}: false`);
}
function throws(name, fn) {
  checks++;
  try {
    fn();
    failures.push(`${name}: did not throw`);
  } catch (e) {
    if (!e.protocol) failures.push(`${name}: threw a non-protocol error ${e}`);
  }
}

const s = V.signoff;
const keys = V.keys;
const origin = V.config.origin;
const assertion = (a) => ({
  credentialId: unhex(a.credential_id),
  authenticatorData: unhex(a.authenticator_data),
  clientDataJSON: utf8.encode(a.client_data_json),
  signature: unhex(a.signature),
});

// ---- sign-off (6.2 to 6.5) -------------------------------------------------------------------
eq('hello', hex(P.encodeHello(s.intent, unhex(s.client_nonce), unhex(keys.client_ephemeral.public))), s.hello);
const ch = P.decodeChallenge(unhex(s.challenge));
eq('challenge server nonce', hex(ch.serverNonce), s.server_nonce);
eq('challenge server eph', hex(ch.serverEph), keys.server_ephemeral.public);
eq('challenge identity sig', hex(ch.identitySig), s.identity_sig);
eq('challenge credentials', ch.credentials.map(hex), [s.assertion.credential_id]);
eq('challenge as unsealed', P.decodeUnsealed(unhex(s.challenge)).name, 'CHALLENGE');

const t = await P.transcript(s.intent, unhex(s.client_nonce), unhex(keys.client_ephemeral.public),
  ch.serverNonce, ch.serverEph, unhex(keys.agent_identity.public), origin);
eq('transcript', hex(t), s.transcript);
eq('transcript length', t.length, 316);
const th = await P.sha256(t);
eq('th', hex(th), s.th);
eq('webauthn challenge', P.b64url(th), s.webauthn_challenge);
eq('origin hash', hex(t.slice(284)), s.origin_hash);

ok('identity signature verifies', await P.verifyIdentity(unhex(keys.agent_identity.public), ch.identitySig, t));
ok('a wrong identity key is refused', !(await P.verifyIdentity(unhex(keys.passkey.public), ch.identitySig, t)));
const bent = t.slice();
bent[300] ^= 1;
ok('a changed transcript is refused', !(await P.verifyIdentity(unhex(keys.agent_identity.public), ch.identitySig, bent)));
ok('a short signature is refused', !(await P.verifyIdentity(unhex(keys.agent_identity.public), ch.identitySig.slice(1), t)));
const otherOrigin = await P.transcript(s.intent, unhex(s.client_nonce), unhex(keys.client_ephemeral.public),
  ch.serverNonce, ch.serverEph, unhex(keys.agent_identity.public), 'https://evil.example.ts.net:8446');
ok('another origin does not verify', !(await P.verifyIdentity(unhex(keys.agent_identity.public), ch.identitySig, otherOrigin)));

// The client's private key from the vectors, as WebCrypto takes it.
const pub = unhex(keys.client_ephemeral.public);
const jwk = {
  kty: 'EC', crv: 'P-256', ext: true,
  d: P.b64url(unhex(keys.client_ephemeral.private)),
  x: P.b64url(pub.slice(1, 33)),
  y: P.b64url(pub.slice(33)),
};
const priv = await crypto.subtle.importKey('jwk', jwk, { name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
const shared = await P.sharedSecret(priv, ch.serverEph);
eq('shared secret', hex(shared), s.shared_secret);
const derived = await P.deriveFromShared(shared, th, true);
for (const name of P.KEY_NAMES) {
  eq(`key ${name}`, hex(new Uint8Array(await crypto.subtle.exportKey('raw', derived[name]))), s.keys[name]);
}
const viaEcdh = await P.deriveKeys(priv, ch.serverEph, th);
eq('deriveKeys seals like the vector key', hex(await P.seal(viaEcdh['auth c2s'], 0, unhex('10'))),
  V.sealed.find((x) => x.key === 'auth c2s').frame);

eq('assert', hex(P.encodeAssert(assertion(s.assertion))), s.assert);
eq('dev assert', hex(P.encodeDevAssert()), '07');

// ---- later touches (6.7) and enrolment (6.8) -------------------------------------------------
const tv = V.touch;
eq('touch challenge', hex(await P.touchChallenge(th, tv.purpose, unhex(tv.touch_nonce))), tv.challenge);
eq('touch assert', hex(P.encodeTouchAssert(assertion(tv.assertion))), tv.touch_assert);
const ev = V.enrol;
eq('enrol key', hex(P.encodeEnrolKey(unhex(s.assertion.credential_id), unhex(keys.passkey.public))), ev.enrol_key);
const prove = P.decodeUnsealed(unhex(ev.enrol_prove));
eq('enrol prove', [prove.name, hex(prove.fields.prove_nonce)], ['ENROL_PROVE', ev.prove_nonce]);
eq('prove challenge', hex(await P.proveChallenge(th, unhex(ev.prove_nonce))), ev.prove_challenge);
eq('fingerprint', await P.fingerprint(unhex(keys.passkey.public)), ev.fingerprint);
eq('enrol wait', P.decode('auth s2c', unhex(ev.enrol_wait)).fields.fingerprint, ev.fingerprint);
throws('enrol key with a compressed point', () => P.encodeEnrolKey(unhex('01'), unhex('02' + '00'.repeat(64))));

// ---- REFUSE ------------------------------------------------------------------------------------
eq('refuse', P.decodeUnsealed(unhex('0403')), { name: 'REFUSE', fields: { reason: 3 } });
throws('refuse too long', () => P.decodeUnsealed(unhex('040300')));
throws('challenge with a bad version', () => P.decodeChallenge(unhex('0202' + s.challenge.slice(4))));
throws('challenge with trailing bytes', () => P.decodeChallenge(unhex(s.challenge + '00')));
throws('challenge truncated', () => P.decodeChallenge(unhex(s.challenge.slice(0, -2))));

// ---- sealing (7) -------------------------------------------------------------------------------
for (const v of V.sealed) {
  const key = await crypto.subtle.importKey('raw', unhex(s.keys[v.key]), 'AES-GCM', false, ['encrypt', 'decrypt']);
  eq(`seal ${v.key} #${v.counter}`, hex(await P.seal(key, v.counter, unhex(v.plaintext))), v.frame);
  const opened = await P.openFrame(key, unhex(v.frame));
  eq(`open ${v.key} #${v.counter}`, [opened.counter, hex(opened.plaintext)], [v.counter, v.plaintext]);
  const bad = unhex(v.frame);
  bad[bad.length - 1] ^= 1;
  let refused = false;
  try { await P.openFrame(key, bad); } catch (e) { refused = !!e.protocol; }
  ok(`a changed frame does not open (${v.key})`, refused);
}
{
  const authS2c = await crypto.subtle.importKey('raw', unhex(s.keys['auth s2c']), 'AES-GCM', false, ['encrypt', 'decrypt']);
  const rx = new P.OrderedReceiver(authS2c);
  const f0 = await P.seal(authS2c, 0, unhex('2403'));
  const f2 = await P.seal(authS2c, 2, unhex('2403'));
  eq('ordered receiver takes counter 0', hex(await rx.accept(f0)), '2403');
  let skipped = false;
  try { await rx.accept(f2); } catch (e) { skipped = !!e.protocol; }
  ok('ordered receiver refuses a skipped counter', skipped);
  const sent = [];
  const tx = new P.Sender(authS2c, (f) => sent.push(hex(f)));
  tx.push(unhex('10'));
  await tx.push(unhex('10'));
  eq('sender counts 0 then 1', sent.map((f) => f.slice(0, 16)), ['0000000000000000', '0000000000000001']);
}

// ---- every message (8) -------------------------------------------------------------------------
const encoders = {
  KEY: (f) => P.enc.key(f.gen, f.scancode, f.down, f.extended),
  BUTTON: (f) => P.enc.button(f.gen, f.button, f.down, f.x, f.y),
  WHEEL: (f) => P.enc.wheel(f.gen, f.dx, f.dy, f.x, f.y),
  TOUCH: (f) => P.enc.touch(f.gen, f.phase, f.contact, f.x, f.y),
  TILE: (f) => P.enc.tile(f.tile, f.arg),
  VIEW: (f) => P.enc.view(f.mode),
  TEXT: (f) => P.enc.text(f.gen, f.text),
  RELEASE: () => P.enc.release(),
  MOVE: (f) => P.enc.move(f.gen, f.x, f.y),
  TOUCH_MOVE: (f) => P.enc.touchMove(f.gen, f.contact, f.x, f.y),
  KEEPALIVE: () => P.enc.keepalive(),
  TOUCH_REQ: (f) => P.enc.touchReq(f.purpose),
  CLOSE: () => P.enc.close(),
  SAS: () => P.enc.sas(),
  LINK_REPORT: (f) => P.enc.linkReport(f),
  TOUCH_ASSERT: (f) => P.encodeTouchAssert(assertion(f)),
};
const normal = (fields) => {
  const out = {};
  for (const [k, v] of Object.entries(fields)) out[k] = v instanceof Uint8Array ? hex(v) : v;
  return out;
};
const seen = new Set();
for (const m of V.messages) {
  seen.add(m.name);
  if (m.channel.endsWith('c2s')) {
    const make = encoders[m.name];
    if (!make) { failures.push(`no encoder for ${m.name}`); continue; }
    eq(`encode ${m.name}`, hex(make(m.fields)), m.bytes);
  } else {
    const got = P.decode(m.channel, unhex(m.bytes));
    eq(`decode ${m.name} name`, got.name, m.name);
    eq(`decode ${m.name}`, normal(got.fields), m.fields);
    throws(`${m.name} with a trailing byte`, () => P.decode(m.channel, unhex(m.bytes + '00')));
    if (m.bytes.length > 2) throws(`${m.name} truncated`, () => P.decode(m.channel, unhex(m.bytes.slice(0, -2))));
  }
}
for (const name of ['READY', 'SCREEN', 'APPS', 'TEXT', 'KEY', 'LINK_REPORT']) {
  ok(`vectors hold ${name}`, seen.has(name));
}
throws('an unknown auth type', () => P.decode('auth s2c', unhex('2f')));
throws('an unknown ctl type', () => P.decode('ctl s2c', unhex('55')));
throws('a client type on the agent channel', () => P.decode('ctl s2c', unhex('37')));
throws('END reason 0', () => P.decode('auth s2c', unhex('2400')));
throws('scancode 0', () => P.enc.key(1, 0, true, false));
throws('scancode 0x80', () => P.enc.key(1, 0x80, true, false));
throws('tile 7', () => P.enc.tile(7, 0));
throws('tile 0', () => P.enc.tile(0, 0));
throws('empty text', () => P.enc.text(1, ''));
throws('text with a carriage return', () => P.enc.text(1, 'a\rb'));
throws('text with DEL', () => P.enc.text(1, 'a\u007fb'));
throws('text over 4096 bytes', () => P.enc.text(1, 'é'.repeat(2049)));
eq('text pieces fold CR LF and drop control characters', P.textPieces('a\r\nb\rc\u0007d\te'), ['a\nb\nc' + 'd\te']);
const big = P.textPieces('é'.repeat(3000));
eq('text pieces stay within 4096 bytes', big.map((x) => utf8.encode(x).length), [4096, 1904]);
eq('text pieces of nothing', P.textPieces('\r\u0001'), ['\n']);

// ---- positions (8.6) ---------------------------------------------------------------------------
for (const p of V.positions) {
  eq(`position ${p.x},${p.y} in ${p.view}`, P.agentPixel(p.x, p.y, p.view), p.pixel);
}
// Aiming at a pixel's centre lands on that pixel, at every view size.
for (const view of [[0, 0, 3440, 1440], [760, 0, 1920, 1440], [0, 0, 1290, 540], [5, 7, 2, 2]]) {
  let missed = 0;
  for (let px = 0; px < view[2]; px += Math.max(1, Math.floor(view[2] / 97))) {
    const x = P.toPos(px / Math.max(1, view[2] - 1));
    if (P.agentPixel(x, 0, view)[0] !== view[0] + px) missed++;
  }
  eq(`round trip across ${view}`, missed, 0);
}

// ---- the answer's candidate (5.4) --------------------------------------------------------------
const answer = (cands) => ['v=0', 'a=ice-lite', ...cands, 'a=end-of-candidates', ''].join('\r\n');
const cand = (ip, typ = 'host', proto = 'udp') => `a=candidate:1 1 ${proto} 2130706431 ${ip} 48446 typ ${typ}`;
eq('one tailnet candidate', P.checkAnswer(answer([cand('100.101.102.103')])), { ok: true, address: '100.101.102.103', port: 48446 });
eq('no candidate', P.checkAnswer(answer([])).why, 'candidates');
eq('two candidates', P.checkAnswer(answer([cand('100.64.0.1'), cand('100.64.0.2')])).why, 'candidates');
eq('a LAN address', P.checkAnswer(answer([cand('192.168.1.10')])).why, 'address');
eq('just below the tailnet range', P.checkAnswer(answer([cand('100.63.255.255')])).why, 'address');
eq('just above the tailnet range', P.checkAnswer(answer([cand('100.128.0.0')])).why, 'address');
eq('the top of the tailnet range', P.checkAnswer(answer([cand('100.127.255.255')])).ok, true);
eq('a relay candidate', P.checkAnswer(answer([cand('100.64.0.1', 'relay')])).why, 'candidate');
eq('a TCP candidate', P.checkAnswer(answer([cand('100.64.0.1', 'host', 'tcp')])).why, 'candidate');
eq('a host name', P.checkAnswer(answer([cand('abc.local')])).why, 'candidate');
eq('a leading zero', P.checkAnswer(answer([cand('100.064.0.1')])).why, 'candidate');
eq('a private address', P.checkAnswer(answer([cand('172.19.0.5')])).why, 'address');
eq('this host', P.checkAnswer(answer([cand('127.0.0.1')])).why, 'address');
eq('no caller widens the range', P.checkAnswer(answer([cand('172.19.0.5')]), ['172.16.0.0/12']).why, 'address');

// ---- mouse buttons: one changed while another is held (8.3) -------------------------------------
// hold left, press right, let go of left, let go of right
eq('left goes down', P.buttonChanges(0, 1), [{ button: 0, down: true }]);
eq('right goes down under left', P.buttonChanges(1, 3), [{ button: 1, down: true }]);
eq('left comes up under right', P.buttonChanges(3, 2), [{ button: 0, down: false }]);
eq('right comes up', P.buttonChanges(2, 0), [{ button: 1, down: false }]);
eq('middle is button 2', P.buttonChanges(0, 4), [{ button: 2, down: true }]);
eq('everything held is let go at once', P.buttonChanges(7, 0).map((c) => [c.button, c.down]), [[0, false], [1, false], [2, false]]);
eq('nothing changed', P.buttonChanges(5, 5), []);

// ---- keys --------------------------------------------------------------------------------------
eq('KeyA', P.scancode('KeyA'), { scancode: 0x1e, extended: false });
eq('ArrowLeft', P.scancode('ArrowLeft'), { scancode: 0x4b, extended: true });
eq('MetaLeft', P.scancode('MetaLeft'), { scancode: 0x5b, extended: true });
eq('Pause', P.scancode('Pause'), null);
ok('every scan code is in range', Object.values(P.SCAN).every((v) => v[0] >= 1 && v[0] <= 0x7f));

if (failures.length) {
  for (const f of failures) console.log('FAIL ' + f);
  console.log(`${failures.length} of ${checks} checks failed`);
  process.exit(1);
}
console.log(`ok ${checks} checks`);
