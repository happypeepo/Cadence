import asyncio
import hashlib
import json
import ssl

import numpy as np
import pytest

from cadence.phone.receiver import Receiver, ensure_state, pairing_uri, serve, tls_context


@pytest.fixture(scope="module")
def state(tmp_path_factory):
    return ensure_state(tmp_path_factory.mktemp("phone"))


def run(state, client, receiver=None):
    """Start a receiver on a free port, run `client(url, ctx, receiver)` against it."""
    cert, key, token, fp = state
    receiver = receiver or Receiver(token, "test-mac")

    async def main():
        server = await serve(receiver, "127.0.0.1", 0, tls_context(cert, key))
        port = server.sockets[0].getsockname()[1]
        try:
            # The phone pins the fingerprint instead of trusting a CA; do the same here.
            ctx = ssl.create_default_context()
            ctx.check_hostname, ctx.verify_mode = False, ssl.CERT_NONE
            return await client(f"wss://127.0.0.1:{port}/v1", ctx, receiver)
        finally:
            server.close()
            await server.wait_closed()

    return asyncio.run(main())


async def connect(url, ctx, fp):
    from websockets.asyncio.client import connect as ws_connect
    ws = await ws_connect(url, ssl=ctx)
    der = ws.transport.get_extra_info("ssl_object").getpeercert(binary_form=True)
    assert hashlib.sha256(der).hexdigest() == fp
    return ws


def test_state_is_stable_and_uri_round_trips(state, tmp_path):
    cert, key, token, fp = state
    assert ensure_state(cert.parent) == state  # second call reuses cert and token
    assert len(fp) == 64 and len(token) >= 43
    uri = pairing_uri("192.168.1.8", 8765, token, fp, "My Mac")
    assert uri.startswith("cadence://pair?v=1&host=192.168.1.8&port=8765&") and "name=My+Mac" in uri


def test_bad_token_and_version_are_rejected(state):
    from websockets.exceptions import ConnectionClosed
    _, _, token, fp = state

    async def client(url, ctx, _):
        codes = []
        for hello in ({"type": "hello", "v": 1, "token": "wrong"}, {"type": "hello", "v": 99, "token": token}):
            ws = await connect(url, ctx, fp)
            await ws.send(json.dumps(hello))
            with pytest.raises(ConnectionClosed):
                await ws.recv()
            codes.append(ws.close_code)
        return codes

    assert run(state, client) == [4001, 4002]


def test_utterance_round_trip_and_command(state):
    _, _, token, fp = state
    pcm = (np.sin(np.arange(16000) / 10) * 8000).astype("<i2").tobytes()  # 1.0 s

    async def client(url, ctx, receiver):
        ws = await connect(url, ctx, fp)
        await ws.send(json.dumps({"type": "hello", "v": 1, "token": token, "device": "test"}))
        welcome = json.loads(await ws.recv())
        await ws.send(b"\x00\x00" * 100)  # outside an utterance: ignored
        await ws.send(json.dumps({"type": "ptt_down", "id": "u1", "language": "en"}))
        for i in range(0, len(pcm), 640):
            await ws.send(pcm[i:i + 640])
        await ws.send(json.dumps({"type": "ptt_up", "id": "u1"}))
        transcript = json.loads(await ws.recv())
        await ws.send(json.dumps({"type": "command", "name": "new_line"}))
        ack = json.loads(await ws.recv())
        await ws.close()
        return welcome, transcript, ack, receiver.commands

    welcome, t, ack, commands = run(state, client)
    assert welcome["type"] == "welcome" and welcome["engine"] == "stub"
    assert t["type"] == "transcript" and t["id"] == "u1" and t["audio_s"] == 1.0 and t["language"] == "en"
    assert ack == {"type": "ack", "of": "command", "name": "new_line"} and commands == ["new_line"]


def test_transcriber_failure_is_an_error_message_not_a_disconnect(state):
    cert, key, token, fp = state

    def boom(audio, language):
        raise RuntimeError("engine down")

    async def client(url, ctx, _):
        ws = await connect(url, ctx, fp)
        await ws.send(json.dumps({"type": "hello", "v": 1, "token": token}))
        await ws.recv()
        await ws.send(json.dumps({"type": "ptt_down", "id": "u2", "language": None}))
        await ws.send(json.dumps({"type": "ptt_up", "id": "u2"}))
        err = json.loads(await ws.recv())
        await ws.send(json.dumps({"type": "command", "name": "undo"}))
        still_open = json.loads(await ws.recv())["type"]
        await ws.close()
        return err, still_open

    err, still_open = run(state, client, Receiver(token, "m", boom))
    assert err["type"] == "error" and err["id"] == "u2" and "engine down" in err["message"]
    assert still_open == "ack"


def test_utterance_metric_reports_frame_gaps():
    from cadence.phone.receiver import utterance_metric

    m = utterance_metric("u1", 0.06, [0.0, 0.10, 0.12, 0.17], 0.20, 0.35)
    assert m["frames"] == 3 and m["down_to_up_s"] == 0.2
    assert m["max_gap_ms"] == 50.0 and m["last_frame_to_up_ms"] == 30.0 and m["up_to_sent_ms"] == 150.0
    assert utterance_metric("u2", 0.0, [0.0], 0.1, 0.1)["frames"] == 0  # no audio


def test_segments_are_transcribed_while_talking(state):
    """A pause after 6 s of speech is transcribed before release; the final text joins it with the tail."""
    _, _, token, fp = state
    t = np.arange(int(7 * 16000)) / 16000
    loud = (np.sin(2 * np.pi * 220 * t) * 9000).astype("<i2")
    audio = np.concatenate([loud, np.zeros(16000, "<i2"), loud[: 3 * 16000]])
    calls = []

    def fake(a, language):
        calls.append(len(a))
        return {"text": f"seg{len(calls)}", "language": language, "engine": "fake", "latency_s": 0.0}

    async def client(url, ctx, receiver):
        ws = await connect(url, ctx, fp)
        await ws.send(json.dumps({"type": "hello", "v": 1, "token": token, "device": "test"}))
        await ws.recv()
        await ws.send(json.dumps({"type": "ptt_down", "id": "u1", "language": "en"}))
        pcm = audio.tobytes()
        for i in range(0, len(pcm), 640):
            await ws.send(pcm[i:i + 640])
        partial = json.loads(await ws.recv())  # arrives before release
        await ws.send(json.dumps({"type": "ptt_up", "id": "u1"}))
        return partial, json.loads(await ws.recv())

    partial, final = run(state, client, Receiver(token, "test-mac", fake))
    assert partial == {"type": "partial", "id": "u1", "text": "seg1"}
    assert final["type"] == "transcript" and final["text"] == "seg1 seg2" and final["segments"] == 2
    assert sum(calls) == len(audio) and 7 * 16000 <= calls[0] <= 8 * 16000  # cut inside the pause, nothing lost
