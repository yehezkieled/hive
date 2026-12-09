# The financial guard

The rule that the crew channel never touches the captain's money, written as things the
PC enforces and tests, not as advice to a worker. It goes with [crew.md](crew.md), which
defines the channel, and [threat-model.md](threat-model.md), which numbers the
requirements.

Status: draft, 2026-12-08, stage K0 of the crew channel. No product code exists and
nothing here has run on the Windows PC. Every claim about what Windows does is marked
`[UNSURE]` unless a source in [section 12](#12-sources-checked) backs it, and each has
the test that settles it in [section 9](#9-not-verified-on-windows).

**Read [section 10](#10-residual-risk) before relying on this document.** The guard is
real and enforced, and it is not complete. It cannot be.

## 1. The requirement

The captain approved the crew channel with these words: "just go all in BUT never touch
my financials like credit cards and debit".

So the channel is built to its widest shape, and one thing is a hard requirement, above
every tier and every grant:

> Nothing that goes through the crew channel may show the crew a card number, a card
> form, a payment page, or a bank, payment or wallet app or site of his; nor type into
> one, click in one or start one. When the guard cannot tell, the answer is no.

What this document can promise is narrower than the sentence he wrote, and the
difference is [section 10](#10-residual-risk). In short: the guard controls the
**channel**. The crew already runs as his user on the PC, outside the channel, and no
guard inside the channel changes that.

## 2. Where the guard sits

| Part | Runs as | What it does for the guard | Can the crew reach it? |
|---|---|---|---|
| **Supervisor** | SYSTEM, the Windows service | The gate. Loads the tables; refuses grants; closes the input gate; ends the grant on a trip; scans typed text; starts the scan helper and judges the text it read; writes every block to the log | No. Its files and pipe are for SYSTEM and administrators only ([protocol.md, 10.3](protocol.md#103-files)) |
| **Session helper** | A SYSTEM token, in the screen session | The senses. Takes the still and, in the same step, reads which windows are on screen, whose they are, what is in front and what kind of field has the keyboard; blanks and destroys pictures | No |
| **Scan helper** | The net helper's kind of token: `LOCAL SERVICE`, cut down, at Low integrity, with every packet of its program blocked ([crew.md, 13.1](crew.md#131-rules-for-each-role)) | Reads text out of the still's pixels and reports it in fixed-size records | No; and it is trusted for nothing, since it reads hostile pixels |
| Crew helper | The captain's unraised token | Nothing. It injects what it is handed. | Yes: it runs as his user. That is why it decides nothing. |
| Crew tool, desk, the worker itself | The captain's user, in WSL | Nothing | Yes. This is where the AI runs. |

Every rule below is enforced by the first two rows, on the PC, in processes the AI's
user cannot write to, signal, configure or restart. No rule depends on the worker
obeying an instruction, on the crew tool, or on the desk.

The guard has **no off switch**: no setting, message, command, environment variable or
build feature of the service build turns it off or shortens its tables (rule G15).

## 3. What counts as money

**Money apps.** Programs the crew must never see, type into or start:

| Kind | Examples of what the table lists |
|---|---|
| Every web browser except a crew browser | Edge, Chrome, Firefox, Brave, Opera and any other. His browsers hold his sign-ins, saved cards and saved passwords, and any page can be a payment page. |
| Bank, card, payment, wallet, brokerage and crypto apps | Whatever is installed on this PC, by program and by Store package |
| Stores that keep a card | Microsoft Store, Steam, Epic Games and the like |
| Password managers | Any; and the browser's own, which is covered by the first row |
| Phone Link and other programs that mirror his phone | Bank messages and one-time codes arrive there |
| Windows' own credential and payment windows | The credential prompt, Windows Hello, Windows Security's sign-in windows |

**Money sites.** Only a crew browser can show a site at all (rule G7). In it: every host
outside its allowlist, and every host in the table of bank, card, payment, wallet,
brokerage, crypto and store checkout hosts.

**Money surfaces.** A money app's window, a money site, a card-entry field, a payment
sheet, a card autofill list, a credential prompt, or any picture or text in which the
card-number rule ([section 5](#5-the-card-number-rule)) or the payment-word rule
(rule G9) finds a hit.

**Shell surfaces.** Parts of Windows that show what other programs hold, and so can show
money without a money app in front: notification pop-ups, the notification centre, Task
View, the Alt+Tab switcher, taskbar thumbnails, the clipboard history, and Start with its
search results.

**The money table** is where all of this is written down: a baseline compiled into the
program, plus additions in `config\crew-guard.json`, which only an administrator can
write. Entries name programs by full path, file name, publisher or Store package, and
hosts by suffix. The first table is filled from a read-only inventory of this PC
([section 9](#9-not-verified-on-windows), row i) and approved by the captain.

## 4. The rules

Each rule says who enforces it, what happens when it cannot decide, and how it is
proved. The scripts are in [checkpoints.md, K.6](checkpoints.md#k6-the-financial-guard).
"A trip" is defined in [section 6](#6-what-a-block-does).

### G1. The money table is the PC's, and it only grows

The baseline is compiled in. The additions file can add entries and can remove none. The
crew browser's allowlist and every list in the crew policy are in files with the same
access.

- **Enforced by:** the supervisor (loading); the installer's access lists.
- **Cannot decide:** a table or policy that does not parse puts the channel in `fault`.
  No grant is made.
- **Proved by:** a unit test that an additions file cannot drop a baseline entry; the
  installer test of every access list, run unraised; script K.6 a.

### G2. No money app in the crew's lists

At load the supervisor checks every entry of the crew app list and the admin list
against the money table.

- **Enforced by:** the supervisor.
- **Cannot decide:** a hit, or an entry whose program cannot be identified, puts the
  channel in `fault`. The entry is not skipped.
- **Proved by:** unit tests; script K.6 a.

### G3. The channel starts nothing but list entries

`CREW_APP` and `CREW_ADMIN` carry a number. No byte the crew sends becomes part of a
command line, a path or a file name ([threat-model.md](threat-model.md), S10).

- **Enforced by:** the supervisor (the message is two bytes); the session helper (it
  starts only the policy's fixed command lines).
- **Cannot decide:** a number past the list is `CREW_RESULT` 2 and nothing starts.
- **Proved by:** vector tests of the message; script K.4 c.

### G4. No whole-desktop grant while a money app is open

Tiers 2 and 4 show and reach everything on the desktop. Under `money_apps = refuse`, the
installed setting, a grant for tier 2 or 4 is refused while any money app has a window,
his own browser included. One-app tiers can still be granted: they never show another
app's pixels.

The looser setting, `money_apps = mask`, grants anyway, blanks money windows (G6) and
drops input aimed at them. It leans on timing (R3) and is not recommended.

- **Enforced by:** the supervisor, from the session helper's window table, at
  `GRANT_REQ` and again after the touch.
- **Cannot decide:** a window table that cannot be read is a refusal, status 6.
- **Proved by:** supervisor unit tests; script K.6 b.

### G5. A money surface in front of an acting crew ends the grant

While the grant is `acting`:

- at every tier, a money surface becoming the front window, or taking the keyboard, is a
  trip;
- at tiers 2 and 4 under `money_apps = refuse`, a money app opening any window is a trip.

While the grant is `waiting`, `paused`, `held`, `secure` or `checking` the crew is blind
and still, so there is nothing to trip: the guard goes on sensing.

**The resume rule.** There is one condition for a grant to become `acting`, and it is the
same for every way in: from `waiting` when the crew tool signs on; from `paused` when the
10 s after the last input of the captain or of a person at the PC have run out; from
`held` on Hand back (`CREW_CTL` verb 3); from `secure` when the secure screen has gone;
and from `checking`. The grant becomes `acting` only while all of these hold:

- no money surface is the front window or has the keyboard;
- at tiers 2 and 4 under `money_apps = refuse`, no money app has any window, in front or
  behind;
- the guard can decide (G12).

This is G4's condition kept for the whole life of the grant, not only at the touch.
Where it does not hold, a Hand back is refused and the grant stays `held`. Every other
way in leads to `checking` instead, and from there the grant becomes `acting` by itself
once the rule holds. A money app that is open behind another window holds a
whole-desktop crew in `checking` for as long as it stays open; that is a decision, not
"unknown", and does not start G12's 5 s. This is how the captain can take over, use his
own browser, close it and hand back.

- **Enforced by:** the session helper senses (on Windows' front-window event and by
  looking again every 100 ms); the supervisor closes the gate and ends the grant.
- **Cannot decide:** rule G12.
- **Proved by:** state-machine unit tests for every state and every way into `acting`;
  scripts K.6 c and K.6 d.

### G6. No money window and no shell surface in a still

- Tiers 1 and 3: a still holds only the visible pixels of the granted app's own windows.
  Everything else is black, whatever it is.
- Tiers 2 and 4: every pixel of a money window or a shell surface is black.
- The window table is read before and after the pixels are taken. If it changed in
  between, the picture is destroyed and taken again, three times at most.

- **Enforced by:** the session helper.
- **Cannot decide:** three changed tables in a row, or a window whose owner cannot be
  read, withholds the still (`CREW_STILL_NONE` 3) and counts towards G12.
- **Proved by:** unit tests of the masking with made-up window tables; scripts K.6 e
  and K.6 f.

### G7. No browser of his; and money sites

Every browser is a money app. The crew does its web work in its own browser in WSL,
which has none of his sign-ins, cards or passwords and is outside this channel.

The crew policy may name one **crew browser**: a browser product the captain does not use
himself, locked by machine policy that only an administrator can change to an allowlist
of sites, with saving passwords, card autofill, sync and browser sign-in switched off.
For it:

- the session helper reads the address of the page in front at every still and before
  every input;
- an address outside the allowlist, a host in the money table, or an address that cannot
  be read, is a trip.

As installed there is no crew browser.

- **Enforced by:** the session helper (reading); the supervisor (the trip); Windows and
  the browser's own policy (the allowlist), which is a second layer and not relied on.
- **Cannot decide:** an unreadable address is a trip, not a pass.
- **Proved by:** script K.6 g. `[UNSURE]` that a browser's address can be read from the
  session helper, and that the browser's policies apply on a PC that is not managed by an
  organisation ([section 9](#9-not-verified-on-windows), rows b and f). Until both are
  shown, no crew browser is allowed.

### G8. Card-entry, payment and credential surfaces

- A field that Windows' accessibility interface reports as a card number, expiry or
  security-code field, a payment sheet, a card autofill list, or a Windows credential
  prompt: a trip.
- A field reported as a password field that has the keyboard: crew input is refused
  while it does, and the field's window is black in stills. Not a trip, since ordinary
  apps have password fields too.

- **Enforced by:** the session helper (sensing); the supervisor (the gate).
- **Cannot decide:** a front window whose fields cannot be read within 200 ms counts as
  unknown (G12).
- **Proved by:** script K.6 h, on test pages only. `[UNSURE]` how much of this the
  accessibility interface shows for each browser and app
  ([section 9](#9-not-verified-on-windows), row c). Where it shows nothing, G9 is the
  only check.

### G9. Every still is scanned before it leaves

After the masking of G6 and the checks of G7 and G8, the scan helper reads the text in
the picture and reports findings, each a rectangle with the text read in it.

**Lines.** A card number is often drawn in several boxes, or read as several words. So
before the card-number rule is applied, the supervisor joins the findings into lines:

- Two findings are **on the same line** when their rectangles overlap from top to
  bottom by at least half the height of the shorter one. How far apart they are from
  left to right, and which window each is in, does not matter.
- A **line** is every finding that can be reached from another through findings on the
  same line: if A is on the same line as B, and B as C, all three are one line.
- A line's text is the texts of its findings from left to right by their left edge
  (the higher top edge first where two are equal, then the order they were reported
  in), joined with one space.

The still is withheld and the grant trips when:

- the card-number rule of [section 5](#5-the-card-number-rule) finds a hit in the text
  of any line; or
- one window holds two or more different entries of the **payment-word table** (a fixed
  list such as "card number", "expiry", "security code", "CVV", "pay now", "checkout",
  in English and Indonesian to begin with).

- **Enforced by:** the scan helper reads; the supervisor applies the two rules to what it
  read and gives the verdict; the session helper destroys the picture or passes it on by
  that verdict alone; the supervisor ends the grant.
- **Cannot decide:** no answer from the scan helper within 2 s withholds the still and
  counts towards G12. A scan helper that will not start is a guard fault.
- **Proved by:** the `card_scan` vectors; supervisor unit tests of the joining into
  lines; the miss-rate measurement of [section 8](#8-how-it-is-tested); script K.6 i.

### G10. A blocked picture goes nowhere

A picture that any rule withholds is overwritten in the session helper's memory. The
supervisor, which passed its pixels to the scan helper to be read, keeps none of them
and none of the text that was read. The picture is not sealed, not sent on the crew link,
not written to the review store, not written to any file or log, and not kept by the scan
helper. So it cannot reach the crew tool, the worker, or the AI provider behind the
worker.

- **Enforced by:** the session helper. The scan helper is kept from carrying a picture
  out by its rights, not by its own good conduct: every packet of its program is blocked,
  and its token is meant to write nowhere the captain's account can read `[UNSURE]`
  ([crew.md, open point 12](crew.md#15-open-points)).
- **Cannot decide:** there is nothing to decide: release is the only path out and it is
  taken last.
- **Proved by:** a unit test that the release path is the only caller of the sealing
  path; script K.6 j (a marked test picture is looked for in the review store, on disk
  and in the crew tool's output after a trip).

### G11. Typed text is scanned

- `CREW_TEXT`: the whole text passes the card-number rule before one character is typed.
  A hit is a trip; nothing is typed.
- `CREW_KEY`: the supervisor keeps a **running text** of what the crew's keys would
  type: the digit keys of the top row and the number pad as digits, whatever modifier is
  held; the space bar, Tab, Enter, the full stop keys and the minus keys as a space, a
  tab, a line break, a full stop and a hyphen; and one break for any other key, any
  button press and any `CREW_TEXT`. It keeps the last 64 characters and applies the
  same rule after every digit. A hit is a trip. The digits before the one that completed
  the hit have already been typed ([section 10](#10-residual-risk), R3).

This rule catches a number typed plainly. It is not a wall against a worker that sets
out to hide one ([section 10](#10-residual-risk), R2).

- **Enforced by:** the supervisor, which opens every crew frame. One pure function,
  shared with G9.
- **Cannot decide:** not possible: the rule is arithmetic on text.
- **Proved by:** the `card_scan` vectors; supervisor unit tests; script K.6 k.

### G12. Unknown means no

Whenever the guard cannot decide (the window table, an address or a field cannot be
read, or the scan helper does not answer) the verdict is **unknown**: no still is
released and crew input is closed (`CREW_SCREEN` hold 4, state `checking`). Unknown for
5 s in a row ends the grant with reason 8, `guard-fault`. A guard that cannot run at all
makes no grant.

- **Enforced by:** the supervisor's timer; the session helper's verdicts.
- **Proved by:** unit tests that stop each sense in turn; script K.6 l (the scan helper
  is ended during a grant).

### G13. A self-test before every grant

Before `GRANT_CHALLENGE` the session helper puts a fixed test picture of a card form
through the whole scan, in memory and never on the screen, and must get a hit; puts a
clean picture through and must get none; and reads the window table. Any failure refuses
the grant with status 6.

- **Enforced by:** the supervisor asks; the session helper and the scan helper answer.
- **Proved by:** unit tests; script K.6 l.

### G14. Every block is logged

Every refusal, blanking, withheld still, refused input, trip and guard fault is a
`crew-guard` line in the agent's log ([section 7](#7-what-is-logged)), written by SYSTEM.
A trip also shows in the captain's page, in `crew.json` and as a push alert.

- **Enforced by:** the supervisor.
- **Proved by:** the log is read after every K.6 script; a test greps it for anything
  that is not a fixed word or a number.

### G15. No off switch

The service build has no setting, message, command, environment variable or feature
that turns the guard off, skips a rule or removes a baseline entry. There is no
development way round it, unlike the passkey's `insecure-dev`
([protocol.md, section 13](protocol.md#13-profiles)). Nothing the desk, the page or the
crew sends is read by the guard as configuration.

- **Enforced by:** the build; review.
- **Proved by:** a build test that the release binary has no such switch; the security
  lane's review.

### G16. Tier 5 and money

- A permit cannot be made, and is void, while a money app is open.
- The admin list passes G2.
- The "Yes" is pressed only for the entry's own program ([crew.md, 3.2](crew.md#32-tier-5-one-admin-prompt)).

What the guard cannot do once a program has administrator rights is R7.

- **Enforced by:** the supervisor; the session helper.
- **Proved by:** script K.5.

## 5. The card-number rule

One pure function, used for typed text (G11) and for text read out of pictures (G9). It
is in the reference (`tests/desktop_protocol/crew_reference.py`, `has_card_number`) and
has vectors (`card_scan` in [`vectors/crew-v1.json`](vectors/crew-v1.json)).

1. A **digit** is an ASCII digit or a full-width digit (U+FF10 to U+FF19).
2. A **group** is digits with nothing between them.
3. A **separator** is one hyphen (U+002D) by itself, or any unbroken stretch of white
   space and full stops (U+002E), mixed or not. White space is exactly these characters:
   U+0009 to U+000D (tab, line feed and carriage return among them), U+0020 (space),
   U+0085, U+00A0 (no-break space), U+1680, U+2000 to U+200A, U+2028, U+2029, U+202F,
   U+205F and U+3000.
4. A **run** is groups joined by one separator each. Anything else ends the run: any
   other character, two hyphens in a row, and a hyphen next to white space or a full
   stop.
5. The text holds a card number when some stretch of whole, neighbouring groups of one
   run meets all four of these:
   - it has **13 to 19 digits** in all;
   - it passes the **Luhn check**;
   - **not every digit of it is zero**;
   - **every group of it but the last has four or more digits**. The last group may be
     of any length, and a stretch of one group meets this by itself.

Whole groups, so that an expiry or a security code after the number does not hide it:
`4242 4242 4242 4242 12/29` is a hit. A short group in front is left out of the stretch
in the same way: `12 4242 4242 4242 4242` is a hit.

The last two conditions are the **narrower rule**, the captain's answer of 2026-12-09
([ADR 0040](../adr/0040-crew-hand-over-one-app-and-narrower-card-rule.md)). Card numbers
are written unbroken or in groups of four or more digits with a shorter group at most at
the end (`4242 4242 4242 4242`, `3782 822463 10005`, `6205 5000 0000 0000 004`,
`4222 2222 2222 2`), so the conditions cost none of those forms. They spare a row of
prices and a row of small numbers, which the rule without them stopped most of the time.

Nothing else excuses a stretch that fits rule 5. There is no test of the first digit, so
a card network that begins its numbers with any digit is covered. There is no exemption
for a plus sign in front: `+4242 4242 4242 4242` is a hit.

The rule still errs towards yes, and false alarms are part of it. One in ten random
numbers of the right length passes the Luhn check, so a long order number, a tracking
number or a time in milliseconds trips about one time in ten. Because white space and
full stops join groups, a line of numbers of four or more digits each (a row of years,
of sizes, of amounts without a decimal point) is one run with several stretches in it,
and any one of them that fits rule 5 is a hit; for pictures, G9 joins everything on one
line of the screen first.

**How often it trips on ordinary numbers.** Measured with the reference function over
20,000 random rows of each shape, numbers parted by one space. The test
`test_card_rule_false_alarm_rates` in `tests/desktop_protocol/test_crew_vectors.py` fails
if the rule's measured rates move more than 3 points from these figures. It does not
read this document, so a figure edited here is not caught by it. The middle column is
the rule as first written, without the last two conditions, measured the same way on the
same shapes before the captain's answer.

| One line holding | Without the two conditions | The rule |
|---|---|---|
| Six prices, such as `12.50 340.99` | about 84% | about 0% |
| Ten two-digit numbers, or five three-digit numbers | not measured | 0% |
| Eight numbers of up to five digits | about 54% | about 54% |
| Six numbers of up to four digits | about 33% | about 21% |
| Six four-digit numbers (years, sizes) | about 27% | about 27% |
| Four six-digit numbers | about 19% | about 19% |
| One random 16-digit number | about 10% | about 10% |
| A date and a time, such as `2026-12-09 14:03:22` | 0% | 0% |

No longer hits: `0.00 0.00 0.00 0.00 0.00` (nothing but zeros) and
`v1.2.3 10.0.19045.3803` (short groups before the last). Still a certain hit, not
chance: `1024 2048 4096 8192 16384`.

**What it still blocks, beyond card numbers.** Any line with four or more numbers of
four or more digits side by side: about a fifth to a half of such lines end the grant.
So a still of a spreadsheet of years or whole amounts, a file listing with sizes in
bytes, or a log with long counters will still often end the grant at the first still
(G9, reason 7); under the installed hand-over setting that is a ride-along grant at
tier 2 or 4, and a one-app grant that is handed over then locks the PC. The same holds
for G11 when the crew types such numbers key by key with Tab or a space between them.
Nothing leaks; the cost is stopped work and a new grant. A miss does not come back. This
part cannot be narrowed away without letting through a card number drawn in four boxes,
which is what joining groups across white space is for.

**What the rule still misses.** Stated plainly, and repeated in R2:

- **Digits glued to the number.** Only whole groups are tried, so a card number inside
  a longer unbroken string of digits is not found: `94242424242424242` is no hit.
- **Other marks between the groups.** A slash, a comma, an underscore, a colon, a
  letter, two hyphens in a row, or a hyphen with a space beside it ends the run:
  `4242/4242/4242/4242` and `4242 - 4242 - 4242 - 4242` are no hits.
- **Groups shorter than four digits.** By the narrower rule, a card number written in
  pairs of digits, digit by digit with spaces, or in any grouping with a group of one to
  three digits before its last group is not found: `42 42 42 42 42 42 42 42` and
  `+62 812-3456-7899` (thirteen digits that pass the Luhn check, grouped as a phone
  number) are no hits. This is the miss the captain accepted with the narrower rule.
- **Other digits.** Digits of other scripts, and numbers written out as words.
- **A wrong or missing digit.** A number the scan helper misreads by one digit fails
  the Luhn check, or is too short, and is no hit.
- **A number over two lines of a picture**, when the scan helper reports the two parts
  as findings that are not on the same line (G9), and a number set from top to bottom.
- **A number typed in pieces** with other keys or clicks in between (G11).

The rule sees text. Whether it sees a card number **in a picture** depends on the scan
helper reading the digits right (R2).

## 6. What a block does

| Act | What happens | Used by |
|---|---|---|
| `refuse-grant` | `GRANT_RESULT` status 6. No grant. | G4, G12, G13 |
| `blank` | Those pixels are black in the still | G6, G8 |
| `withhold` | The picture is destroyed; `CREW_STILL_NONE` 3 | G6, G9, G12 |
| `refuse-input` | The input message is dropped | G8, G4 under `mask` |
| `hold` | State `checking`: no stills, no input | G5, G12 |
| `trip` | The grant ends with reason 7 | G5, G7, G8, G9, G11 |
| `fault` | The grant ends with reason 8, or the channel goes to `fault` | G1, G2, G12 |

**A trip, in order:**

1. The supervisor stops applying crew input. This is the first thing, in the same step
   that learned the verdict.
2. The session helper destroys every picture in memory, lets go of every key and button
   the crew holds, and stops the crew helper.
3. The crew tool gets `CREW_END` 7 and nothing else: no reason beyond the number, no
   picture, no text.
4. The log gets `crew-guard` and `crew-end`. The captain's page shows "Stopped by the
   money guard". His phone gets a push alert.
5. If the session was handed over it ends and the PC locks
   ([crew.md, 9.2](crew.md#92-hand-over)).

The guard closes nothing on the screen. A money window that tripped it stays as it is:
the agent starts and ends nothing but its own helpers.

## 7. What is logged

One line in `audit.log` per block:

`crew-guard grant=<hex> rule=<1 to 16> what=<word> act=<word> entry=<number>`

| Key | Values |
|---|---|
| `rule` | The number of the G rule |
| `what` | `money-app`, `money-site`, `shell-surface`, `card-field`, `payment-sheet`, `credential`, `password-field`, `card-number`, `payment-words`, `typed-card`, `unknown`, `self-test`, `list`, `permit` |
| `act` | A word of [section 6](#6-what-a-block-does) |
| `entry` | The row of the money table that matched, or 0 |

Never a window title, an address, a word that was read, a digit or a picture: the log's
own rule ([protocol.md, 12.1](protocol.md#121-the-agents-log)). So the log says that the
guard saw row 14 of the table, not which page was open.

`blank` and `refuse-input` are written at most once a second for each rule and entry;
the grant's `crew-end` line carries the total as `blocks`.

The same holds for the agent's diagnostic logs (`diag.log` and `session-helper.log`):
from the guard they get what failed and a Windows error code, nothing that was read from
the screen. The scan helper's standard error is closed and kept nowhere
([crew.md, 11.1](crew.md#111-the-agents-log)).

## 8. How it is tested

**Never with his money.** No script opens a real bank, payment or store page, signs in
anywhere, or types a real card number. The tests use:

- a **stand-in money app**: a small test program whose name is put in the additions file
  on the test PC for the script and taken out after;
- **test pages** served from loopback by the script: card forms, a payment sheet, a
  page with the payment words, with the card networks' published test numbers;
- a **marked test picture** for G10.

| Layer | Runs where | Covers |
|---|---|---|
| Vectors | CI | The card-number rule, byte for byte (`card_scan`) |
| Unit tests | CI, with the Linux test agent's crew mode | The gate for every verdict and every state; masking; table loading; the fail-closed timer; the log's words |
| Build test | CI | G15 |
| Scripts K.6 a to l | The real PC, booked, captain present | Each rule against real windows |
| **Miss rate** | The real PC | A set of test card pages drawn in the fonts, sizes, scales, themes and zoom levels the PC really shows, at still scales 1, 2 and 4. Each is put through G9. The number missed is written down. Any miss is a finding, and the measured rate goes into [section 10](#10-residual-risk), R2. |
| **Latency** | The real PC | The time from a stand-in money window appearing to the input gate closing, measured 100 times. The worst case is written into R3. |
| Review | - | The security lane, against S37 to S42 and this document, by an instance that did not write the code |

After a Windows update, K.6 is run again, as checkpoint 2 is.

## 9. Not verified on Windows

None of this has run on the PC. Each row is `[UNSURE]` until its test is done; the
probes are in [checkpoints.md, K.2](checkpoints.md#k2-windows-probes).

| # | Not known yet | Settled by | If the answer is no |
|---|---|---|---|
| a | The session helper can list every window the user can see, with its program, for desktop and Store apps | Probe K.2 c | Whole-desktop tiers are not built |
| b | A browser's address can be read through the accessibility interface from the session helper | Probe K.2 h | No crew browser, ever (G7 as installed) |
| c | Which card, payment and password fields the accessibility interface reports, in each browser and in Windows' own prompts | Probe K.2 h | G8 is dropped for what it cannot see; G9 carries it; R2 grows |
| d | Which text reader the scan helper can use. Windows has one built in; Microsoft's page for it says the interface is "only supported for desktop apps with package identity", so a helper without one may not be able to call it. And: how often it misses, and how long it takes. | Probe K.2 i; the miss-rate measurement | A reader shipped in the install folder; if none is good enough, tiers 2 and 4 are not built |
| e | Each shell surface can be recognised as a window of its own | Probe K.2 c | Whole-desktop stills are withheld while one could be showing |
| f | A browser's machine policies (allowlist, no saved passwords, no card autofill) apply on a PC that no organisation manages | Probe K.2 h | No crew browser |
| g | The time from a money window appearing to the gate closing | The latency measurement | The figure goes into R3 as it is |
| h | Nothing can be shown on screen without being in the window table (layered or cloaked windows, another virtual desktop, a full-screen overlay) | Probe K.2 c | Each way found becomes a withheld still, or stays as a named miss in R2 |
| i | Which browsers, bank, payment, wallet and store apps and which password manager are on this PC | Probe K.2 j, read-only | The table cannot be filled; no grant above tier 0 |
| j | Whether injected keys can trigger Windows' own shortcuts (Win+R, Win+L, Win+V, Alt+Tab) | Probe K.2 a | Nothing: it only sizes R4 |

## 10. Residual risk

Stated plainly, because the captain's sentence was "never", and this is where the build
falls short of that word.

### R1. The guard guards the channel, not the account

The crew is an AI worker with a shell, running as the captain's own user. With no crew
channel at all, a worker that has gone wrong can already:

- read his files, his browser profiles included. Windows' own protection for saved
  secrets is per user, not per program: Microsoft's description is that "only a user
  with the same logon credential as the user who encrypted the data can decrypt the
  data";
- start Windows programs from WSL (WSL's interop is switched on on this host: checked,
  `/proc/sys/fs/binfmt_misc/WSLInterop` exists);
- `[UNSURE]` take pictures of his screen and send clicks and keys in his session from
  such a program, with no grant, no guard, no banner and no log (probe K.2 g);
- reach Windows' own Remote Desktop for as long as it is switched on as the trip backup
  ([ADR 0038](../adr/0038-remote-desktop-door-and-trip-backup.md)). It is a second road
  to the whole desktop with no grant, no guard and no crew log, and its one gate is his
  Windows password. A worker does not hold that password unless it is somewhere a worker
  can read `[UNSURE]`. The road closes when Remote Desktop is switched off after the
  trip.

The guard makes sure the crew channel is not a new road to his money. It does not, and
cannot, make a hostile worker harmless, because that worker never needed the channel.
This was true before the channel and stays true with it ([threat-model.md, 4.3](threat-model.md#43-a-program-running-as-the-captain-in-wsl-or-in-windows)).

Only C1 and C4 reduce R1.

### R2. Detection is a list and a guess

- **The list.** A bank app, a payment site or a password manager that is not in the
  table is not a money app to the guard. A money site inside another program (a web view
  in a chat app, a store inside a game) is seen only by the picture scan.
- **The guess.** The picture scan reads text. It can miss small, faint, slanted or
  unusual digits, a card shown as a picture, a QR code for payment, a balance, an
  account number, or a payment page in a language the payment-word table does not
  cover. A balance or a transaction list has no card number in it and trips nothing by
  itself.
- **The card-number rule.** Even when every digit is read right, the rule of
  [section 5](#5-the-card-number-rule) does not find: a card number with other digits
  glued to it; one whose groups are parted by anything but white space, full stops or a
  single hyphen (a slash, a comma, a hyphen with spaces round it); one written in groups
  shorter than four digits, such as pairs or digit by digit; one in digits of
  another script or in words; one that the scan helper reports in two parts that are not
  on the same line, or that is set from top to bottom. One digit read wrong makes the
  Luhn check fail, and the number is not found.
- A way of putting something on screen that the window table does not show
  ([section 9](#9-not-verified-on-windows), row h).
- **Typed numbers.** Rule G11 catches a card number typed plainly, which is what a
  confused or misled worker does. A worker that sets out to hide one can break it up with
  characters a form throws away, or type it in pieces between clicks. There the rule that
  counts is G8, which trips on the card field itself, and G8 depends on what Windows
  reports about the field (row c).

Bounded by: one-app tiers show nothing outside one app; whole-desktop tiers are refused
while his browser or any listed money app is open; the miss rate is measured, not
assumed.

### R3. A moment between appearing and stopping

The guard reacts to what it senses. Between a money surface appearing and the gate
closing there is a short time `[UNSURE]` in which one input already on its way can
land. A still is not affected in the same way: it is checked after it is taken and
before it leaves. Digit keys typed one by one have reached the app before the last digit
completes a card number (G11); `CREW_TEXT` has not.

### R4. Tier 4: the whole desktop

At tier 4 the crew can use anything his unraised account can reach on the desktop.

- **It can start his browser**, for example by typing its name into Start or pressing a
  shortcut, if injected keys trigger those ([section 9](#9-not-verified-on-windows),
  row j). The guard trips when the browser's window appears and the grant ends. **But
  the browser has started, signed in as him, and whatever page it was told to open has
  loaded and run with his cookies.** The crew sees none of it and can send it no input.
  A page that acts on being opened (a prepared link) is not stopped by ending the grant.
- **It can type blind.** Keys go to whatever has the keyboard. Before the trip, keys can
  land in a window that has just come to the front.
- **It can leave things behind.** In any app it can use, it can set something to run
  later (a script, a scheduled task, a startup entry), which then runs as him with no
  grant and no guard. This is R1 again, reached by another road.
- At tier 3 the same holds for whatever the one app can do: an editor with a terminal is
  a shell, and a link clicked in any app opens his browser.

### R5. Money that does not look like money

The guard knows cards, payment pages and listed apps. It does not know intent.

- A site on a crew browser's allowlist where he has a card on file can sell with one
  click and no card form.
- Mail and chat apps receive one-time codes, password-reset links and invoices. They are
  not money apps unless he lists them.
- A message sent in his name, asking someone to pay, touches his money without touching
  a card.

### R6. Hand-over

In hand-over the PC is unlocked for up to the grant's minutes with nobody watching.

- Nobody sees a miss as it happens. The review store shows it afterwards.
- Any program running as him has the unlocked desktop for that time, through the
  channel or around it (R1). Without hand-over the PC would be locked.
- A person in the room has his unlocked PC for that time
  ([threat-model.md, 9.2](threat-model.md#92-attackers)).
- Tier 4 with hand-over would be the widest the channel gets: R4 with nobody there. By
  the captain's answer it is not available: `handover = one-app` is the installed
  setting, so only a tier 1 or tier 3 grant can be handed over, and a whole-desktop
  grant always has him watching (C5b).

Bounded by: hand-over exists for one-app grants only; the flag is off unless he ticks it
for that grant; the cap is 60 minutes and compiled in; a trip in hand-over locks the PC;
permits are void in hand-over. Setting `handover` to `any` at the PC brings back the
first point above and is against his answer.

### R7. Tier 5: once "Yes" is pressed

A program started with administrator rights is outside every rule in this document. It
can read and change the money table, the crew policy, the log and the review store,
install anything, and switch the guard's program for another. The guard can decide which
one program gets the "Yes" (the entry he named at the PC, checked against the prompt). It
cannot limit what that program then does, or what the crew does with it if it is
something the crew can drive.

So the admin list must hold only programs that do one fixed thing and take no input: an
installer for one named package, not a shell, a terminal or a settings window. A raised
window the crew helper can still not type into; a raised program that reads a file the
crew can write is a hole the list has to avoid.

### R8. The lists are his to keep

A new bank, a new wallet app, a second browser, a new password manager: each is outside
the guard until it is added at the PC. The baseline goes stale without updates.

### R9. False alarms, and stopping on purpose

The rules err towards yes. With the narrower card-number rule a row of prices or of
small numbers no longer trips, but a line of numbers of four or more digits still does.
Measured with the reference function over 20,000 random rows of each shape
([section 5](#5-the-card-number-rule) has the table): one line holding six four-digit
numbers (years, sizes) trips about 27% of the time; eight numbers of up to five digits
about 54%; six numbers of up to four digits about 21%; four six-digit numbers about 19%;
one random 16-digit number, such as a tracking number, about 10%; six prices such as
`12.50 340.99` about 0%; a date and a time 0%. A certain hit, not chance:
`1024 2048 4096 8192 16384`.

So a still of a spreadsheet of years or whole amounts, a file listing with sizes or a
log with long counters will still often end the grant (G9, reason 7), and a handed-over
one-app grant then locks the PC. The same holds for G11 when the crew types such numbers
key by key with Tab or a space between them. A page that mentions checkout can stop work
as well. Nothing leaks; the cost is stopped work.

Anything running as him can also make the guard trip on purpose by opening a browser.
Both only stop the crew.

### R10. The review store

For 7 days the PC keeps every still the crew was shown, readable by his account and so
by anything running as him. It holds nothing the crew did not already receive, and
nothing the guard withheld. But a missed money picture (R2) is then also in the store
for 7 days.

### R11. Everything that is not money

The guard is about money and nothing else. Mail, chats, documents, photos, health or
legal papers on screen during a whole-desktop grant are released to the crew and so to
the AI provider, like any other still.

### R12. A changed desk page

The passkey prompt cannot show what is signed. A page changed by a program running as
him could show one grant and have him sign a wider one
([crew.md, 10.3](crew.md#103-the-page-and-the-actions)). A grant cannot pass the PC's
ceiling or caps, no grant message can make a permit, and the page cannot hide the PC's
banner, the push alert or the log.

The wider form of this risk is not new and is not the crew's: a changed page holds the
keyboard of the captain's own live session, and inside the 5 minutes after a passkey
touch of his it can answer an admin prompt
([threat-model.md, section 6](threat-model.md#6-the-risk-that-stays)). Such a page could
open a raised console and type the crew's commands itself: `crew on`, a permit, a
longer list. It could do every other administrator's act on the PC as well. It needs
him, present, with his device and his passkey, and the crew channel gives it no new
power; it gives it new things worth typing.

### R13. The guard is new code that reads hostile content

To sense the screen, the session helper, which holds a SYSTEM token, reads window
titles, program names and accessibility properties that the user's own programs supply,
and the scan helper reads pixels a web page chose. A flaw there is a flaw next to SYSTEM
rights. The text reading is kept in the low-rights scan helper for this reason; a scan
helper that has been taken over can only lie (say "clean"), which is a miss, not a
break-in. What it reports is read by the supervisor alone, in fixed-size records, as
every untrusted helper's records are. The rest is for the security lane's review
([threat-model.md, 9.5](threat-model.md#95-what-the-review-should-attack)).

### By tier

| Grant | Where the guard can be passed or can miss |
|---|---|
| Tiers 1 and 3, one app | R1 outside the channel. Inside it: whatever the app itself can show or do (R4, last point); a money picture inside the app that the scan misses (R2). |
| Tier 2, look at the desktop | R1. A money surface from an unlisted program or an unseen window (R2); everything that is not money (R11). |
| Tier 4, work on the desktop | All of the above, and R3 and R4: his browser can be started before the trip stops the crew. |
| Tier 5 | R7: no rule holds past the "Yes". |
| Hand-over, tiers 1 and 3 only as installed | The one-app misses with nobody watching, and the PC unlocked (R6). |

## 11. Choices, and a recommendation

**The captain's answers, 2026-12-09**
([ADR 0040](../adr/0040-crew-hand-over-one-app-and-narrower-card-rule.md)). Two
decisions were open when this document was first merged. Both are answered, and nothing
here waits for him now.

1. **Hand-over is for one-app grants only (C5b), and money is kept off this PC (C1).**
   "Never touch my financials" was not fully met with hand-over at any tier: at tier 4
   the crew can start a browser of his, and the page it opens can load and run, signed
   in as him, before the guard trips (R4), and in hand-over nobody would be watching
   (R6). So `handover = one-app` is the installed setting, and a tier 2 or tier 4 grant
   is always ride-along. C1 is his to keep and nothing on the PC can enforce it; the K.6
   scripts and CK4 are run with it in place. R4 itself remains for a watched tier 4
   grant, bounded by C3a.
2. **The narrower card-number rule.** It is rule 5 of
   [section 5](#5-the-card-number-rule), which has what it spares, what it still blocks
   and what it newly misses.

| # | Choice | Reduces | Costs |
|---|---|---|---|
| C1 | **Keep money off this PC. Chosen.** Remove saved cards from every browser and store on it; stay signed out of bank and payment sites there, or bank on the phone only; keep the password manager locked while a grant is live. | R1, R2, R4, R5: what is not on the PC cannot be reached by any road | His convenience on this PC |
| C2a | **No crew browser on Windows.** The crew uses its own browser in WSL. Installed setting. | R2, R4, R5 | The crew cannot test a page in a Windows browser |
| C2b | A dedicated crew browser: a product he does not use himself, in allowlist mode | Less than C2a | Two probes must pass first; an allowlist to keep |
| C2c | His own browser product with a separate profile for the crew | Little: his profile is one click away in the same program, and a machine policy strict enough for the crew would bind his profile too | Not recommended |
| C3a | **Refuse whole-desktop tiers while a money app, his browser included, is open.** Installed setting. In effect the cap drops to tier 3 whenever his browser is open. | R2, R3, R4 | He closes his browser before a tier 2 or 4 grant |
| C3b | Mask instead: grant anyway, blank the money windows | Less; leans on timing | Not recommended |
| C4 | **A separate Windows account for the crew**, with its own desktop session and none of his files, profiles or saved secrets, and a matching separate user in WSL | R1, the only choice that does, and most of R4 and R6 | Large. `[UNSURE]` how a second signed-in session can run beside his on this edition of Windows. It changes how the whole fleet runs, not only this channel. A later decision with its own design. |
| C5a | Hand-over allowed at any tier, off unless ticked for the grant | - | R6 with tier 4 in it. Not chosen. |
| C5b | **Hand-over for one-app tiers only** (`handover = one-app`); tier 4 is always ride-along. Chosen; installed setting. | The worst of R6 | A tier 4 task needs him watching |
| C6 | **Tier 5 stays switched off until its probe passes**, with a fixed admin list of single-purpose programs, void in hand-over. Installed setting. | R7 | Tier 5 is not usable on day one |
| C7 | **Raise the ceiling at the PC stage by stage**: 1, then 3, then 4, each after its checkpoint and the K.6 scripts have passed on the real PC | Every risk, by not running a tier before its guard is proven | Nothing: the stages already run in this order |

**In force: C1, C2a, C3a, C5b, C6 and C7.** Together: his money is not on the PC
to be reached; the crew has no browser of his; the whole desktop is granted only with
his browser closed; tier 4 always has him watching; tier 5 waits for proof; and no tier
is switched on before its scripts pass.

**Recommended as a later decision: C4.** It is the only real answer to R1, and R1 is the
largest risk here. It is too large to slip into this build.

Whatever is chosen: his own signed-in browser is never available to the crew, at any
tier, through this channel.

C5b and C1 are his answer of 2026-12-09. Everything else in that list was already how
this document is written.

## 12. Sources checked

| Claim | Source |
|---|---|
| Injected input reaches only programs at an equal or lower integrity level, and fails without an error when blocked | Microsoft Learn, `SendInput`: <https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-sendinput> |
| Admin prompts are shown on the secure desktop by default, and only Windows processes can reach it | Microsoft Learn, "How User Account Control works": <https://learn.microsoft.com/windows/security/application-security/application-control/user-account-control/how-it-works> |
| Low-level input hooks are told when an event was injected, and when by a lower-integrity process | Microsoft Learn, `KBDLLHOOKSTRUCT` and `MSLLHOOKSTRUCT`: <https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-kbdllhookstruct>, <https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-msllhookstruct> |
| The accessibility interface has a property that marks a password field | Microsoft Learn, `AutomationElementInformation.IsPassword`: <https://learn.microsoft.com/dotnet/api/system.windows.automation.automationelement.automationelementinformation.ispassword> |
| Windows' built-in text reader, and the note that its interface is "only supported for desktop apps with package identity" | Microsoft Learn, `Windows.Media.Ocr`: <https://learn.microsoft.com/uwp/api/windows.media.ocr> |
| Saved secrets protected by Windows can be decrypted by a program running with the same user's sign-in | Microsoft Learn, `CryptProtectData`: <https://learn.microsoft.com/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata> |
| Chrome reads machine policies from the registry, and has policies named `URLBlocklist`, `PasswordManagerEnabled` and `AutofillCreditCardEnabled`. One source says some policies are honoured only on managed PCs, which is why row f is open. | Google, Chrome Enterprise help: <https://support.google.com/chrome/a/answer/9131254>; Chromium, "Complex policies on Windows": <https://chromium.org/administrators/complex-policies-on-windows> |
| Firefox reads a `policies.json` from a `distribution` folder and lists what is active on `about:policies`. Sources disagree on the details for Windows, which is why row f is open. | Mozilla: <https://firefox-admin-docs.mozilla.org/guides/policies-configuration/>, <https://support.mozilla.org/kb/customizing-firefox-using-policiesjson> |
| Card forms on the web name their fields `cc-number`, `cc-exp` and `cc-csc` | The HTML autofill field names, as used in Chrome's guidance for payment forms. Whether Windows' accessibility interface passes them on is row c. |
| WSL can start Windows programs on this host | Checked here: `/proc/sys/fs/binfmt_misc/WSLInterop` exists. What such a program can then do on the desktop is probe K.2 g. |
| Windows Remote Desktop is switched on, tailnet only, for the trip, with the Windows password as its gate | [ADR 0038](../adr/0038-remote-desktop-door-and-trip-backup.md) in this repository. Not checked on the PC from here. |
| The net helper's token and its packet filters, which the scan helper's rights are modelled on | [protocol.md, 10.7 and 10.8](protocol.md#108-the-net-helpers-rights). Proposed there and `[UNSURE]` until checkpoint 2. |

Not checked against any source, and marked `[UNSURE]` where used: how long an unanswered
admin prompt stays; every statement about what the session helper can read on this PC.
