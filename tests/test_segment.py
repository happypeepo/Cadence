import numpy as np

from cadence.phone.segment import FRAME, SR, Segmenter, split_points


def tone(s):
    t = np.arange(int(s * SR)) / SR
    return (0.3 * np.sin(2 * np.pi * 220 * t)).astype(np.float32)


def quiet(s):
    return np.random.default_rng(0).normal(0, 0.003, int(s * SR)).astype(np.float32)


def test_cuts_in_the_middle_of_a_pause():
    audio = np.concatenate([tone(7), quiet(1), tone(3)])
    (cut,) = split_points(audio)
    assert 7.0 * SR <= cut <= 8.0 * SR and cut % FRAME == 0


def test_no_cut_before_six_seconds_or_in_short_pauses():
    assert split_points(np.concatenate([tone(4), quiet(1), tone(3)])) == []  # first segment too short
    assert split_points(np.concatenate([tone(7), quiet(0.3), tone(3)])) == []  # pause too short


def test_streaming_in_odd_chunks_finds_the_same_cuts():
    audio = np.concatenate([tone(7), quiet(1), tone(7), quiet(1), tone(2)])
    s, cuts = Segmenter(), []
    for i in range(0, len(audio), 333):  # not a multiple of the frame size
        cuts += s.push(audio[i:i + 333])
    assert cuts == split_points(audio) and len(cuts) == 2
