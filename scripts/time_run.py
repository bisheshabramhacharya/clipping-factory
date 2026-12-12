"""Time local studio runs without blending fresh processing and reuse."""
import argparse
import json
import math
import os
import statistics
import subprocess
import time
from collections import defaultdict
from datetime import datetime
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def timestamp(value):
    # Chrono can emit nine fractional digits. Python 3.9 accepts 3 or 6.
    whole, _, fraction = value.rstrip("Z").partition(".")
    return datetime.fromisoformat(f"{whole}.{fraction[:6]:0<6}+00:00")


def stage_times(project):
    return {
        "stage." + stage["name"]: (
            timestamp(stage["completed_at"]) - timestamp(stage["started_at"])
        ).total_seconds()
        for stage in project["stages"]
        if stage.get("started_at") and stage.get("completed_at")
    }


def analysis_mode(project):
    detail = next((s.get("detail") or "" for s in project["stages"]
                   if s["name"] == "transcribing"), "")
    if detail.startswith("Reused "):
        return detail.split(" · ")[0]
    return "fresh analysis"


def fetch(url):
    with urlopen(url, timeout=10) as response:
        return json.load(response)


def run(args, host):
    # Start before the POST. Use curl for a streaming multipart upload.
    path = str(args.video.resolve()).replace("\\", "\\\\").replace('"', '\\"')
    command = ["curl", "-fsS", "-F", f'file=@"{path}"']
    if args.review:
        command += ["-F", "review_before_render=true"]
    start = time.monotonic()
    view = json.loads(subprocess.check_output([*command, host + "/projects"]))
    project_id = view["project"]["id"]
    print(f"project: {project_id}", flush=True)
    observed = defaultdict(dict)
    failures = 0
    while True:
        now = time.monotonic()
        project = view["project"]
        for clip in view.get("clips", []):
            observed[clip["id"]].setdefault(clip["status"], now)
        if project["status"] in ("complete", "failed", "cancelled", "awaiting_review"):
            break
        time.sleep(args.poll)
        try:
            view = fetch(f"{host}/projects/{project_id}")
            failures = 0
        except (URLError, TimeoutError) as exc:
            failures += 1
            if failures >= 3:
                raise SystemExit(f"Lost contact with project {project_id}: {exc}") from exc
            continue

    mode = analysis_mode(project)
    print(f"analysis\t{mode}")
    timings = stage_times(project)
    for key, value in timings.items():
        print(f"{key}\t{value:.6f}")
    clips = view.get("clips", [])
    for number, clip in enumerate(clips, 1):
        seen = observed[clip["id"]]
        key = f"clip.{number}"
        seconds = ""
        # Never infer a start from a different clip in a parallel render.
        if "rendering" in seen and clip["status"] in ("ready", "failed"):
            timings[key] = seen[clip["status"]] - seen["rendering"]
            seconds = f"{timings[key]:.3f}"
        print(f"{key}\t{seconds}\t{clip['status']}\t{clip.get('duration_ms', 0) // 1000}s")
    failed = sum(c["status"] == "failed" for c in clips)
    print("clips_ready\t", sum(c["status"] == "ready" for c in clips), sep="")
    print(f"clips_failed\t{failed}")
    print(f"status\t{project['status']}")
    timings["total_wall"] = now - start
    print(f"total_wall\t{now - start:.3f}", flush=True)
    if failed or project["status"] in ("failed", "cancelled"):
        raise SystemExit(project.get("error") or "Run did not finish successfully")
    return mode, timings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("video", type=Path)
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--port", type=int, default=os.getenv("CF_PORT", "4571"))
    parser.add_argument("--poll", type=float, default=2, help="seconds between status checks")
    parser.add_argument("--review", action="store_true", help="time to review, before rendering")
    args = parser.parse_args()
    if not args.video.is_file():
        parser.error("Video file does not exist")
    if args.runs < 1 or not 0 < args.port <= 65535 or not math.isfinite(args.poll) or args.poll <= 0:
        parser.error("Use a valid port, a positive run count and a positive poll interval")
    host = f"http://127.0.0.1:{args.port}/api"
    try:
        fetch(host + "/setup")
    except (URLError, TimeoutError) as exc:
        parser.error(f"No studio at {host}. Start it with cargo run --release. {exc}")
    print(f"== source: {args.video}")
    groups = defaultdict(lambda: defaultdict(list))
    for i in range(args.runs):
        print(f"── run {i+1}/{args.runs}")
        mode, timings = run(args, host)
        for key, value in timings.items():
            groups[mode][key].append(value)
    if args.runs > 1:
        for mode, rows in groups.items():
            print(f"── medians · {mode} · {len(rows['total_wall'])} run(s)")
            for key, values in rows.items():
                print(f"{key}\t{statistics.median(values):.6f}")


if __name__ == "__main__":
    main()
