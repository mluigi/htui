#!/usr/bin/env bats
# task-lane.bats — the agy run_workflow twin of task-lane.js (TOOL-19 M1 T3).
# Run: bats tests/hr/task-lane.bats
# The cases live in tests/hr/test_task_lane.py (python3 -I -m unittest); this file runs them under bats
# (-B: no tests/hr/__pycache__ left in the tree).

REPO_ROOT="$(cd "$BATS_TEST_DIRNAME/../.." && pwd)"

@test "54. task_lane.py: control flow matches task-lane.js (unittest suite)" {
    run python3 -I -B -m unittest discover -s "$REPO_ROOT/tests/hr" -p 'test_task_lane.py'
    echo "$output"
    [[ $status -eq 0 ]]
    [[ "$output" == *OK* ]]
}
