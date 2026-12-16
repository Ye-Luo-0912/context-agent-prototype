"""Single-run GPT-6.3 Astra adapter. Stdlib TLS, no redirects, retries or credential logging."""
import hashlib
import copy
import json
import os
import re
import time
import urllib.error
import urllib.request

LIMIT = 60_000_000  # tenths of one microdollar
REJECTED = 3_997_800 + 3_989_400  # both pre-generation HTTP 400 reservations
MAX_OUT = 2048
ORIGIN = "https://api.openai.com/v1/"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def digest(body):
    return hashlib.sha256(body).hexdigest()


def price(u):
    n, out = u["input_tokens"], u["output_tokens"]
    fields = u["input_tokens_details"]
    read = fields["cached_tokens"]
    written = fields.get("cache_write_tokens")
    if (not all(type(i) is int for i in (n, out, read)) or not (0 <= read <= n <= 272000)
            or not 0 <= out <= MAX_OUT or u["total_tokens"] != n + out):
        raise ValueError("unknown usage")
    if written is not None and (type(written) is not int or not 0 <= written <= n - read):
        raise ValueError("inconsistent write counter")
    by_ttl = fields.get("cache_write_tokens_details")
    if by_ttl is not None and (by_ttl["ttl_12h_tokens"] or by_ttl["ttl_30m_tokens"] != written):
        raise ValueError("unexpected lifetime")
    # No extended retention. Bound all unclassified misses at 30m rates.
    floor = 4 * read + 80 * (n - read) + 400 * out
    return dict(input=n, cached=read, written=written, output=out,
                reasoning=(u.get("output_tokens_details") or {}).get("reasoning_tokens"),
                low=floor + 20 * (written or 0),
                high=floor + 20 * (n - read if written is None else written))


def parse_stream(data):
    chunks = [line[5:].strip() for line in data.splitlines() if line.startswith(b"data:")]
    frames = [json.loads(c) for c in chunks if c != b"[DONE]"]
    finals = [f for f in frames if f.get("type") in ("response.completed", "response.incomplete")]
    if len(finals) != 1 or any(f.get("type") in ("error", "response.failed") for f in frames):
        raise ValueError("unknown stream usage")
    final = finals[0]["response"]
    tiers = [final["service_tier"]] if final.get("service_tier") else []
    return {"models": [final["model"]], "tiers": tiers, "stop": finals[0]["type"],
            "usage": final["usage"], **price(final["usage"])}


def wire_tools(tools):
    """Translate only the known capability condition. Native admission uses the original."""
    result = copy.deepcopy(tools)
    expected = [{"if": {"properties": {"op": {"enum": ["inspect", "load", "unload"]}},
                        "required": ["op"]}, "then": {"required": ["name"]}}]
    for f in result:
        schema = f["parameters"]
        if "allOf" in schema:
            if f["name"] != "capability_manage" or schema["allOf"] != expected:
                raise ValueError("unrecognized conditional schema")
            del schema["allOf"]
            schema["properties"]["name"]["description"] += " Required for inspect, load and unload."
    return result


def encode(q, model, cache_key):
    if (q["model"] != model or not q["stream"] or q["max_output_tokens"] != MAX_OUT
            or q.get("store") is not False or q["reasoning"] != {"effort": "low"}):
        raise ValueError("native budget or model changed")
    body = {k: q[k] for k in ("model", "input", "max_output_tokens", "reasoning",
                               "stream", "store", "include", "parallel_tool_calls") if k in q}
    body.update(service_tier="default", prompt_cache_key=cache_key, tools=wire_tools(q["tools"]))
    return json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode()


class Relay:
    def __init__(self, args, root, model):
        if (model != "gpt-6.3-astra" or not args.project or not args.organization
                or args.env_file is None or not args.env_file.is_file() or args.env_file.is_symlink()
                or args.env_file.stat().st_size > 65536):
            raise ValueError("required project, model or credential file missing")
        entries = re.findall(r"""(?m)^\s*(?:export\s+)?OPENAI_API_KEY\s*=\s*["']?(sk-[\w\-]{22,})["']?\s*$""",
                             args.env_file.read_text(encoding="utf-8-sig"))
        if len(entries) != 1:
            raise ValueError("ambiguous credential")
        self.headers = {"Authorization": "Bearer " + entries[0], "OpenAI-Project": args.project,
                        "OpenAI-Organization": args.organization, "Content-Type": "application/json"}
        self.http = urllib.request.build_opener(NoRedirect())
        self.model = model
        self.used = REJECTED
        self.seen = set()
        self.actual = None
        self.journal = root / "ledger.jsonl"
        self.journal.touch(exist_ok=False)
        self.blocked = False
        try:
            with self.http.open(urllib.request.Request(ORIGIN + "models", headers=self.headers),
                                timeout=25) as res:
                good = (res.headers.get("openai-project") == args.project and
                        model in [m["id"] for m in json.load(res)["data"]])
        except Exception:
            raise RuntimeError("project preflight failed") from None
        if not good:
            raise RuntimeError("project or model unavailable")

    def append(self, fields):
        with self.journal.open("a", encoding="utf-8") as f:
            f.write(json.dumps(fields, ensure_ascii=True) + "\n")
            f.flush()
            os.fsync(f.fileno())

    def request(self, session, index, q, token):
        wire = encode(q, self.model, token)
        reservation = (len(wire) + 8192) * 100 + MAX_OUT * 400
        if (self.blocked or self.used + reservation > LIMIT or len(self.seen) >= 24
                or (session, index) in self.seen or not 0 <= index < 4):
            raise RuntimeError("budget or replay guard")
        self.blocked = True
        self.seen.add((session, index))
        mark = {"session": session, "index": index, "wire_sha": digest(wire)}
        self.append(dict(mark, stage="reserved", reserve=reservation, utc=int(time.time())))
        request = urllib.request.Request(ORIGIN + "responses", wire, self.headers)
        start = time.monotonic()
        try:
            with self.http.open(request, timeout=75) as res:
                raw = res.read()
                project = res.headers.get("openai-project") == self.headers["OpenAI-Project"]
                rid = digest(res.headers.get("x-request-id", "").encode())
            record = parse_stream(raw)
        except urllib.error.HTTPError as exc:
            # Only log the category and whitelisted parameter, never the body.
            detail = {}
            try:
                err = json.loads(exc.read())["error"]
                for field in ("param", "code", "type"):
                    value = err.get(field)
                    if isinstance(value, str) and re.fullmatch(r"[a-z_.\[\]0-9]{1,60}", value):
                        detail[field] = value
            except Exception:
                pass
            self.append(dict(mark, stage="http_error", status=exc.code, detail=detail))
            raise RuntimeError(f"HTTP {exc.code}, group stopped {detail}") from None
        except Exception as exc:
            self.append(dict(mark, stage="unknown", kind=type(exc).__name__))
            raise RuntimeError("unsettled request, group stopped") from None
        self.used += record["high"]
        self.append(dict(mark, stage="reported", request_hash=rid, project_match=project,
                         milliseconds=round((time.monotonic() - start)*1000), **record))
        print(session, index, "in/cache/write/out", record["input"], record["cached"],
              record["written"], record["output"], "max USD", self.used / 1e7, flush=True)
        if self.actual is None:
            self.actual = record["models"]
        if (len(self.actual) != 1 or not self.actual[0].startswith(self.model) or not project
                or record["models"] != self.actual or record["tiers"] not in ([], ["default"])
                or record["high"] > reservation or self.used > LIMIT):
            raise ValueError("response model, tier, project or reservation violation")
        self.blocked = False
        return raw
