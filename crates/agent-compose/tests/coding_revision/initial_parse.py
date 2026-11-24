import json


def parse_events(lines):
    """Return validated canonical events. Implement the README contract."""
    return [json.loads(line) for line in lines if line.strip()]
