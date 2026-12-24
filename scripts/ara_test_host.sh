#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Runs the ARA SDK's own test host (ARATestHost, from ARA_SDK/ARA_Examples) on a
# plugin's ARA VST3 and fails unless all twelve test cases ran, the host found no
# violation of the ARA API, and it exited with 0.
#
#   scripts/ara_test_host.sh HOST MODULE [HOST-ARGS...]
#
# HOST: a Debug build of ARATestHost; a Release build checks and prints nothing.
# MODULE: the binary inside the bundle, .../Contents/x86_64-linux/Name.so or
# ...\Contents\x86_64-win\Name.vst3. Windows and Linux only: on macOS the host
# writes to the system log, so nothing can be counted (ara_vst3_proof covers macOS).
# Do not pass an ordinary WAV with -file: the host never finishes reading a file
# without an iXML chunk. Without -file it makes its own tone.
set -uo pipefail
[ $# -ge 2 ] || { echo "usage: ara_test_host.sh HOST MODULE [HOST-ARGS...]" >&2; exit 2; }
HOST="$1"; MODULE="$2"; shift 2

LOG="$(mktemp)"; trap 'rm -f "$LOG"' EXIT
"$HOST" -vst3 "$MODULE" "$@" 2>&1 | tee "$LOG"
CODE=${PIPESTATUS[0]}
CASES=$(grep -c '\*\*\* testing' "$LOG")
FAULTS=$(grep -c 'ARA API violation\|ARA_ASSERT' "$LOG")
echo "ara_test_host: exit code $CODE, $CASES test cases, $FAULTS violations"
[ "$CODE" -eq 0 ] && [ "$CASES" -ge 12 ] && [ "$FAULTS" -eq 0 ]
