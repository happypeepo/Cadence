"""Check event accounting without a keyboard, GUI, speech engine or recording."""
import json

import pytest

from bench import step2_report
from bench.e2e.run import field_outcome


@pytest.mark.parametrize("events, move, expected", [
    ([], False, "timeout"),
    ([], True, "no_write_observed"),
    ([(1, "once", "")], False, "single_change"),
    ([(1, "once", "")], True, "unexpected_write"),
    ([(1, "once", ""), (2, "once once", "")], False, "multiple_changes"),
    ([(1, "", "oops"), (2, "only", "")], True, "wrong_field"),
    ([(1, "once", "oops")], False, "wrong_field"),
])
def test_disposable_fields(events, move, expected):
    assert field_outcome(events, move) == expected


def test_surrogate_results_never_fill_desktop_rows(monkeypatch, tmp_path):
    monkeypatch.setattr(step2_report, "E2E", tmp_path)
    (tmp_path / "fake.meta.json").write_text(json.dumps({"app": "fake", "scope": "stand-in"}))
    table, notes = step2_report.e2e_rows()
    assert all(row[1] == "not measured" for row in table) and not notes
    (tmp_path / "desktop.meta.json").write_text(json.dumps({"app": "cadence", "scope": "installed"}))
    with pytest.raises(ValueError, match="digest"):
        step2_report.e2e_rows()
