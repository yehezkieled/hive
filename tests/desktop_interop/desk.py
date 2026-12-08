"""A throwaway desk for the interop run: its own port, its own data, no live loops."""

import dataclasses
import logging
import sys

import uvicorn

from hive.gateway.app import create_app
from hive.gateway.settings import GatewaySettings

handler = logging.StreamHandler(sys.stderr)
handler.setFormatter(logging.Formatter("%(asctime)s %(message)s"))
audit = logging.getLogger("hive.gateway.audit")
audit.addHandler(handler)
audit.setLevel(logging.INFO)
settings = dataclasses.replace(GatewaySettings.from_env(), live=False)
settings.check()
uvicorn.run(
    create_app(settings),
    host="127.0.0.1",
    port=settings.port,
    ws_max_size=64 * 1024,
    proxy_headers=False,
    timeout_graceful_shutdown=2,
)
