#!/usr/bin/env bash
# Upload a video to a running studio and time each stage in seconds.
# Usage: scripts/time-run.sh <video> [--port N] [--runs N] [--poll S] [--review]
# Each run creates a project. Identical uploads may reuse local analysis.
# --review stops at candidate review where supported. Otherwise clips render.
# Requires curl, Python 3.9+ and a running studio.
set -euo pipefail

exec python3 "$(dirname "$0")/time_run.py" "$@"
