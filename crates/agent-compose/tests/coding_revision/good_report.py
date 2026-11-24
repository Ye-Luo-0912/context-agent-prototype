def summarize(events):
    groups = {}
    count = 0
    for row in events:
        groups.setdefault(row["service"], []).append(row["latency_ms"])
        count += 1
    result = {}
    for service, latencies in sorted(groups.items()):
        latencies.sort()
        result[service] = {
            "count": len(latencies),
            "total_ms": sum(latencies),
            "p95_ms": latencies[(95 * len(latencies) + 99) // 100 - 1],
        }
    return {"event_count": count, "services": result}
