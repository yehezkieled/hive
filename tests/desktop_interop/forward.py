"""A plain TCP forward, so the browser's origin is ``https://localhost``: a passkey needs a
host name for its RP ID, and the browser and the agent are in different namespaces.

usage: forward.py <listen host:port> <to host:port>
"""

import asyncio
import sys


async def main(listen: str, to: str) -> None:
    lh, lp = listen.rsplit(":", 1)
    th, tp = to.rsplit(":", 1)

    async def pipe(r: asyncio.StreamReader, w: asyncio.StreamWriter) -> None:
        try:
            while data := await r.read(65536):
                w.write(data)
                await w.drain()
        finally:
            w.close()

    async def serve(r: asyncio.StreamReader, w: asyncio.StreamWriter) -> None:
        try:
            ur, uw = await asyncio.open_connection(th, int(tp))
        except OSError:
            w.close()
            return
        await asyncio.gather(pipe(r, uw), pipe(ur, w), return_exceptions=True)

    async with await asyncio.start_server(serve, lh, int(lp)) as server:
        await server.serve_forever()


asyncio.run(main(sys.argv[1], sys.argv[2]))
