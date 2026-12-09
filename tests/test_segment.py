import numpy as np

from cadence.phone.segment import FRAME, SR, next_cut, split_points


def tone(s):
    t = np.arange(int(s * SR)) / SR
    return (0.3 * np.sin(2 * np.pi * 220 * t)).astype(np.float32)


def quiet(s):
    return np.random.default_rng(0).normal(0, 0.003, int(s * SR)).astype(np.float32)


def test_cuts_in_the_middle_of_a_pause():
    audio = np.concatenate([tone(3), quiet(0.5), tone(3)])
    (cut,) = split_points(audio)
    assert 3.0 * SR <= cut <= 3.5 * SR


def test_no_cut_before_two_seconds_or_in_short_pauses():
    assert split_points(np.concatenate([tone(1), quiet(0.5), tone(3)])) == []  # first segment too short
    assert split_points(np.concatenate([tone(3), quiet(0.2), tone(3)])) == []  # pause too short


def test_causal_cut_does_not_depend_on_later_audio():
    head = np.concatenate([tone(3), quiet(0.5)])
    assert next_cut(head, 0) == next_cut(np.concatenate([head, tone(5)]), 0)
    assert next_cut(head, 0) % FRAME == 0
