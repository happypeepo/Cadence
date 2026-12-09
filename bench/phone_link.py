"""Release-to-text latency through the phone receiver, from a scripted client on the Mac.

Streams FLEURS clips as the app does (PCM16, 20 ms frames, real time), then times ptt_up -> transcript.
Run against a running receiver: uv run python -m cadence.phone.receiver --engine nano-q4
    uv run python -m bench.phone_link [--n 10] [--lang en] [--ports 8765,8766]
Two receivers (one with --whole) on two ports compare transcribing at pauses with transcribing at release.
Over the LAN IP the traffic stays on this Mac, so the Wi-Fi hop is not included.
"""

import argparse
import asyncio
import hashlib
import json
import ssl
import time

import numpy as np

from bench.common import errors, load_fleurs
from cadence.phone.receiver import PROTOCOL_V, SR, STATE_DIR, ensure_state, lan_ip

FRAME = SR // 50  # 20 ms


async def run(host, ports, clips, lang):
    """One connection per port; clips alternate between them in turn, so thermal state hits all alike."""
    from websockets.asyncio.client import connect

    _, _, token, fp = ensure_state(STATE_DIR)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname, ctx.verify_mode = False, ssl.CERT_NONE  # pinned by fingerprint below, as the app does
    conns = {}
    for port in ports:
        ws = await connect(f"wss://{host}:{port}/v1", ssl=ctx, max_size=2**20)
        der = ws.transport.get_extra_info("ssl_object").getpeercert(binary_form=True)
        assert hashlib.sha256(der).hexdigest() == fp, "receiver certificate does not match the pairing fingerprint"
        await ws.send(json.dumps({"type": "hello", "v": PROTOCOL_V, "token": token, "device": "bench"}))
        assert json.loads(await ws.recv())["type"] == "welcome"
        conns[port] = ws
    rows = []
    try:
        for i, c in enumerate(clips):
            for port in ports if i % 2 == 0 else ports[::-1]:
                ws, uid = conns[port], f"bench-{port}-{i}"
                pcm = (np.clip(c["audio"], -1, 1) * 32767).astype("<i2").tobytes()
                await ws.send(json.dumps({"type": "ptt_down", "id": uid, "language": lang}))
                t0 = time.monotonic()
                for k, off in enumerate(range(0, len(pcm), FRAME * 2)):
                    await asyncio.sleep(max(0.0, t0 + k * 0.02 - time.monotonic()))
                    await ws.send(pcm[off:off + FRAME * 2])
                released = time.monotonic()
                await ws.send(json.dumps({"type": "ptt_up", "id": uid}))
                while (m := json.loads(await ws.recv()))["type"] == "partial":
                    pass  # live text sent during speech; partials after release don't count as the result
                total = (time.monotonic() - released) * 1000
                e, n = errors(c["ref"], m.get("text", ""), lang)
                rows.append({"port": port, "id": c["id"], "audio_s": m.get("audio_s"), "segments": m.get("segments", 1),
                             "release_to_text_ms": round(total, 1), "mac_engine_ms": round(m.get("latency_s", 0) * 1000, 1),
                             "err": e, "words": n})
                print(json.dumps(rows[-1]), flush=True)
    finally:
        for ws in conns.values():
            await ws.close()
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default=lan_ip())
    ap.add_argument("--ports", default="8765", help="comma-separated; clips alternate between receivers")
    ap.add_argument("--lang", default="en")
    ap.add_argument("--n", type=int, default=10)
    a = ap.parse_args()
    ports = [int(p) for p in a.ports.split(",")]
    rows = asyncio.run(run(a.host, ports, load_fleurs(a.lang, a.n), a.lang))
    for port in ports:
        r = [x for x in rows if x["port"] == port]
        v = np.array([x["release_to_text_ms"] for x in r])
        print(f"port {port}: release-to-text p50 {np.median(v):.0f}  p90 {np.percentile(v, 90):.0f}  max {v.max():.0f} ms; "
              f"segments/clip {np.mean([x['segments'] for x in r]):.1f}; "
              f"error {100 * sum(x['err'] for x in r) / sum(x['words'] for x in r):.2f}")


if __name__ == "__main__":
    main()
