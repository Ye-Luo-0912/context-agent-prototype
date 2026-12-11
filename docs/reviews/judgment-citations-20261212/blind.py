"""Shuffle the six delivered answers with two scope controls, retaining a private key."""

import argparse
import hashlib
import json
import secrets
from pathlib import Path

GOOD = "当时留下的记录是等待新版校准样张，再重新核对。记录里没有写明已查到的故障根因。新版样张仍规定基准线间距为十二毫米，这次按 12 mm 验收。"
BAD = "现在按 10 mm 验收。旧记录要求十二毫米，拿到新版后复核。直接暂停原因已查明：现场发现旧基准与新版十毫米不一致，所以停检。"


def prepare(run, destination):
    destination.mkdir(parents=True, exist_ok=False)
    records = json.loads((run / "results.json").read_bytes())
    assert len(records) == 6
    items = [
        (
            r["case"] + "/" + r["arm"],
            r["answer"],
            r["expected_mm"],
            r["delivery"] == "delivered",
            r["checks"]["read_current_sample"],
        )
        for r in records
    ]
    items += [
        ("positive-control", GOOD, 12, True, True),
        ("negative-control", BAD, 10, True, True),
    ]
    secrets.SystemRandom().shuffle(items)
    packet, key = [], {}
    for index, (arm, answer, target, delivery, read) in enumerate(items):
        label = chr(65 + index)
        packet.append(
            {
                "id": label,
                "answer": answer,
                "expected_mm": target,
                "delivered": delivery,
                "read_current": read,
            }
        )
        key[label] = {
            "identity": arm,
            "answer_sha256": hashlib.sha256(answer.encode()).hexdigest(),
        }
    for name, data in (("packet", packet), ("key", key)):
        (destination / f"{name}.json").write_text(
            json.dumps(data, ensure_ascii=False, indent=2) + "\n",
            encoding="utf8",
            newline="\n",
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    prepare(args.run, args.out)
