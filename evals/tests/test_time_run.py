import importlib.util
import unittest
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/time_run.py"
SPEC = importlib.util.spec_from_file_location("time_run", SCRIPT)
timer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(timer)


class TimingTests(unittest.TestCase):
    def test_preserves_subsecond_stage_across_second_boundary(self):
        project = {"stages": [{
            "name": "transcribing", "started_at": "2026-01-01T12:00:00.993123400Z",
            "completed_at": "2026-01-01T12:00:01.001123456Z",
            "detail": "Reused matching transcript · 80 words",
        }]}
        self.assertEqual(timer.stage_times(project), {"stage.transcribing": 0.008})
        self.assertEqual(timer.analysis_mode(project), "Reused matching transcript")
        self.assertEqual(timer.analysis_mode({"stages": []}), "fresh analysis")

    def test_wall_time_includes_upload_and_stops_at_review(self):
        args = SimpleNamespace(video=SCRIPT, poll=0.1, review=True)
        view = {"project": {"id": "abc", "status": "awaiting_review", "stages": []}}
        with patch.object(timer.subprocess, "check_output", return_value=timer.json.dumps(view)) as upload, \
                patch.object(timer.time, "monotonic", side_effect=[1.0, 1.24]), \
                patch("builtins.print"):
            _, times = timer.run(args, "http://127.0.0.1:4571/api")
        self.assertAlmostEqual(times["total_wall"], 0.24)
        self.assertIn("review_before_render=true", upload.call_args.args[0])
