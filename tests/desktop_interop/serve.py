"""Stands in for ``tailscale serve``: HTTPS on the PC's tailnet address, adding the owner's
login header to every request (HTTP and websockets) on its way to the desk on loopback.

usage: serve.py <listen-host> <listen-port> <desk host:port> <login> <cert.pem> <key.pem>
"""

import asyncio
import ssl
import sys

import aiohttp
from aiohttp import web

HOST, PORT, UP, LOGIN, CERT, KEY = sys.argv[1:7]
HOP = {
    "connection",
    "keep-alive",
    "transfer-encoding",
    "upgrade",
    "content-length",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-extensions",
    "host",
}


async def pipe(a, b) -> None:
    async for m in a:
        if m.type == aiohttp.WSMsgType.TEXT:
            await b.send_str(m.data)
        elif m.type == aiohttp.WSMsgType.BINARY:
            await b.send_bytes(m.data)
        elif m.type == aiohttp.WSMsgType.CLOSE:
            break
    await b.close(code=a.close_code or 1000)


async def handle(req: web.Request) -> web.StreamResponse:
    headers = {k: v for k, v in req.headers.items() if k.lower() not in HOP}
    headers["Tailscale-User-Login"] = LOGIN
    headers["Host"] = req.host
    async with aiohttp.ClientSession(auto_decompress=False) as sess:
        if req.headers.get("upgrade", "").lower() == "websocket":
            try:
                up = await sess.ws_connect(
                    f"http://{UP}{req.path_qs}",
                    headers=headers,
                    autoclose=False,
                    autoping=False,
                    max_msg_size=0,
                )
            except aiohttp.WSServerHandshakeError as e:
                return web.Response(status=e.status or 403)
            down = web.WebSocketResponse(autoclose=False, autoping=False, max_msg_size=0)
            await down.prepare(req)
            await asyncio.gather(pipe(up, down), pipe(down, up), return_exceptions=True)
            return down
        body = await req.read()
        async with sess.request(
            req.method,
            f"http://{UP}{req.path_qs}",
            headers=headers,
            data=body,
            allow_redirects=False,
        ) as r:
            out = web.Response(status=r.status, body=await r.read())
            for k, v in r.headers.items():
                if k.lower() not in HOP and k.lower() != "content-encoding":
                    out.headers.add(k, v)
            return out


tls = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
tls.load_cert_chain(CERT, KEY)
app = web.Application(client_max_size=1 << 20)
app.router.add_route("*", "/{tail:.*}", handle)
web.run_app(app, host=HOST, port=int(PORT), print=None, ssl_context=tls)
