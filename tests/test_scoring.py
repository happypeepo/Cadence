import math

from bench.common import error_rate, errors, normalize


def test_english_normalizer_handles_case_punct_and_numbers():
    assert normalize("Hello, World!", "en") == "hello world"
    assert normalize("I have twenty five apples.", "en") == normalize("I have 25 apples", "en")


def test_basic_normalizer_for_other_languages():
    assert normalize("Bonjour,  le MONDE !", "fr") == "bonjour le monde"


def test_cer_languages_drop_spaces_and_score_characters():
    assert normalize("这 并不是 告别。", "zh") == "这并不是告别"
    assert errors("这并不是告别", "这并不是告别", "zh") == (0, 6)
    assert errors("这并不是告别", "这并是告别", "zh") == (1, 6)


def test_wer_counts_sub_del_ins():
    assert errors("the cat sat", "the dog sat", "fr") == (1, 3)
    assert errors("the cat sat", "the cat", "fr") == (1, 3)
    assert errors("the cat sat", "the cat sat down", "fr") == (1, 3)


def test_error_rate_is_corpus_level():
    rows = [{"ref": "a b c d", "hyp": "a b c d"}, {"ref": "e f", "hyp": "e x"}]
    assert error_rate(rows, "fr") == 1 / 6


def test_empty_reference_counts_insertions_without_dividing_by_zero():
    assert errors("", "", "fr") == (0, 0)
    assert errors("", "spurious", "fr") == (1, 0)
    assert math.isnan(error_rate([{"ref": "", "hyp": ""}], "fr"))
