"""Mac side of the phone link (docs/phone-protocol.md). A development receiver until the app exists.

uv run python -m cadence.phone.receiver [--engine nano-q4] [--port 8765]
Without --engine, transcripts are a stub that reports the audio length.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import hmac
import json
import secrets
import signal
import socket
import ssl
import subprocess
import time
from pathlib import Path
from urllib.parse import urlencode

import numpy as np

from cadence.phone.segment import Segmenter

PROTOCOL_V = 1
SR = 16000
MAX_UTTERANCE_S = 60
STATE_DIR = Path.home() / ".cadence" / "phone"


# -- pairing state: TLS cert + token, created once --

def ensure_state(state_dir: Path = STATE_DIR) -> tuple[Path, Path, str, str]:
    """(cert, key, token, fingerprint). Generates a self-signed cert and a token on first use."""
    state_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    cert, key, tok = state_dir / "cert.pem", state_dir / "key.pem", state_dir / "token"
    if not (cert.exists() and key.exists()):
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(key),
                        "-out", str(cert), "-days", "3650", "-subj", "/CN=cadence"],
                       check=True, capture_output=True)
        key.chmod(0o600)
    if not tok.exists():
        tok.write_text(base64.urlsafe_b64encode(secrets.token_bytes(32)).rstrip(b"=").decode())
        tok.chmod(0o600)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text())
    return cert, key, tok.read_text().strip(), hashlib.sha256(der).hexdigest()


def pairing_uri(host: str, port: int, token: str, fp: str, name: str) -> str:
    return "cadence://pair?" + urlencode({"v": PROTOCOL_V, "host": host, "port": port, "token": token, "fp": fp, "name": name})


def lan_ip() -> str:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("10.255.255.255", 1))  # no packet is sent; picks the outbound interface
        return s.getsockname()[0]
    except OSError:
        return "127.0.0.1"
    finally:
        s.close()


# -- transcription backends: (audio float32 16k, language) -> transcript dict --

def stub_transcriber(audio: np.ndarray, language: str | None) -> dict:
    return {"text": f"[stub] {len(audio) / SR:.2f}s of audio", "language": language, "engine": "stub", "latency_s": 0.0}


def engine_transcriber(engine_id: str, manifest: str):
    from cadence.host.manager import EngineManager

    mgr = EngineManager(manifest=manifest)
    mgr.start(engine_id)

    def run(audio, language):
        t = mgr.transcribe(audio, language)
        return {"text": t.text, "language": t.language, "engine": t.engine_id, "latency_s": t.latency_s}

    return run, mgr


# -- server --

class _Utterance:
    """One push-to-talk utterance: its audio, the cuts found so far, and the segment transcriptions."""

    def __init__(self, uid, language):
        self.uid, self.language = uid, language
        self.pcm = bytearray()
        self.fed = 0                  # samples already given to the segmenter
        self.segmenter = Segmenter()
        self.bounds = [0]             # segment starts; the last one starts the tail transcribed at release
        self.texts: list[str | None] = []
        self.tasks: list[asyncio.Task] = []
        self.arrivals = [time.monotonic()]

    def joined(self, texts) -> str:
        # shortcut: auto-detected CJK speech (language None) gets spaces between segments; pass the language to avoid it
        return ("" if self.language in ("ja", "zh") else " ").join(t for t in texts if t)


class Receiver:
    def __init__(self, token: str, name: str, transcribe=stub_transcriber, engine="stub", languages=(), segment=True):
        self.token, self.name, self.transcribe = token, name, transcribe
        self.engine, self.languages = engine, list(languages)
        self.segment = segment  # transcribe at pauses while the user talks (cadence/phone/segment.py)
        self.commands: list[str] = []  # received remote commands (no Mac actions yet)
        self._engine = asyncio.Lock()  # one transcription at a time; FIFO, so segments finish in order

    async def _transcribe(self, audio, language) -> dict:
        async with self._engine:
            return await asyncio.to_thread(self.transcribe, audio, language)

    async def _segment(self, ws, u: _Utterance, i: int, audio):
        u.texts[i] = (await self._transcribe(audio, u.language))["text"]
        done = u.texts[: u.texts.index(None)] if None in u.texts else u.texts
        await ws.send(json.dumps({"type": "partial", "id": u.uid, "text": u.joined(done)}))

    def _feed(self, ws, u: _Utterance, msg: bytes):
        u.pcm += msg
        u.arrivals.append(time.monotonic())
        if not self.segment:
            return
        end = len(u.pcm) // 2
        new = np.frombuffer(bytes(u.pcm[u.fed * 2: end * 2]), dtype="<i2").astype(np.float32) / 32768.0
        u.fed = end
        for cut in u.segmenter.push(new):
            audio = np.frombuffer(bytes(u.pcm[u.bounds[-1] * 2: cut * 2]), dtype="<i2").astype(np.float32) / 32768.0
            u.bounds.append(cut)
            u.texts.append(None)
            u.tasks.append(asyncio.create_task(self._segment(ws, u, len(u.texts) - 1, audio)))

    async def _finish(self, ws, u: _Utterance):
        up_at = time.monotonic()
        audio = np.frombuffer(bytes(u.pcm[: len(u.pcm) // 2 * 2]), dtype="<i2").astype(np.float32) / 32768.0
        try:
            await asyncio.gather(*u.tasks)
            r = await self._transcribe(audio[u.bounds[-1]:], u.language)
            text = u.joined([*u.texts, r["text"]])
            # latency_s is the last segment's ASR time: what was left to do after release
            await ws.send(json.dumps({"type": "transcript", "id": u.uid, **r, "text": text,
                                      "audio_s": len(audio) / SR, "segments": len(u.bounds)}))
        except Exception as e:
            for t in u.tasks:
                t.cancel()
            await ws.send(json.dumps({"type": "error", "id": u.uid, "message": f"{type(e).__name__}: {e}"}))
        metric = utterance_metric(u.uid, len(audio) / SR, u.arrivals, up_at, time.monotonic())
        print("phone_metric " + json.dumps({**metric, "segments": len(u.bounds)}), flush=True)

    async def handle(self, ws):
        try:
            hello = json.loads(await asyncio.wait_for(ws.recv(), timeout=10))
        except Exception:
            await ws.close(4000, "expected hello")
            return
        if hello.get("type") != "hello" or not hmac.compare_digest(str(hello.get("token", "")), self.token):
            await ws.close(4001, "bad token")
            return
        if hello.get("v") != PROTOCOL_V:
            await ws.close(4002, f"unsupported version, server speaks {PROTOCOL_V}")
            return
        await ws.send(json.dumps({"type": "welcome", "name": self.name, "engine": self.engine, "languages": self.languages}))

        u: _Utterance | None = None
        async for msg in ws:
            if isinstance(msg, bytes):
                if u is not None and len(u.pcm) < MAX_UTTERANCE_S * SR * 2:
                    self._feed(ws, u, msg)
                continue
            try:
                m = json.loads(msg)
            except json.JSONDecodeError:
                await ws.send(json.dumps({"type": "error", "message": "invalid JSON"}))
                continue
            t = m.get("type")
            if t == "ptt_down":
                u = _Utterance(m.get("id"), m.get("language"))
            elif t == "ptt_up" and u is not None and m.get("id") == u.uid:
                done, u = u, None
                await self._finish(ws, done)
            elif t == "command":
                self.commands.append(m.get("name"))
                await ws.send(json.dumps({"type": "ack", "of": "command", "name": m.get("name")}))
            else:
                await ws.send(json.dumps({"type": "error", "message": f"unexpected {t!r}"}))


def utterance_metric(uid: str, audio_s: float, arrivals: list[float], up_at: float, sent_at: float) -> dict:
    """Timing of one utterance as the Mac saw it. arrivals[0] is ptt_down, the rest are audio frames."""
    gaps = np.diff(arrivals[1:]) * 1000 if len(arrivals) > 2 else np.zeros(1)
    return {
        "id": uid, "audio_s": round(audio_s, 3), "frames": len(arrivals) - 1,
        "down_to_up_s": round(up_at - arrivals[0], 3),  # Mac-side view of how long the button was held
        "max_gap_ms": round(float(gaps.max()), 1), "p95_gap_ms": round(float(np.percentile(gaps, 95)), 1),
        "last_frame_to_up_ms": round((up_at - arrivals[-1]) * 1000, 1),
        "up_to_sent_ms": round((sent_at - up_at) * 1000, 1),  # transcription plus framing on the Mac
    }


def tls_context(cert: Path, key: Path) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.load_cert_chain(cert, key)
    return ctx


async def serve(receiver: Receiver, host: str, port: int, ctx: ssl.SSLContext):
    from websockets.asyncio.server import serve as ws_serve

    async def route(ws):
        if ws.request.path != "/v1":
            await ws.close(4004, "unknown path")
            return
        await receiver.handle(ws)

    return await ws_serve(route, host, port, ssl=ctx, max_size=2**20, ping_interval=None)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--engine", help="engine id from models.toml; omit for the stub")
    ap.add_argument("--manifest", default="models.toml")
    ap.add_argument("--state-dir", type=Path, default=STATE_DIR)
    ap.add_argument("--whole", action="store_true", help="transcribe only at release, not at pauses while talking")
    a = ap.parse_args()

    cert, key, token, fp = ensure_state(a.state_dir)
    name = socket.gethostname().removesuffix(".local")
    mgr = None
    if a.engine:
        transcribe, mgr = engine_transcriber(a.engine, a.manifest)
        receiver = Receiver(token, name, transcribe, a.engine, segment=not a.whole)
    else:
        receiver = Receiver(token, name)

    uri = pairing_uri(lan_ip(), a.port, token, fp, name)
    import qrcode
    qr = qrcode.QRCode(border=1)
    qr.add_data(uri)
    qr.print_ascii(invert=True)
    print(f"\nScan with the Cadence phone app, or paste:\n{uri}\n\nListening on wss://0.0.0.0:{a.port}/v1 (engine: {receiver.engine})", flush=True)

    async def run():
        server = await serve(receiver, "0.0.0.0", a.port, tls_context(cert, key))
        await server.serve_forever()

    # SIGTERM (kill, pkill) must also run the finally below, or the engine host outlives the receiver.
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt))
    try:
        asyncio.run(run())
    except KeyboardInterrupt:
        pass
    finally:
        if mgr:
            mgr.close()


if __name__ == "__main__":
    main()
