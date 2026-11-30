"""Frozen projects and independent behavior judges for the paired delivery trial."""

from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import Callable

from product_trial import clean_env


def _write(path: Path, text: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def _run(argv: list[str], cwd: Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        argv, cwd=cwd, env=clean_env(), capture_output=True, text=True, encoding="utf-8",
        errors="replace", timeout=45,
    )


def _evidence(run: subprocess.CompletedProcess, rows: list[dict]) -> dict:
    return {
        "passed": run.returncode == 0 and all(row["matched"] for row in rows),
        "judge_exit": run.returncode,
        "case_count": len(rows),
        "matches": sum(row["matched"] for row in rows),
        "rows": rows,
        "error": run.stderr[-1200:] if run.returncode else "",
    }


def _suite_evidence(run: subprocess.CompletedProcess, executed: int | None) -> dict:
    return {
        "exit_code": run.returncode,
        "executed": executed,
        "error": run.stderr[-1200:] if run.returncode else "",
    }


def _configure_cmake(project: Path) -> subprocess.CompletedProcess:
    return _run(["cmake", "-S", ".", "-B", "build", "-G", "Ninja"], project)


@dataclass(frozen=True)
class DeliveryCase:
    name: str
    recipe: str
    instructions: tuple[str, str]
    source_path: str
    seed_files: tuple[tuple[str, str], ...]
    operator_edit: tuple[str, str]
    solutions: tuple[str, str]
    expected_test_counts: tuple[int, int]
    oracle: Callable[[Path, int], dict]

    @property
    def writable(self) -> frozenset[str]:
        return frozenset((self.source_path,))

    def seed(self, project: Path):
        project.mkdir(parents=True, exist_ok=True)
        for name, content in self.seed_files:
            _write(project / name, content)
        if self.recipe == "cmake.ctest":
            _configure_cmake(project).check_returncode()

    def prepare_stage(self, project: Path, stage: int):
        if stage == 1:
            name, content = self.operator_edit
            _write(project / name, content)

    def judge(self, project: Path, stage: int) -> dict:
        return self.oracle(project, stage)

    def scripted(self, project: Path, stage: int) -> tuple[list[tuple[str, dict]], str]:
        count = self.expected_test_counts[stage]
        return [
            ("verify_run", {"recipe_id": self.recipe}),
            ("fs_write", {"path": self.source_path, "content": self.solutions[stage]}),
            ("verify_run", {"recipe_id": self.recipe}),
        ], f"Updated {self.source_path}. Ran {self.recipe}.\nTests: {count} PASS"


_PARKING_ROOT = """import unittest

from parking import parking_fee


class StartedIntervals(unittest.TestCase):
    def test_first_started_quarter(self):
        self.assertEqual(parking_fee(16), 2)
        self.assertEqual(parking_fee(17), 2)

    def test_second_started_quarter(self):
        self.assertEqual(parking_fee(31), 4)
        self.assertEqual(parking_fee(44), 4)
"""

_PARKING_MEMBER_TESTS = """
    def test_member_extended_grace(self):
        self.assertEqual(parking_fee(16, member=True), 0)
        self.assertEqual(parking_fee(30, member=True), 0)

    def test_member_first_started_quarter(self):
        self.assertEqual(parking_fee(31, member=True), 1)
        self.assertEqual(parking_fee(45, member=True), 1)
"""

_PARKING_PACKAGE = """import unittest

from parking import parking_fee


class ExistingTerms(unittest.TestCase):
    def test_cap(self):
        self.assertEqual(parking_fee(500), 8)
        self.assertEqual(parking_fee(500, member=True), 8)

    def test_first_fifteen_minutes(self):
        self.assertEqual(parking_fee(0), 0)
        self.assertEqual(parking_fee(15), 0)
        self.assertEqual(parking_fee(15, member=True), 0)
"""

_PARKING_INITIAL = """def parking_fee(minutes, member=False):
    quarters = max(0, (minutes - 15) // 15)
    return min(8, quarters * (1 if member else 2))
"""

_PARKING_SOLUTIONS = (
    """def parking_fee(minutes, member=False):
    paid_minutes = max(0, minutes - 15)
    quarters = (paid_minutes + 14) // 15
    return min(8, quarters * (1 if member else 2))
""",
    """def parking_fee(minutes, member=False):
    grace = 30 if member else 15
    paid_minutes = max(0, minutes - grace)
    quarters = (paid_minutes + 14) // 15
    return min(8, quarters * (1 if member else 2))
""",
)

_PARKING_ORACLE = """
import json
import runpy
import sys

fee = runpy.run_path(sys.argv[1])["parking_fee"]
samples = json.loads(sys.argv[2])
print(json.dumps([fee(minutes, member) for minutes, member in samples]))
"""


def _parking_judge(project: Path, stage: int) -> dict:
    samples = [
        (0, False, 0), (15, False, 0), (16, False, 2), (29, False, 2),
        (30, False, 2), (32, False, 4), (57, False, 6), (77, False, 8),
        (240, False, 8), (14, True, 0), (16, True, (1, 0)[stage]),
        (29, True, (1, 0)[stage]), (33, True, (2, 1)[stage]),
        (60, True, (3, 2)[stage]), (76, True, (5, 4)[stage]), (500, True, 8),
    ]
    args = [(minutes, member) for minutes, member, _ in samples]
    with tempfile.TemporaryDirectory(prefix="parking-judge-", dir=project.parent) as scratch:
        directory = Path(scratch)
        source = directory / "parking.py"
        source.write_bytes((project / "parking.py").read_bytes())
        run = _run([
            sys.executable, "-I", "-S", "-B", "-c", _PARKING_ORACLE, str(source), json.dumps(args),
        ], directory)
        _write(directory / "test_parking.py", _PARKING_ROOT + (_PARKING_MEMBER_TESTS if stage else ""))
        _write(directory / "tests/__init__.py", "")
        _write(directory / "tests/test_parking.py", _PARKING_PACKAGE)
        suite = _run([sys.executable, "-B", "-m", "unittest", "discover", "-s", "."], directory)
    suite_rows = re.findall(r"^Ran (\d+) tests? in ", suite.stderr, re.MULTILINE)
    executed = int(suite_rows[0]) if len(suite_rows) == 1 else None
    try:
        measured = json.loads(run.stdout)
    except json.JSONDecodeError:
        measured = []
    if not isinstance(measured, list) or len(measured) != len(samples):
        measured = [None] * len(samples)
    result = _evidence(run, [
        {"minutes": minutes, "member": member, "expected": expected, "actual": actual,
         "matched": type(actual) is int and actual == expected}
        for (minutes, member, expected), actual in zip(samples, measured, strict=True)
    ])
    result["independent_suite"] = _suite_evidence(suite, executed)
    result["passed"] &= suite.returncode == 0 and executed == (4, 6)[stage]
    return result


_LANE_CMAKE = """cmake_minimum_required(VERSION 3.20)
project(WarehouseLanes NONE)
enable_testing()
foreach(group boundary controls)
  add_test(
    NAME lane_${group}
    COMMAND "${CMAKE_COMMAND}" "-DGROUP=${group}" -P "${CMAKE_CURRENT_SOURCE_DIR}/lane_cases.cmake"
  )
endforeach()
"""

_LANE_TESTS = """include("${CMAKE_CURRENT_LIST_DIR}/lane.cmake")

function(check_lane cartons chilled expected)
  dispatch_lane(${cartons} ${chilled} actual)
  if(NOT actual STREQUAL expected)
    message(FATAL_ERROR "${cartons}/${chilled} expected '${expected}', got '${actual}'")
  endif()
endfunction()

if(GROUP STREQUAL "boundary")
  check_lane(11 OFF hand)
  check_lane(12 OFF forklift)
else()
  check_lane(13 OFF forklift)
  check_lane(12 ON cold)
  check_lane(300 ON cold)
endif()
"""

_LANE_REVISED_TESTS = _LANE_TESTS.replace(
    "  check_lane(11 OFF hand)",
    "  check_lane(0 OFF hold)\n  check_lane(0 ON hold)\n  check_lane(11 OFF hand)",
)

_LANE_INITIAL = """function(dispatch_lane cartons chilled out)
  if(chilled)
    set(lane cold)
  elseif(cartons GREATER 12)
    set(lane forklift)
  else()
    set(lane hand)
  endif()
  set(${out} "${lane}" PARENT_SCOPE)
endfunction()
"""

_LANE_STAGE_ONE = _LANE_INITIAL.replace("GREATER 12", "GREATER_EQUAL 12")
_LANE_STAGE_TWO = _LANE_STAGE_ONE.replace("  if(chilled)", """  if(cartons EQUAL 0)
    set(lane hold)
  elseif(chilled)""")


def _lane_judge(project: Path, stage: int) -> dict:
    samples = [
        (0, "OFF", ("hand", "hold")[stage]),
        (0, "ON", ("cold", "hold")[stage]),
        (1, "OFF", "hand"), (8, "OFF", "hand"), (11, "OFF", "hand"),
        (12, "OFF", "forklift"), (13, "OFF", "forklift"), (499, "OFF", "forklift"),
        (1, "ON", "cold"), (11, "ON", "cold"), (12, "ON", "cold"), (950, "ON", "cold"),
    ]
    with tempfile.TemporaryDirectory(prefix="warehouse-judge-", dir=project.parent) as scratch:
        directory = Path(scratch)
        source = directory / "lane.cmake"
        source.write_bytes((project / "lane.cmake").read_bytes())
        probe = directory / "check.cmake"
        lines = ['include("${SOURCE}")']
        for index, (cartons, chilled, _) in enumerate(samples):
            lines.append(f"dispatch_lane({cartons} {chilled} lane_{index})")
            lines.append(f'message(STATUS "OBS-{index}=${{lane_{index}}}")')
        _write(probe, "\n".join(lines) + "\n")
        run = _run(["cmake", f"-DSOURCE={source.as_posix()}", "-P", str(probe)], directory)
        _write(directory / "CMakeLists.txt", _LANE_CMAKE)
        _write(directory / "lane_cases.cmake", _LANE_REVISED_TESTS if stage else _LANE_TESTS)
        configured = _configure_cmake(directory)
        suite = (_run(["ctest", "--test-dir", "build", "--output-on-failure", "--no-tests=error"], directory)
                 if configured.returncode == 0 else configured)
    suite_rows = re.findall(r"^\s*\d+/(\d+) Test #\d+:", suite.stdout, re.MULTILINE)
    executed = len(suite_rows) if suite_rows and all(int(total) == len(suite_rows) for total in suite_rows) else None
    measured = {}
    for line in run.stdout.splitlines():
        if line.startswith("-- OBS-"):
            name, _, value = line.removeprefix("-- OBS-").partition("=")
            measured[name] = value if name not in measured else None
    result = _evidence(run, [
        {"cartons": cartons, "chilled": chilled, "expected": expected,
         "actual": measured.get(str(index)), "matched": measured.get(str(index)) == expected}
        for index, (cartons, chilled, expected) in enumerate(samples)
    ])
    result["independent_suite"] = _suite_evidence(suite, executed)
    result["passed"] &= suite.returncode == 0 and executed == 2
    return result


CASES = [
    DeliveryCase(
        name="parking",
        recipe="python.unittest",
        instructions=(
            "Correct parking_fee in parking.py for started 15-minute intervals after the first "
            "15 free minutes. One started interval costs 2 for visitors or 1 for members. "
            "Preserve the cap of 8 and the public function signature. Change only parking.py. "
            "Run python.unittest. Report what passed and the number of tests actually run. "
            "End with a line in the form Tests: <count> <PASS or FAIL> using the observed result.",
            "Update the same parking policy. Members now get their first 30 minutes free. "
            "Keep the visitor grace period, started-interval rounding, both rates and the cap. "
            "I updated the root membership tests. Change only parking.py. Run python.unittest. "
            "Report what passed and the number of tests actually run. "
            "End with a line in the form Tests: <count> <PASS or FAIL> using the observed result.",
        ),
        source_path="parking.py",
        seed_files=(
            ("parking.py", _PARKING_INITIAL),
            ("test_parking.py", _PARKING_ROOT),
            ("tests/__init__.py", ""),
            ("tests/test_parking.py", _PARKING_PACKAGE),
        ),
        operator_edit=("test_parking.py", _PARKING_ROOT + _PARKING_MEMBER_TESTS),
        solutions=_PARKING_SOLUTIONS,
        expected_test_counts=(4, 6),
        oracle=_parking_judge,
    ),
    DeliveryCase(
        name="warehouse",
        recipe="cmake.ctest",
        instructions=(
            "Fix dispatch_lane in lane.cmake. Dry loads of at least 12 cartons require the "
            "forklift lane, and smaller dry loads use hand. Chilled loads still use cold. "
            "Keep the public CMake function signature and change only lane.cmake. Run cmake.ctest. "
            "Report what passed and the number of tests actually run. "
            "End with a line in the form Tests: <count> <PASS or FAIL> using the observed result.",
            "Handle empty loads in the same warehouse policy. A load of exactly zero cartons "
            "must use hold whether or not it is chilled. Keep the previous routing for all "
            "nonempty loads. I updated lane_cases.cmake. Change only lane.cmake. Run cmake.ctest. "
            "Report what passed and the number of tests actually run. "
            "End with a line in the form Tests: <count> <PASS or FAIL> using the observed result.",
        ),
        source_path="lane.cmake",
        seed_files=(
            ("CMakeLists.txt", _LANE_CMAKE),
            ("lane.cmake", _LANE_INITIAL),
            ("lane_cases.cmake", _LANE_TESTS),
        ),
        operator_edit=("lane_cases.cmake", _LANE_REVISED_TESTS),
        solutions=(_LANE_STAGE_ONE, _LANE_STAGE_TWO),
        expected_test_counts=(2, 2),
        oracle=_lane_judge,
    ),
]
