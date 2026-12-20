"""Reuse a verified TLS connection, with no send retries or redirects."""
import contextlib
import io
import re
import ssl
import time
import urllib.error
import urllib.parse
import urllib.request

import httpx
from metered import ORIGIN, Relay
from view_pairs import MODEL


class Connection:
    def __init__(self):
        proxy=urllib.request.getproxies().get("https")
        if proxy:
            parsed=urllib.parse.urlsplit(proxy)
            if parsed.scheme!="http" or parsed.hostname not in ("localhost","127.0.0.1","::1") or parsed.username:
                raise ValueError("unexpected local proxy configuration")
        options=httpx.Limits(max_connections=1,max_keepalive_connections=1,keepalive_expiry=50)
        transport=httpx.HTTPTransport(proxy=proxy,verify=ssl.create_default_context(),
                                      retries=0,trust_env=False,limits=options)
        self.client=httpx.Client(transport=transport,trust_env=False,follow_redirects=False)

    @contextlib.contextmanager
    def open(self, request, timeout):
        if request.full_url!=ORIGIN+"responses" or request.get_method()!="POST":
            raise ValueError("unexpected endpoint")
        with self.client.stream("POST",request.full_url,headers=dict(request.header_items()),
                                content=request.data,timeout=timeout) as res:
            if res.status_code!=200:
                raise urllib.error.HTTPError(request.full_url,res.status_code,"stopped",{},
                                             io.BytesIO(res.read()))
            yield res


class PersistentRelay(Relay):
    def __init__(self, settings, root, used):
        if not settings.is_file() or settings.is_symlink() or settings.stat().st_size>65536:
            raise ValueError("unavailable settings")
        credentials=re.findall(r"""(?m)^\s*(?:export\s+)?OPENAI_API_KEY\s*=\s*["']?(sk-proj-[\w\-]{22,})["']?\s*$""",
                               settings.read_text(encoding="utf-8-sig"))
        if len(credentials)!=1:
            raise ValueError("ambiguous project credential")
        self.headers={"Authorization":"Bearer "+credentials[0],"Content-Type":"application/json"}
        self.used=used
        self.seen=set()
        self.model=MODEL
        self.actual=[MODEL]
        self.blocked=False
        self.http=Connection()
        self.journal=root/"ledger.jsonl"
        self.journal.touch(exist_ok=False)
        for _ in range(2):
            for attempt in range(3):
                try:
                    res=self.http.client.get(ORIGIN+"models",headers=self.headers,timeout=20)
                    break
                except httpx.TransportError:
                    if attempt==2:
                        raise RuntimeError("project preflight unavailable") from None
                    time.sleep(2)
            if res.status_code!=200:
                raise RuntimeError("model preflight refused")
            project=res.headers.get("openai-project","")
            if (not re.fullmatch(r"proj_[\w-]+",project)
                    or self.headers.setdefault("OpenAI-Project",project)!=project
                    or MODEL not in [m["id"] for m in res.json()["data"]]):
                raise RuntimeError("model or project mismatch")

    def close(self):
        self.http.client.close()
