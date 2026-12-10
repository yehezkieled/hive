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

If `max_decode_pixels` is below the encoded size of every allowed rung, the ladder returns
no picture. The agent sends no video until a later input allows a rung again. It does not
send a new protocol message; telling the client about this condition remains open.

## 1. What the ladder decides

| Decision | Reaches the client as |
|---|---|
| The **rung**: a picture size and a top frame rate; Standard also has a selected frame rate | `SCREEN.rung`, the encoded size and the frame rate ([protocol.md, section 8.5](protocol.md#85-ctl-channel-agent-to-client)) |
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
| 2 | Standard | 0.75 | 2580 × 1080 | 30 to 60 | 5 to 10 Mbit/s | A direct path from Indonesia |
| 3 | Light | 0.5 | 1720 × 720 | 30 | 1.5 to 4 Mbit/s | A relayed path, weak hotel wifi |
| 4 | Survival | 0.375 | 1290 × 540 | 15 | 0.5 to 1.2 Mbit/s | Poor mobile data |

These are the plan's four tiers. Standard runs at either 30 or 60 frames a second. The
selected Standard frame rate is part of ladder state: down-pressure changes it from 60
to 30 before another down step may shrink the picture; up-pressure changes it from 30 to
60 before another up step may enlarge the picture. Both transitions use the upper half
of Standard's bitrate range. Any size change or skipped tier lands at the new tier's
lowest frame rate. A shared relay is capped at Standard and 30 frames a second.

- **Size.** The encoded picture is the view times the scale, each side rounded down to an
  even number. For the focus region (for example 1920 × 1440) rung 2 is 1440 × 1080.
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
| Round trip and loss | The same message. Used for the meter and for repair ([section 5](#5-rules-that-hold-at-every-rung)), not for choosing the rung. Loss also decides when the ladder may probe for more ([section 4](#4-choosing-the-rung), "Asking the link for more"). |
| How much is waiting to be sent, as milliseconds of picture | The net helper's send queue |
| Whether the link pads the picture now | The net helper's `FEEDBACK`. Decides only whether a probe may start and run ([section 4](#4-choosing-the-rung), "Asking the link for more"). |
| The view's size | The session helper itself |
| The path: direct, shared relay, peer relay, unknown | The supervisor, from Tailscale |
| The largest picture the client can decode | A setting, from the stage 0 iPad probe |

The session helper keeps every value from the net helper inside sane bounds before use
(`E` between 100 and 100,000 kbit/s), because the net helper is not trusted
([threat-model.md, section 4.7](threat-model.md#47-a-compromised-net-helper)). A lying net
helper can make the picture worse or flood the link. It cannot do more.

## 4. Choosing the rung

```
A       = 0.75 * E                    leave room for repair packets and the data channels
ceiling = 1                           the best rung allowed
          2 on a shared relay path    no more than Standard at 30 frames/s
          and never a rung whose picture is larger than the client can decode
frames  = the rung's lowest rate, except Standard may be at 60
          Standard at 60 is forbidden when the path is a shared relay

every tick:
  down = false

  DOWN, at once when the link cannot carry the rung:
    if more than 250 ms of picture is waiting:
        if rung == 2 and frames == 60:
            frames = 30
        else:
            rung = min(4, rung + 1)
            frames = the new rung's lowest rate
        down = true
    else if rung == 2 and frames == 60 and A < (lo(2) + hi(2)) / 2 for 2 ticks:
        frames = 30
        down = true
    else if A < lo(rung) for 2 ticks in a row:
        rung = the best rung r, from the ceiling down, with lo(r) <= A; rung 4 if none
        frames = the new rung's lowest rate
        down = true

    if down:
        if this is within 10 s of the last step up:  hold = min(2 * hold, 160 s)
        last_down = now

  UP, slowly and one rung at a time:
    if not down and rung == 2 and frames == 30
         and path is not a shared relay
         and A >= 1.2 * ((lo(2) + hi(2)) / 2) for `dwell` ticks in a row
         and now - last_down >= hold:
        frames = 60
    else if not down and rung is below the ceiling
         and A >= 1.2 * lo(next rung up) for `dwell` ticks in a row
         and now - last_down >= hold:
        rung = next rung up
        frames = the new rung's lowest rate

  if path is a shared relay and rung < ceiling:
      rung = ceiling
      frames = the new rung's lowest rate

  if path is a shared relay and rung == 2:
      frames = 30

  if now - last_down >= 300 s:  hold = 20 s

  bitrate = min(A, hi(rung))
  frames  = the rung's, except on rung 4 when A < lo(4):  max(5, 15 * A / lo(4))
```

| Value | Start | Meaning |
|---|---|---|
| Tick | 500 ms | How often the ladder runs |
| Headroom | 0.75 | The share of the estimate given to the picture. 0.85 at first; at 0.85 profile B (section 7) froze for up to 2.1 s and asked for 15 to 18 key frames in 5 minutes, against up to 1.15 s and 3 to 9 at 0.75 |
| Down after | 2 ticks (1 s) | How long the link must be short before stepping down |
| Queue limit | 250 ms | More than this waiting means the link is short right now |
| Up margin | 1.2 | How far above the next rung's lower bound the link must be |
| Standard frame-rate threshold | `(lo(2) + hi(2)) / 2` | The midpoint of Standard's bitrate range; Standard changes between 30 and 60 frames/s against this threshold |
| `dwell` | 10 ticks (5 s) | How long it must stay there before stepping up |
| `hold` | 20 s, doubling to 160 s | The wait after a step down. It doubles when a step up is followed by a step down within 10 s, and returns to 20 s after 5 quiet minutes. |
| Frame-rate floor | 5 frames/s | The least frame rate below the Survival rung's lower bound |

**Frame rate falls before picture size.** Standard at 60 first changes to 30 on the
ordinary down test, and only a later down test may shrink it to Light. Standard rises
from 30 to 60 on the ordinary up test, measured against the upper half of its bitrate
range. Every size change, in either direction, and every skipped tier lands at the new
tier's lowest frame rate. A shared relay cannot enter Standard at 60. Stepping down may
skip tiers; stepping up never does. The growing hold keeps a link between rungs from
flickering.

**The start.** A connection starts on rung 3 at its lowest frame rate with a key frame,
so the first picture arrives quickly on any link. For the first 10 s, `dwell` is 2 ticks
and `hold` is 0. A good link reaches rung 1 in about 3 s `[UNSURE]`. When a client
comes back within the 60 s of grace
([protocol.md, section 4.5](protocol.md#45-coming-back)), it starts one rung below the
rung it had.

**Asking the link for more.** A bandwidth estimate only grows if something is sent to
test it, and the picture sends only `A`, less than the estimate, so without help the
estimate stays where it first settled. Each tick the ladder gives the transport two
rates, `padding` and `desired`; with `str0m` this is `rtc.bwe().set_bitrate(padding,
desired)` (`hive-desktop-rtc`, `Agent::set_bitrate`). Padding tops the sent rate up to
`padding`; a raise of `desired` above the estimate makes `str0m` probe towards it.

On the PC the session helper sends the two rates to the net helper in a `RATES` record
each time they change ([protocol.md, section 10.4](protocol.md#104-pipes)), and the net
helper calls `set_bitrate` for the connection it sends the picture to.

The transport pads only while the picture moves (section 5, rule 1), and tells the
ladder whether it pads now in every `FEEDBACK`. A probe starts and runs only while it
does: on a still picture a probe would send nothing, so it stops without counting as
failed, no wait grows from it, and the next motion is probed at once. "Moves" here is
the transport's own measure, which looks back over 1 s, so it can pad a picture that has
just stopped: for up to 1 s after a burst of frames shorter than 1 s (see below). It
reports padding in `FEEDBACK` then too, so the ladder may start a probe in that window.

- Normally `padding` is the encoder's bitrate and `desired` is `min(A, hi(rung))`, so
  `str0m`'s own probes, which burst above the estimate, run only when asked for.
- A **probe** for the next rung up runs when the estimate is under what that rung needs
  (`need = 1.2 * lo(next) / headroom`), the transport pads, the hold allows a step up,
  the link has lost less than 1% for `dwell` ticks, and the wait after the last probe is
  over. While it runs, `padding` is `need / 1.5 * 1.1` but at most 1.1 times the
  estimate, so it climbs as the estimate does rather than jumping past what the link has
  shown it carries (`str0m` grows its estimate to at most 1.5 times what is
  acknowledged) and `desired` is `need`. It runs on after the estimate reaches `need`,
  through the dwell, because without padding the estimate falls back before the step up.
- A probe ends with the step up; or, when the estimate falls by 10% or more in a tick,
  the link loses 1% or more, or 15 s pass, it stops and the next one waits: 40 s after
  the first failed probe, then twice as long each time up to 160 s. A change of rung,
  either way, cuts the wait to at most 20 s from then, since failed probes for one rung
  say nothing about another.
- While the picture is still, the transport pads nothing up to `padding`. It pads again
  from 1 s after a run of frames began (a run ends at a gap of 1 s), while the last frame
  is under 1 s old and the frames of the last second carry at least 100 kbit/s. It does
  not need frames to still be coming: a burst shorter than 1 s is padded from 1 s after
  it began until its frames are over 1 s old, so for at most the burst's own length,
  after the picture has stopped. A burst of one frame is never padded.
  `str0m` pads by sending the last video packet again,
  and after the small frames a tap, typing in a shell or a blinking caret make, that is a
  flood of tiny packets; such frames, however often, are not motion.
- While the picture is still, the estimate the ladder reads is no lower than it was while
  the picture last moved, unless the link has lost 5% or more for 2 s (a quiet picture
  sends so few packets that one report's loss is noisy: on a link losing 2%, single
  reports reach 5%). At the first frame after a still spell, and again when padding
  turns back on (output may scroll straight after typing, with no gap), if the estimate
  has fallen, `str0m`'s estimator starts again from that value; otherwise its pacer holds back an
  encoder set from the held estimate, the queue reads as overuse, and the estimate falls
  on down. A picture that sends almost nothing drives the estimate down (on a jittery link
  delay noise counts as overuse, which cuts the estimate to 85% of what was acknowledged),
  and that fall says nothing about the link.
- The risk this takes: the held estimate does not age. If the link gets slower during a
  long still spell and loses less than 5%, the picture comes back at the old rate and
  only a queue over 250 ms or loss brings the rung down. Short bursts may not correct it
  either: the held estimate is set only while padding is on, so once a sustained motion
  has set it, if the link slows and the picture then moves in bursts shorter than 1 s
  with gaps of 1 s or more (a window opening, a page flick), the link is padded only for
  up to the burst's own length, starting 1 s after the burst began, and a one-frame burst
  is never padded. That may be too short for the estimate to fall to the slower link's
  rate (not measured `[UNSURE]`), so the stale higher estimate can stay what the ladder
  reads and what `str0m`'s estimator is started from again at each burst and each time
  padding turns on, and the rung then steps down only by the 250 ms queue rule or 5% loss
  for 2 s. The simulator's links do not change during still spells or between bursts, so
  no test covers it.

**Changing the encoder.** Bitrate and frame rate change without restarting the encoder
(NVIDIA's `NvEncReconfigureEncoder`, per the plan). The bitrate is raised only when the
budget has risen by 10% or more, at most once a tick; it is lowered at once whenever the
budget falls, so the encoder never runs above `min(A, hi(rung))`. A change of size
starts with a key frame, and `SCREEN` is sent before it. A frame-rate change within Standard keeps the same size.

## 5. Rules that hold at every rung

These are the plan's four rules, made exact.

1. **Nothing changes, nothing is sent.** No frame while the screen is still. No key
   frames on a timer.
2. **Only the newest frame.** The encoder holds at most one frame that is waiting; a
   newer one replaces it. When more than one frame's worth is waiting to be sent, the
   next frame from the screen is skipped, not queued. Old pictures are never shown late.
3. **Repair in this order.** A lost packet is sent again when the client asks (NACK),
   and that resend goes out twice, 20 ms apart: `str0m` answers a NACK for the same
   packet at most once a round trip, and the client asks again only just over a round
   trip later, so without the second copy a lost resend is never replaced and the
   picture waits for a key frame. Only resends the client asked for are copied, never
   padding. If that cannot arrive in time, the encoder is told the lost picture is unusable and
   carries on from an older good one ("reference invalidation") where the encoder can.
   A full new picture (key frame) is the last resort, at most one a second, and no
   larger than the link carries in 300 ms at the current bitrate `[UNSURE]`.
4. **Input is never slowed for the picture.** Pointer and key messages travel on their
   own channels and are not counted in the bitrate.

## 6. What the client shows

The strip's meter reads, from sealed messages and the browser's own statistics: the path,
the round trip, the loss, the bitrate received, the frames a second, and the rung's
name. Standard's frame rate ranges from 30 to 60 frames a second.

The **link test** button measures for 30 s and sends the result to the agent's log as a
`LINK_REPORT` ([protocol.md, section 8.1](protocol.md#81-auth-channel-client-to-agent)).
The agent writes the client's figures next to its own (path, rung reached, bitrate
sent), so the first evening in Indonesia leaves numbers to tune from.

**Hiding the round trip.** Over a 200 ms round trip the picture shows a tap a quarter of
a second late or more, so the client shows it at once from what it sent, and reads
nothing of it back from the PC:

- the pointer shape where a tap, a hold or a drag put the PC's cursor
  ([protocol.md, section 8.5](protocol.md#85-ctl-channel-agent-to-client));
- a ring where a finger tapped.

The client shows nothing of what is typed. It cannot know which field has the PC's
focus, so it would show in clear a password the PC hides, such as one typed for `sudo`.
The picture is the only place typed characters appear.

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
| A | Rung 2 or better is held; tap-to-screen is under 250 ms for 95% of taps |
| B | Rung 3 is held; tap-to-screen is under 350 ms for 95% of taps; no freeze over 1 s |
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
rung, frame rate and bitrate, run on Linux:

1. A steady link in the middle of each rung's band holds that rung.
2. A link that falls from 20 to 1 Mbit/s reaches rung 4 within 2 ticks, without visiting
   every rung on the way.
3. A link that rises from 1 to 20 Mbit/s climbs one rung at a time, and no faster than
   `dwell` and `hold` allow.
4. A link that sits just under a rung's lower bound does not flicker: the growing `hold`
   shows in the number of rung changes over 5 minutes.
5. The start: rung 3 first; rung 1 within 3 s on a 50 Mbit/s link.
6. A shared relay path never goes above rung 2 or 30 frames/s, including when the path
   changes from direct while at Sharp, entering Standard from Sharp or raising its rate;
   it still reaches rungs 3 and 4 when their lower bounds require them. A change to a
   direct path lifts the ceiling.
7. The focus region uses bounds scaled by `f`.
8. Below `lo(4)` the frame rate falls towards 5 and the bitrate never exceeds `A`.
9. Wild values from the net helper (zero, huge, changing every tick) are clamped and
   cause no rung change faster than the rules allow.
10. A queue over 250 ms first lowers Standard from 60 to 30 frames/s, then a later down
    step may shrink the picture; it also steps down every other rung.

## 9. Open points

| # | Not known yet | Settled by |
|---|---|---|
| 1 | Every number in sections 2, 4 and 7 | Stage 3 on the simulator; then the Indonesia evening |
| 2 | The home connection's upload speed, which caps everything | Captain step C1 (read-only measurements) and a speed test |
| 3 | How good a shared Tailscale relay is for video, and whether the ceiling of rung 2 at 30 frames/s is right | The phone-hotspot test of stage 3; the Indonesia evening |
| 4 | The largest picture and the H.264 level the iPad decodes over WebRTC | Stage 0 iPad probe |
| 5 | Whether the encoder can invalidate references (rule 3) from a SYSTEM-token process | Lane D, at checkpoint 2 |
| 6 | Whether the bitrate need falls in step with the pixel count (the `f` factor) | Stage 3, on text |
| 7 | ~~How `str0m` is told to probe for more~~ Settled: see "Asking the link for more" in section 4 | Lane C |
| 8 | The lowest-rung floor and link-budget policy | Stage 3 simulator; bring it to the captain only if the picture is unusable |

Not in version 1: the agent does not know how many pixels the client's screen can show,
so on a small screen rung 1 sends more than is seen. If stage 3 shows this matters, the
client reports its size in a new message behind a capability bit
([protocol.md, section 14](protocol.md#14-versions-and-changing-this-document)).
