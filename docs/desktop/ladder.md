# The quality ladder

How the Desktop agent fits the picture to the link: which size and frame rate it sends,
at what bitrate, when it steps down and up, and how it repairs loss. The build plan
(section 6.4) gave four steps and four rules; this document makes them exact enough to
build and to test.

Status: draft, 2026-12-07. **Every number here is a starting point from experience, not a
measurement `[UNSURE]`.** Stage 3 tunes them against the simulator, and the first evening
in Indonesia tunes them against the real link. The numbers live in one table in the code;
changing one is not a protocol change.

The ladder runs inside the agent, in the session helper (it owns the encoder). It is
written as a pure function of its inputs, with no Windows call in it, so it is tested on
Linux in CI and is the same code in the Linux test agent.

## 1. What the ladder decides

| Decision | Reaches the client as |
|---|---|
| The **rung**: a picture size and a top frame rate | `SCREEN.rung`, the encoded size and the frame rate ([protocol.md, section 8.5](protocol.md#85-ctl-channel-agent-to-client)) |
| The encoder's bitrate | The stream itself |
| Whether to send a frame at all | - |
| How a lost packet is repaired | - |

It does **not** decide what part of the desktop is sent (the view: whole screen or focus
region), and it never changes how input positions are read: positions are relative to the
view, so a click lands on the same pixel at every rung
([protocol.md, section 8.6](protocol.md#86-positions-and-gen)).

## 2. The rungs

For the whole 3440 × 1440 screen:

| Rung | Name on the meter | Scale | Picture | Frames/s | Bitrate | Meant for |
|---|---|---|---|---|---|---|
| 1 | Sharp | 1 | 3440 × 1440 | 60 | 12 to 20 Mbit/s | Home, office, a good direct path |
| 2 | Standard | 0.75 | 2580 × 1080 | 60 | 7.5 to 10 Mbit/s | A good direct path from Indonesia |
| 3 | Standard | 0.75 | 2580 × 1080 | 30 | 5 to 7.5 Mbit/s | A direct path from Indonesia |
| 4 | Light | 0.5 | 1720 × 720 | 30 | 1.5 to 4 Mbit/s | A relayed path, weak hotel wifi |
| 5 | Survival | 0.375 | 1290 × 540 | 15 | 0.5 to 1.2 Mbit/s | Poor mobile data |

These are the plan's four steps. Standard is two rungs because the plan gives it "30 to
60" frames a second and the rule "drop frame rate before size": rung 2 becomes rung 3
before the picture gets smaller.

- **Size.** The encoded picture is the view times the scale, each side rounded down to an
  even number. For the focus region (for example 1920 × 1440) rung 3 is 1440 × 1080.
- **Bitrate for another view.** The bounds are multiplied by
  `f = view pixels / 4,953,600` (the whole screen is 1). The focus region above has
  `f = 0.558`, so its rung 1 is 6.7 to 11.2 Mbit/s. `[UNSURE]` that the need falls in
  step with the pixel count; stage 3 checks it on text.
- **Frames a second** is a ceiling. Windows hands over a frame only when the screen
  changed, so a still screen sends nothing at any rung.
- Below, `lo(r)` and `hi(r)` are rung *r*'s bounds after that multiplication.

## 3. What the ladder reads

Once every **tick** of 500 ms:

| Input | From |
|---|---|
| `E`: what the link is estimated to carry, in kbit/s | The WebRTC stack's bandwidth estimate (`str0m`: `enable_bwe`, the `EgressBitrateEstimate` event), through the net helper's `FEEDBACK` |
| Round trip and loss | The same message. Used for the meter and for repair ([section 5](#5-rules-that-hold-at-every-rung)), not for choosing the rung. |
| How much is waiting to be sent, as milliseconds of picture | The net helper's send queue |
| The view's size | The session helper itself |
| The path: direct, shared relay, peer relay, unknown | The supervisor, from Tailscale |
| The largest picture the client can decode | A setting, from the stage 0 iPad probe |

The session helper keeps every value from the net helper inside sane bounds before use
(`E` between 100 and 100,000 kbit/s), because the net helper is not trusted
([threat-model.md, section 4.7](threat-model.md#47-a-compromised-net-helper)). A lying net
helper can make the picture worse or flood the link. It cannot do more.

## 4. Choosing the rung

```
A       = 0.85 * E                    leave room for repair packets and the data channels
ceiling = 1                           the best rung allowed
          3 on a shared relay path    do not push a shared relay harder than Standard at 30
          and never a rung whose picture is larger than the client can decode

every tick:

  DOWN, at once when the link cannot carry the rung:
    if more than 250 ms of picture is waiting:
        rung = min(5, rung + 1)
        if this is within 10 s of the last step up:  hold = min(2 * hold, 160 s)
        last_down = now
    else if A < lo(rung) for 2 ticks in a row:
        rung = the best rung r, from the ceiling down, with lo(r) <= A; rung 5 if none
        if this is within 10 s of the last step up:  hold = min(2 * hold, 160 s)
        last_down = now

  UP, slowly and one rung at a time:
    else if rung is below the ceiling
         and A >= 1.2 * lo(next rung up) for `dwell` ticks in a row
         and now - last_down >= hold:
        rung = next rung up

  if now - last_down >= 300 s:  hold = 20 s

  bitrate = min(A, hi(rung)), but at least 150 kbit/s
  frames  = the rung's, except on rung 5 when A < lo(5):  max(5, 15 * A / lo(5))
```

| Value | Start | Meaning |
|---|---|---|
| Tick | 500 ms | How often the ladder runs |
| Headroom | 0.85 | The share of the estimate given to the picture |
| Down after | 2 ticks (1 s) | How long the link must be short before stepping down |
| Queue limit | 250 ms | More than this waiting means the link is short right now |
| Up margin | 1.2 | How far above the next rung's lower bound the link must be |
| `dwell` | 10 ticks (5 s) | How long it must stay there before stepping up |
| `hold` | 20 s, doubling to 160 s | The wait after a step down. It doubles when a step up is followed by a step down within 10 s, and returns to 20 s after 5 quiet minutes. |
| Floor | 150 kbit/s; 5 frames/s | The least the agent ever sends while the screen changes |

**Stepping down may skip rungs; stepping up never does.** Falling fast keeps the picture
moving. Climbing slowly, with a wait that grows each time a climb fails, keeps a link
that sits between two rungs from flickering between them.

**The start.** A connection starts on rung 4 with a key frame, so the first picture
arrives quickly on any link. For the first 10 s, `dwell` is 2 ticks and `hold` is 0: a
good link reaches rung 1 in about 3 s `[UNSURE]`. When a client comes back within the
60 s of grace ([protocol.md, section 4.5](protocol.md#45-coming-back)), it starts one
rung below the rung it had.

**Asking the link for more.** A bandwidth estimate only grows if something is sent to
test it. The transport is told the bitrate in use and the bitrate wanted (the ceiling
rung's upper bound), and sends padding to probe towards it. `[UNSURE]` how `str0m` is
driven for this; lane C settles it and may change this paragraph.

**Changing the encoder.** Bitrate and frame rate change without restarting the encoder
(NVIDIA's `NvEncReconfigureEncoder`, per the plan). The bitrate is changed only when it
moves by 10% or more, at most once a tick. A change of size (any step except between
rungs 2 and 3) starts with a key frame, and `SCREEN` is sent before it.

## 5. Rules that hold at every rung

These are the plan's four rules, made exact.

1. **Nothing changes, nothing is sent.** No frame while the screen is still. No key
   frames on a timer.
2. **A still screen gets sharp.** When the screen stops changing after movement, the
   agent encodes the same picture again, at better quality each time, until it is as
   sharp as the rung allows or 4 frames have gone (`[UNSURE]` on both the count and the
   quality target; text must be readable on rung 5). Sharp text is kept ahead of
   smoothness: this and "frame rate before size" are the two places that rule shows.
3. **Only the newest frame.** The encoder holds at most one frame that is waiting; a
   newer one replaces it. When more than one frame's worth is waiting to be sent, the
   next frame from the screen is skipped, not queued. Old pictures are never shown late.
4. **Repair in this order.** A lost packet is sent again when the client asks (NACK). If
   that cannot arrive in time, the encoder is told the lost picture is unusable and
   carries on from an older good one ("reference invalidation") where the encoder can.
   A full new picture (key frame) is the last resort, at most one a second, and no
   larger than the link carries in 300 ms at the current bitrate `[UNSURE]`; it is then
   sharpened by rule 2.
5. **Input is never slowed for the picture.** Pointer and key messages travel on their
   own channels and are not counted in the bitrate.

## 6. What the client shows

The strip's meter reads, from sealed messages and the browser's own statistics: the path,
the round trip, the loss, the bitrate received, the frames a second, and the rung's
name. Rungs 2 and 3 are both "Standard"; the frame rate beside the name tells them apart.

The **link test** button measures for 30 s and sends the result to the agent's log as a
`LINK_REPORT` ([protocol.md, section 8.1](protocol.md#81-auth-channel-client-to-agent)).
The agent writes the client's figures next to its own (path, rung reached, bitrate
sent), so the first evening in Indonesia leaves numbers to tune from.

## 7. The simulator and the bars

The agent can delay, drop and throttle its own packets (`str0m-netem`, per the plan).
Lane J owns the profiles; these are the starting ones. They replace guesswork only until
real traces exist `[UNSURE]`.

| Profile | Round trip | Jitter | Loss | Link | Extra |
|---|---|---|---|---|---|
| A. Jakarta fibre, direct | 115 ms | 5 ms | 0.1% | 20 Mbit/s | - |
| B. Hotel wifi, relayed | 180 ms | 15 ms | 1%, in bursts | 4 Mbit/s | - |
| C. Mobile data, relayed | 220 ms | 30 ms | 2% | 1.5 Mbit/s | One 5 s blackout each minute |

The bars for checkpoint 3. The first and third are the plan's own; the second is
proposed here.

| Profile | Passes when |
|---|---|
| A | Rung 3 or better is held; tap-to-screen is under 250 ms for 95% of taps |
| B | Rung 4 is held; tap-to-screen is under 350 ms for 95% of taps; no freeze over 1 s |
| C | No freeze over 1 s outside the blackout; the picture is back within 3 s after the blackout ends |

**Tap-to-screen** is measured by the client against the test agent's test picture: the
time from sending a button press to the first decoded frame in which the pressed block
has changed colour. Where it goes, at 115 ms round trip `[UNSURE]`:

| Part | About |
|---|---|
| The press travels to the PC | 58 ms |
| Inject, capture, encode | 10 to 20 ms |
| The frame travels back | 58 ms |
| Wait for the packets, decode, show | 20 to 50 ms |
| Total | 145 to 185 ms |

A **freeze** is a gap of more than 1 s between shown frames while the test picture is
moving.

## 8. Tests the ladder's code must have

The ladder is a pure function, so each of these is a table of inputs and the expected
rung and bitrate, run on Linux:

1. A steady link in the middle of each rung's band holds that rung.
2. A link that falls from 20 to 1 Mbit/s reaches rung 5 within 2 ticks, without visiting
   every rung on the way.
3. A link that rises from 1 to 20 Mbit/s climbs one rung at a time, and no faster than
   `dwell` and `hold` allow.
4. A link that sits just under a rung's lower bound does not flicker: the growing `hold`
   shows in the number of rung changes over 5 minutes.
5. The start: rung 4 first; rung 1 within 3 s on a 50 Mbit/s link.
6. A shared relay path never goes above rung 3; a change to a direct path lifts the
   ceiling.
7. The focus region uses bounds scaled by `f`.
8. Below `lo(5)` the frame rate falls towards 5 and the bitrate never goes under
   150 kbit/s.
9. Wild values from the net helper (zero, huge, changing every tick) are clamped and
   cause no rung change faster than the rules allow.
10. A queue over 250 ms steps down even when the estimate has not fallen yet.

## 9. Open points

| # | Not known yet | Settled by |
|---|---|---|
| 1 | Every number in sections 2, 4 and 7 | Stage 3 on the simulator; then the Indonesia evening |
| 2 | The home connection's upload speed, which caps everything | Captain step C1 (read-only measurements) and a speed test |
| 3 | How good a shared Tailscale relay is for video, and whether the ceiling of rung 3 on it is right | The phone-hotspot test of stage 3; the Indonesia evening |
| 4 | The largest picture and the H.264 level the iPad decodes over WebRTC | Stage 0 iPad probe |
| 5 | Whether the encoder can sharpen a still picture cheaply (rule 2), and can invalidate references (rule 4) from a SYSTEM-token process | Lane D, at checkpoint 2 |
| 6 | Whether the bitrate need falls in step with the pixel count (the `f` factor) | Stage 3, on text |
| 7 | How `str0m` is told to probe for more | Lane C |

Not in version 1: the agent does not know how many pixels the client's screen can show,
so on a small screen rung 1 sends more than is seen. If stage 3 shows this matters, the
client reports its size in a new message behind a capability bit
([protocol.md, section 14](protocol.md#14-versions-and-changing-this-document)).
