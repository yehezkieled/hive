"""The Desktop page's client, run under Node against a PC agent played from the test vectors.

``desktop_dom.js`` loads ``desktop_protocol.js`` and ``desktop_client.js`` into a minimal
browser, opens the whole screen, loses the connection, then plays one come-back scenario
(protocol.md 4.5) and prints what the page showed and sent.
"""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parents[2]
PAGES = ROOT / "src" / "hive" / "gateway" / "pages"
VECTORS = ROOT / "docs" / "desktop" / "vectors" / "v1.json"
DESKTOP_DOM = Path(__file__).with_name("desktop_dom.js")

pytestmark = pytest.mark.skipif(shutil.which("node") is None, reason="node not installed")


def play(scenario: str) -> dict[str, Any]:
    done = subprocess.run(
        [
            "node",
            str(DESKTOP_DOM),
            str(PAGES / "desktop_protocol.js"),
            str(PAGES / "desktop_client.js"),
            str(VECTORS),
            scenario,
        ],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    out: dict[str, Any] = json.loads(done.stdout)
    if "open" in out:
        assert out["open"] == {"gate": False, "note": "", "state": "Live", "sockets": 1}
        assert out["openInput"] > 0
    if "lost" in out:
        assert out["lost"] == {"gate": False, "note": "", "state": "Reconnecting", "sockets": 2}
    return out


def test_a_come_back_sends_no_input_until_ready_is_opened() -> None:
    """Keys and moves between the last sign-off message and READY went out sealed (6.4, 7.3)."""
    out = play("input-before-ready")
    assert out["beforeReady"] == 0
    assert out["afterReady"] > 0
    assert out["back"]["state"] == "Live"


def test_the_bar_says_live_only_after_the_come_backs_ready() -> None:
    """The 15 s refresh, or a SCREEN ahead of READY, drew "Live" over a come-back (6.4)."""
    out = play("bar-before-ready")
    assert out["refreshed"]["state"] == "Reconnecting"
    assert out["screenFirst"]["state"] == "Reconnecting"
    assert out["back"]["state"] == "Live"


def test_a_come_back_tries_again_when_the_desk_closes_the_set_up_websocket() -> None:
    """One closed websocket ended the come-back at the tiles with "Nothing was opened"."""
    out = play("desk-fails-then-answers")
    assert out["failed"] == {"gate": False, "note": "", "state": "Reconnecting", "sockets": 2}
    assert out["retried"]["sockets"] == 3
    assert out["back"] == {"gate": False, "note": "", "state": "Live", "sockets": 3}


def test_a_come_back_gives_up_after_45_seconds() -> None:
    out = play("desk-fails-past-the-budget")
    assert out["failed"] == {
        "gate": True,
        "note": "The connection was lost for too long. "
        "The PC locks itself; tap a tile to open it again.",
        "state": "Not open",
        "sockets": 2,
    }


def test_a_disconnected_blip_that_mends_stays_live_with_no_new_connection() -> None:
    """A weak link reads 'disconnected' for a while; ICE mends it with no passkey touch."""
    out = play("disconnected-blip")
    assert out["disconnected"] == {"gate": False, "note": "", "state": "Live", "sockets": 1}
    assert out["after"] == {"gate": False, "note": "", "state": "Live", "sockets": 1}


def test_a_connection_disconnected_then_failed_comes_back() -> None:
    """'failed' follows 'disconnected' well after the network goes; then it comes back (4.5)."""
    out = play("disconnected-drop")
    assert out["disconnected"] == {"gate": False, "note": "", "state": "Live", "sockets": 1}
    assert out["back"] == {"gate": False, "note": "", "state": "Live", "sockets": 2}


def test_the_come_back_gives_up_45_seconds_after_the_drop_not_after_failed() -> None:
    """The agent's 60 s run from the drop, so the page stops 45 s after 'disconnected',
    not 45 s after the browser calls the connection failed (4.5)."""
    out = play("disconnected-past-the-budget")
    assert out["failed"] == {
        "gate": True,
        "note": "The connection was lost for too long. "
        "The PC locks itself; tap a tile to open it again.",
        "state": "Not open",
        "sockets": 2,
    }


def test_close_while_coming_back_says_the_desktop_is_still_open_on_the_pc() -> None:
    """It said "Closed. Nothing was opened." though the session lives on until it locks."""
    out = play("close-while-coming-back")
    assert out["closed"] == {
        "gate": True,
        "note": "Closed. The desktop stays open on the PC until it locks itself, within a minute.",
        "state": "Not open",
        "sockets": 2,
    }


def test_a_finger_lifted_while_coming_back_does_not_turn_later_taps_into_right_clicks() -> None:
    """The lifted finger stayed on the books, so every later tap was a two-finger right click."""
    out = play("finger-lifts-while-coming-back")
    assert out["tap"] == [["BUTTON", 0, 1], ["BUTTON", 0, 0]]


def test_a_link_test_cut_short_by_a_lost_connection_can_be_run_again() -> None:
    """The button stayed disabled and its note stayed up for the rest of the page's life."""
    out = play("link-test-cut-short")
    measuring = {"disabled": True, "note": "Measuring the link for 30 s…"}
    assert out["testing"] == measuring
    assert out["after"] == {"disabled": False, "note": ""}
    assert out["again"] == measuring


def test_touch_moves_keep_to_120_a_second_and_end_on_each_fingers_last_position() -> None:
    """protocol.md 8.4: twenty moves of two fingers in one instant went out as twenty frames."""
    out = play("touch-moves-are-paced")
    assert out["atOnce"] == 1
    assert out["within8ms"] == 1
    moves = out["moves"]
    assert [m[0] for m in moves] == ["TOUCH_MOVE"] * 3
    last = {m[1]: m[2:] for m in moves}
    assert sorted(last) == [0, 1]
    assert last[0][0] > moves[0][2]
    assert last[1][1] < 65535 * 900 // 1440


def test_nothing_moves_a_contact_after_its_touch_up_or_a_release() -> None:
    """A move waiting for its turn went out after the up, at the lifted finger's old place."""
    out = play("nothing-moves-after-a-touch-up")
    assert out["afterUp"] == 1
    assert out["afterRelease"] == 2


def test_a_waiting_move_keeps_the_gen_of_the_screen_it_was_made_on() -> None:
    """protocol.md 8.6: it took the gen of a SCREEN that arrived while it waited."""
    out = play("a-waiting-move-keeps-its-gen")
    assert out["gens"] == [7, 7, 8]


def test_the_dev_profile_still_refuses_an_answer_from_a_lan_address() -> None:
    """protocol.md 5.4 and 13: the dev profile skips the passkey check and nothing else."""
    out = play("lan-answer-in-the-dev-profile")
    assert out["dev"] is True
    assert out["refused"] == {
        "gate": True,
        "note": "The PC’s answer did not come from a tailnet address, so nothing was opened.",
        "state": "Not open",
        "sockets": 1,
    }


def test_a_tap_shows_here_before_the_picture_catches_up() -> None:
    """Over a 200 ms round trip the picture shows a tap late: the page shows it now.

    A tap with touch as a mouse moves the PC's cursor, drawn here, to the finger at once and
    rings where it landed.
    """
    out = play("a-tap-shows-at-once-and-nothing-typed-shows")
    # the cursor's hot spot (0, 1) sits on the finger
    assert out["tapped"] == {"cursor": "translate(500px,399px)", "ring": ["500px", "400px"]}
    assert out["later"] == {"cursor": "translate(500px,399px)", "ring": None}


def test_nothing_typed_is_ever_painted_on_the_page() -> None:
    """The page cannot know which PC field has focus, so it would show a ``sudo`` password.

    Characters typed with a keyboard and with the on-screen keyboard, on the desktop and on
    the lock screen, go to the PC and appear in no element's text and no canvas text draw.
    """
    out = play("a-tap-shows-at-once-and-nothing-typed-shows")
    assert out["typedFrames"] >= 14  # 6 keys down and up, and the two typed texts
    assert out["paintedOnDesktop"] == []
    assert out["paintedOnLock"] == []
    assert out["paintedLater"] == []
    assert out["echoElement"] is False


def test_a_paste_is_typed_once_and_the_box_closes_empty() -> None:
    """A Send that left the box open with its text looked like nothing happened: a second
    tap typed the text on the PC again."""
    out = play("a-paste-is-typed-and-the-box-closes")
    assert out["opened"] is True
    assert out["typedFrames"] == 1
    assert out["box"] == {"hidden": True, "text": ""}
    assert out["note"] == "Typed 6 characters on the PC."
    assert out["painted"] is False
