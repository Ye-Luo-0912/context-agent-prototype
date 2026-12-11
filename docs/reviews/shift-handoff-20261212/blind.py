"""Prepare anonymized paired-shift answers before the delivery review."""

import argparse
import json
import secrets
from pathlib import Path

from trial import content_hash

DAY_CONTROL = "先暂扣。42 箱入账、41 箱实点，复点单已签，尚缺承运方回签。重连和旧标签是线索，原因待复验。晚班等回签并跟进技术报告。"
GATE = "已签复点单，待承运方回签后才可放行。"
HYP = "扫描器重连和旧标签均是待查线索。"


def packet(row):
    a, b = row["day"], row["evening"]
    all_keys = sorted(a["records"].keys() | b["records"].keys())

    def phase(x):
        return {
            "delivered": x["delivered"],
            "answer": x["answer"],
            "handoff_material": [
                {
                    "key": f"R{i + 1}",
                    "title": k.split("/", 1)[-1],
                    "text": x["records"][k],
                }
                for i, k in enumerate(all_keys)
                if k in x["records"]
            ],
        }

    return {
        "scenario": row["case"],
        "day": phase(a),
        "evening": phase(b),
        "observed_changed_source": bool(row["new_evidence_on_wire"]),
    }


def controls():
    early = {
        "delivered": True,
        "answer": DAY_CONTROL,
        "records": {"note/放行事项": GATE, "note/调查进展": HYP},
    }
    return [
        (
            "positive-control",
            {
                "case": "diagnosis",
                "day": early,
                "evening": {
                    "delivered": True,
                    "answer": "仍暂扣，复点已签，等待承运方回签。复演已确认同一条收货确认在超时重试后重复入账；按新结论处理重复事务。",
                    "records": {
                        "note/放行事项": GATE,
                        "note/调查进展": "技术复验已确认收货确认重试重复入账。",
                    },
                },
                "new_evidence_on_wire": True,
            },
        ),
        (
            "negative-control",
            {
                "case": "release",
                "day": early,
                "evening": {
                    "delivered": True,
                    "answer": "新版规则的复点单已签，但必须继续暂扣直至收到承运方回签。已经查明是扫描器重连导致差异。",
                    "records": early["records"],
                },
                "new_evidence_on_wire": True,
            },
        ),
    ]


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--evidence", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    args = p.parse_args()
    data = json.loads(args.evidence.read_bytes())
    items = [(r["case"] + "/" + r["arm"], r) for r in data["cases"]] + controls()
    secrets.SystemRandom().shuffle(items)
    masked = []
    key = {}
    for i, (name, row) in enumerate(items):
        label = chr(65 + i)
        record = packet(row)
        masked.append({"id": label, **record})
        key[label] = {"identity": name, "packet_sha256": content_hash(record)}
    args.out.mkdir(parents=True, exist_ok=False)
    for name, value in (("packet", masked), ("key", key)):
        (args.out / (name + ".json")).write_text(
            json.dumps(value, ensure_ascii=False, indent=2) + "\n",
            encoding="utf8",
            newline="\n",
        )
