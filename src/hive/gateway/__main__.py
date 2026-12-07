"""``python -m hive.gateway`` — serve on loopback only."""

from __future__ import annotations

import logging

import uvicorn

from hive.gateway.app import create_app
from hive.gateway.settings import GatewaySettings


def main() -> None:
    # One audit line per write action, to stderr (the journal under systemd).
    handler = logging.StreamHandler()
    handler.setFormatter(logging.Formatter("%(asctime)s %(message)s"))
    audit = logging.getLogger("hive.gateway.audit")
    audit.addHandler(handler)
    audit.setLevel(logging.INFO)
    settings = GatewaySettings.from_env()
    try:
        settings.check()
    except ValueError as exc:
        raise SystemExit(f"hive-gateway: {exc}") from None
    # Hard-coded loopback bind: never 0.0.0.0, never configurable.
    uvicorn.run(
        create_app(settings),
        host="127.0.0.1",
        port=settings.port,
        proxy_headers=False,
        # The Terminal and Desktop websockets carry small messages (the largest is 32 KiB).
        ws_max_size=64 * 1024,
        timeout_graceful_shutdown=3,
    )


if __name__ == "__main__":
    main()
