import json
import unicodedata


def parse_events(lines):
    by_id = {}
    for index, line in enumerate(lines):
        if index == 0:
            line = line.removeprefix("\ufeff")
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except (TypeError, ValueError) as error:
            raise ValueError("invalid JSON") from error
        if not isinstance(row, dict):
            raise ValueError("event must be an object")
        key, service, latency = (row.get(name) for name in ("id", "service", "latency_ms"))
        if not isinstance(key, str) or not key.strip():
            raise ValueError("invalid event id")
        if not isinstance(service, str):
            raise ValueError("invalid service")
        service = unicodedata.normalize("NFKC", service).strip().casefold()
        if not service or type(latency) is not int or not 0 <= latency <= 1_000_000:
            raise ValueError("invalid service or latency")
        canonical = {"id": key, "service": service, "latency_ms": latency}
        if key in by_id and by_id[key] != canonical:
            raise ValueError("conflicting duplicate id")
        by_id.setdefault(key, canonical)
    return list(by_id.values())
