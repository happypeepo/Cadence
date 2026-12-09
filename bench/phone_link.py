"""Release-to-text latency through the phone receiver, from a scripted client on the Mac.

Streams FLEURS clips as the app does (PCM16, 20 ms frames, real time), then times ptt_up -> transcript.
Run against a running receiver: uv run python -m cadence.phone.receiver --engine nano-q4
    uv run python bench/phone_link.py [--n 10] [--lang en]
Over the LAN IP the traffic stays on this Mac, so the Wi-Fi hop is not included.
"""

import argparse
import asyncio
import hashlib
import json
import ssl
import time

import numpy as np

from bench.common import load_fleurs
from cadence.phone.receiver import PROTOCOL_V, SR, STATE_DIR, ensure_state, lan_ip

FRAME = SR // 50  # 20 ms


async def run(host, port, clips):
    from websockets.asyncio.client import connect

    _, _, token, fp = ensure_state(STATE_DIR)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname, ctx.verify_mode = False, ssl.CERT_NONE  # pinned by fingerprint below, as the app does
    rows = []
    async with connect(f"wss://{host}:{port}/v1", ssl=ctx, max_size=2**20) as ws:
        der = ws.transport.get_extra_info("ssl_object").getpeercert(binary_form=True)
        assert hashlib.sha256(der).hexdigest() == fp, "receiver certificate does not match the pairing fingerprint"
        await ws.send(json.dumps({"type": "hello", "v": PROTOCOL_V, "token": token, "device": "bench"}))
        assert json.loads(await ws.recv())["type"] == "welcome"
        for i, c in enumerate(clips):
            uid = f"bench-{i}"
            pcm = (np.clip(c["audio"], -1, 1) * 32767).astype("<i2").tobytes()
            await ws.send(json.dumps({"type": "ptt_down", "id": uid, "language": "en"}))
            t0 = time.monotonic()
            for k, off in enumerate(range(0, len(pcm), FRAME * 2)):
                await asyncio.sleep(max(0.0, t0 + k * 0.02 - time.monotonic()))
                await ws.send(pcm[off:off + FRAME * 2])
            released = time.monotonic()
            await ws.send(json.dumps({"type": "ptt_up", "id": uid}))
            m = json.loads(await ws.recv())
            total = (time.monotonic() - released) * 1000
            rows.append({"id": c["id"], "audio_s": m.get("audio_s"), "release_to_text_ms": round(total, 1),
                         "mac_engine_ms": round(m.get("latency_s", 0) * 1000, 1),
                         "overhead_ms": round(total - m.get("latency_s", 0) * 1000, 1)})
            print(json.dumps(rows[-1]), flush=True)
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default=lan_ip())
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--lang", default="en")
    ap.add_argument("--n", type=int, default=10)
    a = ap.parse_args()
    rows = asyncio.run(run(a.host, a.port, load_fleurs(a.lang, a.n)))
    for k in ("release_to_text_ms", "mac_engine_ms", "overhead_ms"):
        v = np.array([r[k] for r in rows])
        print(f"{k}: p50 {np.median(v):.1f}  p95 {np.percentile(v, 95):.1f}  max {v.max():.1f}")


if __name__ == "__main__":
    main()
