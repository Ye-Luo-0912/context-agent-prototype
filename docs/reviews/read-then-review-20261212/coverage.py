"""Relate changes in the tool definitions to exposures and settled cache reads."""

import argparse
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent


def read(k):
    return json.loads((HERE / (k + ".json")).read_bytes())


def calculate():
    traces = read("traces")
    phase = read("phases")
    settled = read("settlement")
    entries = {}
    for row in read("outcomes"):
        key = row["case"] + "/" + row["build"]
        t = traces[key]
        charges = settled["cases"][key]["rows"]
        first = min((x["visible_in"] for x in row["changed_evidence"]), default=None)
        candidates = []
        selected = []
        history = []
        stats = []
        boundary = None
        last = None
        for x in t["offers"]:
            n = x["request"]
            charge = charges[n - 1]
            assert charge["ordinal"] == n and charge["role"] == "main"
            step = t["steps"][n - 1]
            options = x["slot"]
            after_read = first is not None and first <= n
            if after_read and options.get("review_handoff"):
                candidates.append(n)
            if (
                after_read
                and sum(z["name"] == "fs.write" for z in step) == 2
                and options.get("review_pair")
            ):
                selected.append(n)
            if x["can_write"] and x["room"] is not None and x["room"] < 3:
                assert not options.get("review_handoff") and not options.get(
                    "review_pair"
                )
                if row["build"] == "candidate":
                    assert x["source_option"] and x["document_option"]
                else:
                    assert not x["source_option"] and not x["document_option"]
            if last and last["room"] == 3 and x["room"] == 2:
                boundary = {
                    "request": n,
                    "cache": charge["cache_read_tokens"],
                    "input": charge["input_tokens"],
                    "schema_unchanged": last["schema"] == x["schema"],
                    "base_schema_unchanged": last["base_schema"] == x["base_schema"],
                }
            for r in phase["reads"][key]:
                if (
                    r["at"] == n
                    and r["performed"]
                    and r["same_as_day"]
                    and r["path"]
                    in ("records/intake.txt", "records/investigation.txt", "brief.md")
                ):
                    history.append(
                        {
                            "request": n,
                            "path": r["path"],
                            "already_restored": r["path"] in x["restored"],
                            "whole_original_label": r["path"] in x["visible_whole"],
                        }
                    )
            stats.append(
                {
                    "request": n,
                    "room": x["room"],
                    "input": charge["input_tokens"],
                    "cache": charge["cache_read_tokens"],
                    "schema_has_review": x["source_option"],
                    "slot": options.get("review_handoff", False),
                    "action": [z["name"] for z in step if z["actor"] == "model"],
                }
            )
            last = x
        entries[key] = {
            "first_change_visible": first,
            "after_read_slots": candidates,
            "eligible_pair_writes": selected,
            "requests_for_review": t["requests_for_review"],
            "child": t["review_kind"],
            "rereads": history,
            "boundary": boundary,
            "parent": stats,
        }
    pairs = {}
    for key, x in entries.items():
        case, arm = key.split("/")
        if arm != "baseline":
            continue
        y = entries[case + "/candidate"]
        if not (x["boundary"] and y["boundary"]):
            pairs[case] = {"paired": False}
            continue
        i = x["boundary"]["request"]
        j = y["boundary"]["request"]
        a = next(z for z in traces[key]["offers"] if z["request"] == i)
        b = next(z for z in traces[case + "/candidate"]["offers"] if z["request"] == j)
        pairs[case] = {
            "paired": True,
            "same_base_schema": a["base_schema"] == b["base_schema"],
            "ordinals": [i, j],
            "cache": [x["boundary"]["cache"], y["boundary"]["cache"]],
        }
    return {"cases": entries, "pairs": pairs}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--save", action="store_true")
    a = p.parse_args()
    data = calculate()
    if a.save:
        with (HERE / "opportunities.json").open(
            "x", encoding="utf8", newline="\n"
        ) as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.write("\n")
    else:
        assert data == read("opportunities")
    print(data["pairs"])
