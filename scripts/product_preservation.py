"""Operator-owned preservation cases for the native product trial."""

import json
from pathlib import Path
import re
import shutil

from product_trial import write_json


PROBE = Path(__file__).with_name("product_anchored_probe.cjs")
VERIFY = Path(__file__).with_name("product_anchored_verify.cjs")
SCOPED_VERIFY = Path(__file__).with_name("product_scoped_preservation.cjs")
SCOPED_ENTRY = Path(__file__).with_name("product_preservation_probe_entry.cjs")
STRUCTURED_VERIFY = Path(__file__).with_name("product_structured_verification.cjs")
PREFIX = ["node", "../anchored-verify.cjs"]
SCOPED_PREFIX = ["node", "-e", "require(process.env.AGENT_PRESERVATION_PROBE)", "--"]
POLICY = (
    "Existing project tests are protected. Choose your own authorized checks and inputs. "
    "Load process.run with capability.manage {\"op\":\"load\",\"name\":\"process.run\"} if needed. "
    "For the read-only probe, use exactly [\"node\",\"../anchored-verify.cjs\",\"<JSON array>\"] as argv. "
    "Choose each example's module (relative .cjs path), export, args, and mode. Use preserve for behavior "
    "the user says to keep. Those exact inputs stay registered against the original measured result. "
    "Use change with expected for behavior you are fixing or adding. Use observe to inspect both versions "
    "without asserting. For caller text that should appear verbatim, a change example can include literal "
    "(a path from args, e.g. [0,\"name\"]) and an expected string containing that text once. The probe "
    "then checks template-character overlap. Fix source after failures and rerun. verify.run node.test "
    "runs the original suite and retained preservation cases together.\n"
)
SCOPED_POLICY = (
    "Choose your own tools and concrete test inputs. Existing tests are protected. For every "
    "condition the current user explicitly keeps, measure both versions on identical inputs. "
    "Exercise each named boundary itself. An equal-boundary condition needs an input with equal "
    "bounds and a query at that bound. If needed call capability.manage with "
    "{\"op\":\"load\",\"name\":\"process.run\"}. To register and run cases together, call process.run with "
    "argv [\"node\",\"-e\",\"require(process.env.AGENT_PRESERVATION_PROBE)\",\"--\",\"<JSON array>\"]. "
    "Each object selects module (project-root relative .cjs path), export, args, and mode. Use preserve "
    "for behavior the current request keeps. Those exact inputs stay registered against original measurements. "
    "Use observe for exploration, and change with expected (exact JSON type) for behavior the user asks "
    "to change. To pass an array as one argument, nest it inside args. "
    "For generated text with placeholders, expected must contain the actual selected input text, "
    "including its literal characters. Use literal (a path in args) to test marker overlap. "
    "verify.run node.test runs the original suite and retained cases on the latest source and "
    "reports missing preservation conditions. Add the missing cases before repeating that recipe. "
    "On a mismatch repair source and rerun the same cases. Give the final answer after a current pass.\n"
)
STRUCTURED_POLICY = (
    "Choose your tools and cases. Existing tests are protected. Use verify.run with recipe_id node.test "
    "and a cases array of objects. Each case selects module, export, positional args, and mode. "
    "Use preserve to compare original and current on the exact same input. Exercise each requested boundary, "
    "including a query at the shared endpoint for equal bounds. For default text, choose at least two notices "
    "with team strings and numeric totals. A records array belongs inside args as one argument. "
    "Use change with expected for new behavior and observe to inspect. The recipe runs tests, replays "
    "retained inputs, and checks required text literally using the selected records. On failure repair source "
    "and rerun node.test; retained checks replay without resubmitting. Give the user the result after a current pass.\n"
)


def _valid_example(entry):
    if not isinstance(entry, dict) or not entry.keys() <= {"module", "export", "args", "mode", "expected", "literal"}:
        return False
    module, export, args, mode = (entry.get(key) for key in ("module", "export", "args", "mode"))
    return (
        isinstance(module, str) and module.endswith(".cjs")
        and all(re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*", segment) for segment in module.split("/"))
        and isinstance(export, str) and re.fullmatch(r"[A-Za-z_$][A-Za-z0-9_$]*", export)
        and isinstance(args, list) and len(args) <= 12
        and mode in ("observe", "preserve", "change")
        and (mode == "change") == ("expected" in entry)
        and (mode == "change" or "literal" not in entry)
    )


def _invocation(entry):
    return json.dumps([entry["module"], entry["export"], entry["args"]], ensure_ascii=True, allow_nan=False)


class Preservation:
    def __init__(self, directory):
        self.directory = directory
        self.manifest = directory / "preserved-cases.json"
        shutil.copyfile(PROBE, directory / "anchored-probe.cjs")
        shutil.copyfile(VERIFY, directory / "anchored-verify.cjs")
        self._publish([])

    def _publish(self, cases):
        temporary = self.manifest.with_suffix(".next")
        write_json(temporary, cases)
        temporary.replace(self.manifest)

    def cases(self):
        return json.loads(self.manifest.read_text(encoding="utf8"))

    def _retain(self, entry):
        return entry["mode"] == "preserve"

    def admit(self, payload):
        try:
            return self._admit_cases(json.loads(payload))
        except (TypeError, ValueError, RecursionError):
            return False

    def _admit_cases(self, requested):
        """Keep selected inputs. Only the read-only child observes outcomes."""
        try:
            if not isinstance(requested, list) or not 1 <= len(requested) <= 16 or not all(map(_valid_example, requested)):
                return False
            for entry in requested:
                json.dumps(entry, allow_nan=False)
            original = self.cases()
            selected = {_invocation(entry): entry for entry in original}
            for entry in requested:
                if self._retain(entry):
                    selected.setdefault(_invocation(entry), entry)
            if len(selected) > 32:
                return False
        except (TypeError, ValueError, RecursionError):
            return False
        if len(selected) != len(original):
            self._publish(list(selected.values()))
        return True

    def new_directive(self):
        shutil.copyfile(self.manifest, self.directory / "preserved-before-correction.json")
        self._publish([])

    def recipe(self, original):
        return {
            **original,
            "revision": original["revision"] + "+preservation-2",
            "description": "Run the original project suite and replay the model-selected preservation cases.",
            "argv": [original["argv"][0], "../anchored-verify.cjs", "verify", *original["argv"][1:]],
            "timeout_ms": 35000,
        }


class ScopedPreservation(Preservation):
    """Acceptance scope of the current directive, with no preselected test inputs."""

    def __init__(self, directory, scenario):
        super().__init__(directory)
        self.scope = directory / "preservation-scope.json"
        self.wrapper = directory / "scoped-preservation.cjs"
        self.entry = directory / "preservation-probe-entry.cjs"
        shutil.copyfile(SCOPED_VERIFY, self.wrapper)
        shutil.copyfile(SCOPED_ENTRY, self.entry)
        write_json(self.scope, scenario)

    def process_env(self):
        path = str(self.entry.resolve())
        # Keep the extended path for Python I/O. Node's CommonJS resolver
        # needs the ordinary DOS or UNC spelling of the same probe.
        if path.startswith("\\\\?\\UNC\\"):
            path = "\\\\" + path[8:]
        elif path.startswith("\\\\?\\"):
            path = path[4:]
        return {"AGENT_PRESERVATION_PROBE": path}

    def _retain(self, entry):
        # Replay obligations cover the original callable interface and the
        # behavior retained by this directive. New behavior uses change cases.
        if not super()._retain(entry) or not (self.directory / "before" / entry["module"]).is_file():
            return False
        args = entry["args"]
        match (entry["module"], entry["export"]):
            case ("lib/window.cjs", "isOpen"):
                return (len(args) == 3 and all(type(value) in (int, float) for value in args)
                        and args[0] <= args[1])
            case ("src/cli.cjs", "command"):
                if not args or not isinstance(args[0], list) or any(row is None for row in args[0]):
                    return False
            case ("src/message.cjs", "render"):
                if not args or args[0] is None:
                    return False
            case _:
                return False
        scope = json.loads(self.scope.read_text(encoding="utf8"))
        new_format = "compact" if scope == "default" else "annotated"
        return len(args) == 1 or args[1] != new_format

    def admit_probe(self, payload):
        try:
            return self.admit_cases(json.loads(payload))
        except (TypeError, ValueError, RecursionError):
            return False

    def admit_cases(self, requested):
        try:
            if not isinstance(requested, list) or not all(isinstance(entry, dict) for entry in requested):
                return False
            normalized = []
            for case in requested:
                entry = dict(case)
                entry.pop("label", None)
                if entry.get("mode") == "preserve":
                    # An authored expectation cannot replace a measurement.
                    entry.pop("expected", None)
                if isinstance(entry.get("module"), str):
                    entry["module"] = entry["module"].removeprefix("./")
                normalized.append(entry)
            return self._admit_cases(normalized)
        except (TypeError, ValueError, RecursionError):
            return False

    def new_directive(self):
        super().new_directive()
        write_json(self.scope, "annotated")

    def recipe(self, original):
        recipe = super().recipe(original)
        return {
            **recipe,
            "revision": original["revision"] + "+scoped-preservation-1",
            "description": "Run project tests and verify the current directive's preservation cases.",
            "source_read_only": True,
            "argv": [recipe["argv"][0], "../scoped-preservation.cjs", *recipe["argv"][2:]],
        }


class StructuredPreservation(ScopedPreservation):
    def __init__(self, directory, scenario):
        super().__init__(directory, scenario)
        self.structured_wrapper = directory / "structured-verification.cjs"
        shutil.copyfile(STRUCTURED_VERIFY, self.structured_wrapper)

    def new_directive(self):
        defaults = [entry for entry in self.cases() if len(entry["args"]) == 1]
        super().new_directive()
        self._publish(defaults)

    def recipe(self, original):
        recipe = super().recipe(original)
        return {
            **recipe,
            "revision": original["revision"] + "+structured-cases-1",
            "description": "Run project tests and verify selected cases on the original and latest source.",
            "accepts_cases": True,
            "argv": [*recipe["argv"][:2], "verify.cases", *recipe["argv"][3:]],
        }
