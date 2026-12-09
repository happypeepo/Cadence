"""Pause detection for transcribing while the user talks: cut the audio at pauses, so that at release only
the last segment is left to transcribe. Causal and incremental: feed audio as it arrives.

Settings chosen 2026-12-10 from bench/segmented.py (docs/plan.md): 6 s minimum, 500 ms pause. Shorter
segments cut the wait after release about as much but lose more accuracy.
"""

import numpy as np

SR = 16000
FRAME = SR // 50          # 20 ms
MIN_PAUSE_FRAMES = 25     # 500 ms of quiet
MIN_SEGMENT = 6 * SR      # shorter segments lose too much context
QUIET = 0.15              # a frame is quiet below this fraction of the loud (p90) frame level so far


class Segmenter:
    """Feed audio with `push`; it returns the sample indices of new cuts. A cut is the middle of a quiet run
    of MIN_PAUSE_FRAMES, at least MIN_SEGMENT after the previous cut."""

    def __init__(self):
        self._rms: list[float] = []
        self._pending = np.zeros(0, np.float32)
        self._run = 0
        self.last_cut = 0

    def push(self, audio: np.ndarray) -> list[int]:
        self._pending = np.concatenate([self._pending, audio.astype(np.float32, copy=False)])
        n = len(self._pending) // FRAME
        frames, self._pending = self._pending[: n * FRAME].reshape(n, FRAME), self._pending[n * FRAME:]
        cuts = []
        for fr in frames:
            self._rms.append(float(np.sqrt(np.mean(fr.astype(np.float64) ** 2))))
            # shortcut: p90 over all history is O(frames) per frame; fine for a 60 s cap, use a sliding window if that grows
            loud = np.percentile(self._rms, 90)
            self._run = self._run + 1 if self._rms[-1] < QUIET * loud else 0
            cut = (len(self._rms) - 1 - MIN_PAUSE_FRAMES // 2) * FRAME
            if self._run == MIN_PAUSE_FRAMES and cut - self.last_cut >= MIN_SEGMENT:
                cuts.append(cut)
                self.last_cut = cut
        return cuts


def split_points(audio: np.ndarray) -> list[int]:
    """All cuts in a finished recording, as they would be found while it streamed in."""
    return Segmenter().push(audio)
