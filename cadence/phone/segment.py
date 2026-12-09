"""Pause detection for transcribing while the user talks: cut the audio at pauses, so that at release only
the last segment is left to transcribe. Causal: a cut depends only on audio up to it, so a receiver can run
it on the audio received so far.
"""

import numpy as np

SR = 16000
FRAME = SR // 50          # 20 ms
MIN_PAUSE_FRAMES = 15     # 300 ms of quiet
MIN_SEGMENT = 2 * SR      # shorter segments lose too much context
QUIET = 0.15              # a frame is quiet below this fraction of the loud (p90) frame level so far


def frame_rms(audio: np.ndarray) -> np.ndarray:
    n = len(audio) // FRAME
    return np.sqrt(np.mean(audio[: n * FRAME].reshape(n, FRAME).astype(np.float64) ** 2, axis=1))


def next_cut(audio: np.ndarray, start: int) -> int | None:
    """Sample index of the first cut after `start`: the middle of a 300 ms quiet run, at least 2 s after
    `start`. None if there is none yet."""
    rms = frame_rms(audio)
    first = (start + MIN_SEGMENT) // FRAME
    run = 0
    for f in range(start // FRAME, len(rms)):
        loud = np.percentile(rms[: f + 1], 90)
        run = run + 1 if rms[f] < QUIET * loud else 0
        if run == MIN_PAUSE_FRAMES and f - MIN_PAUSE_FRAMES // 2 >= first:
            return (f - MIN_PAUSE_FRAMES // 2) * FRAME
    return None


def split_points(audio: np.ndarray) -> list[int]:
    """All cuts in a finished recording, as `next_cut` would find them while it streamed in."""
    cuts, start = [], 0
    while (c := next_cut(audio, start)) is not None:
        cuts.append(c)
        start = c
    return cuts
