"""Engine host: one engine in one process, served over a Unix socket, one request at a time.

python -m cadence.host.server --socket PATH --engine-id ID [--factory module:function] [--manifest models.toml]
"""

from __future__ import annotations

import argparse
import importlib
import os
import socket
import sys
import threading
import time

import numpy as np

from cadence.host.protocol import hints_from_dict, info_to_dict, recv_msg, send_msg, transcript_to_dict


def _handle(engine, header: dict, payload: bytearray) -> dict:
    op = header.get("op")
    if op == "info":
        return {"info": info_to_dict(engine.info)}
    if op == "transcribe":
        audio = np.frombuffer(payload, dtype="<f4")
        t = engine.transcribe(audio, language=header["language"], hints=hints_from_dict(header.get("hints")))
        return {"transcript": transcript_to_dict(t)}
    raise ValueError(f"unknown op {op!r}")


def _exit_with_parent() -> None:
    """Exit when the parent dies without shutting us down (crash, SIGKILL): we get reparented."""
    parent = os.getppid()

    def watch():
        while True:
            time.sleep(1)
            if os.getppid() != parent:
                os._exit(0)

    threading.Thread(target=watch, daemon=True).start()


def serve(engine, srv: socket.socket) -> None:
    while True:
        conn, _ = srv.accept()
        with conn:
            while True:
                try:
                    header, payload = recv_msg(conn)
                except (ConnectionError, OSError):
                    break  # client went away; wait for the next one
                if header.get("op") == "shutdown":
                    send_msg(conn, {"ok": True})
                    return
                try:
                    reply = {"ok": True, **_handle(engine, header, payload)}
                except Exception as e:  # engine errors are responses, not crashes
                    reply = {"ok": False, "error": {"type": type(e).__name__, "message": str(e)}}
                try:
                    send_msg(conn, reply)
                except OSError:
                    break


def main() -> None:
    p = argparse.ArgumentParser()
    p.add_argument("--socket", required=True)
    p.add_argument("--engine-id", required=True)
    p.add_argument("--factory", default="cadence.asr.registry:build_engine")
    p.add_argument("--manifest", default="models.toml")
    a = p.parse_args()

    # stdout is a pipe the parent stops reading after READY: send all engine output (Python and C) to stderr
    # so a chatty model can't fill the pipe and block the host.
    ready = os.fdopen(os.dup(1), "w")
    os.dup2(2, 1)

    module, _, func = a.factory.partition(":")
    engine = getattr(importlib.import_module(module), func)(a.engine_id, a.manifest)
    _exit_with_parent()
    engine.load()  # a failure here exits non-zero with a traceback on stderr, before READY

    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    ready.write("READY\n")
    ready.close()
    try:
        serve(engine, srv)
    finally:
        srv.close()
        if os.path.exists(a.socket):
            os.unlink(a.socket)
        engine.unload()


if __name__ == "__main__":
    main()
