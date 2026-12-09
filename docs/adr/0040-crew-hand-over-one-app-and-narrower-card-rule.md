# Crew hand-over for one-app grants only, and the narrower card-number rule

## Status

Accepted, 2026-12-09, with the captain's answers to the two decisions
[ADR 0039](0039-crew-channel-and-financial-guard.md) left open. It changes two things
ADR 0039 recorded as installed or as written; everything else in ADR 0039 stands.

## Context

ADR 0039 specified the crew channel and its financial guard, and was merged with two
decisions open for the captain.

1. **Hand-over.** The installed setting let any grant be handed over, tier 4 included.
   At tier 4 the crew can start a browser of his, and the page it opens can load and
   run, signed in as him, before the guard trips. Handed over, nobody is watching when
   that happens. So "never touch my financials" was not fully met.
2. **The card-number rule.** As first written it caught a card number in every ordinary
   written form that was tried, and it also ended a grant on ordinary numbers: about 84%
   of lines holding six prices, and a fifth to a half of lines of plain numbers. Work on
   anything with a table would usually have stopped at the first still.

The specification recommended one-app hand-over with money kept off the PC, and a
narrower card-number rule, and waited for his word. No crew code was to be written
before the first answer.

## Decision

The captain answered both on 2026-12-09.

- **Hand-over is for one-app grants only, and money is kept off this PC.** The installed
  crew policy has `handover = one-app`: only a tier 1 or tier 3 grant can be handed
  over, and a tier 2 or tier 4 grant is always ride-along, with him watching. He keeps
  saved cards and bank and payment sign-ins off this PC and keeps the password manager
  locked while a grant is live. The second half is his to keep; nothing on the PC can
  enforce it.
  ([`crew.md`, 3.3 and 9.2](../desktop/crew.md#92-hand-over);
  [`financial-guard.md`, section 11](../desktop/financial-guard.md#11-choices-and-a-recommendation),
  C5b and C1.)
- **The card-number rule is the narrower one.** A stretch of whole, neighbouring groups
  is a card number when it has 13 to 19 digits, passes the Luhn check, is not all
  zeros, and has four or more digits in every group but its last. The last two
  conditions are new. The rule, its reference function and its vectors change together
  ([`financial-guard.md`, section 5](../desktop/financial-guard.md#5-the-card-number-rule);
  `tests/desktop_protocol/crew_reference.py`, `has_card_number`;
  `card_scan` in [`vectors/crew-v1.json`](../desktop/vectors/crew-v1.json)).

Nothing is built by this decision. It removes the one wait that stood before the first
crew code.

## Consequences

- **A whole-desktop task needs him watching.** A tier 4 grant cannot be left with the
  crew. The risk of a browser started at tier 4 remains for a watched grant; it is
  bounded by refusing whole-desktop grants while his browser or a money app is open.
- **Rows of prices and of small numbers no longer stop work.** Measured with the
  reference function over 20,000 random rows of each shape: a line of six prices trips
  about 0% of the time, where it was about 84%; a line of nothing but zeros and a
  version string beside a build number no longer trip.
- **Lines of longer numbers still do.** Four or more numbers of four or more digits side
  by side end the grant about a fifth to a half of the time: six four-digit numbers
  about 27%, eight numbers of up to five digits about 54%, four six-digit numbers about
  19%. That is the price of joining groups across white space, which is what catches a
  card number drawn in four boxes. It is not narrowed further.
- **One new miss is accepted.** A card number written in groups shorter than four
  digits, such as pairs of digits, digit by digit with spaces, or grouped like a phone
  number, is not found. One published vector changes from a hit to a miss for this
  reason: `+62 812-3456-7899`.
- **The vectors change in place.** `crew-v1.json` is regenerated under the same crew
  version, because no implementation of the crew channel exists yet to disagree with
  it. Once one does, a change to the rule is a new crew version, as
  [`crew.md`, section 14](../desktop/crew.md#14-versions-vectors-and-changing-this-document)
  says.
- **The text in ADR 0039 about two open decisions is history.** ADRs are not edited; this
  one records the answers.
