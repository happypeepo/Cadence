# Phone link protocol, v1

The phone is a microphone and remote for the Mac. All traffic stays on the local network.

## Pairing

The Mac shows a QR code that encodes:

```
cadence://pair?v=1&host=<ip>&port=<port>&token=<token>&fp=<sha256>&name=<mac name>
```

- `token`: 32 random bytes, base64url without padding. It's the shared secret: whoever has it can stream audio to the Mac. The Mac keeps it until the user resets pairing.
- `fp`: the SHA-256 of the Mac's self-signed TLS certificate (DER), as lowercase hex. The phone accepts only a certificate with this fingerprint, so no CA is involved and nothing can sit in the middle.
- The phone stores the whole pairing.

Shortcut: the QR code carries the Mac's IP address, so pairing breaks when the Mac's IP changes. The fix is Bonjour discovery (`_cadence._tcp`), with the fingerprint still pinned.

## Connection

`wss://<host>:<port>/v1`, a WebSocket over TLS, with the certificate pinned to `fp`.

Text frames carry JSON objects, each with a `type`. Binary frames carry audio.

| Direction | Message | Meaning |
|---|---|---|
| phone → Mac | `{"type":"hello","v":1,"token":"…","device":"Pixel 9"}` | Must be the first message. A wrong token closes the connection with code 4001 and a wrong `v` with 4002. |
| Mac → phone | `{"type":"welcome","name":"…","engine":"<engine id>","languages":["en",…]}` | Accepted. |
| phone → Mac | `{"type":"ptt_down","id":"<utterance id>","language":"en"\|null}` | Start of an utterance; audio follows. `null` lets the engine pick the language. |
| phone → Mac | binary | PCM, signed 16-bit little-endian, mono, 16 kHz. Any frame size; the app sends 20 ms frames (640 bytes). Ignored outside an utterance. |
| phone → Mac | `{"type":"ptt_up","id":"…"}` | End of the utterance. The Mac transcribes it. |
| Mac → phone | `{"type":"partial","id":"…","text":"…"}` | Sent while the user is still talking: the text of the segments finished so far. The Mac cuts the audio at pauses (at least 6 s apart) and transcribes each segment during speech. Each partial replaces the previous one. Older apps can ignore it. |
| Mac → phone | `{"type":"transcript","id":"…","text":"…","language":"en"\|null,"engine":"…","latency_s":0.21,"audio_s":3.2,"segments":2}` | Final result, all segments joined. `latency_s` is the Mac's ASR time for the last segment, the part left to do after release. |
| phone → Mac | `{"type":"command","name":"new_line"\|"delete_that"\|"undo"\|"send"}` | Remote button. |
| Mac → phone | `{"type":"ack","of":"command","name":"…"}` | Command received. |
| Mac → phone | `{"type":"error","id":"…"?,"message":"…"}` | A failure that doesn't end the connection. |

Rules:
- Only one utterance can be open at a time. A `ptt_down` while one is open discards the open one.
- The Mac caps an utterance at 60 s of audio and transcribes what it has once the cap is reached.
- A dropped connection discards any open utterance.
- Keepalive uses WebSocket ping and pong, every 10 s from the phone.
