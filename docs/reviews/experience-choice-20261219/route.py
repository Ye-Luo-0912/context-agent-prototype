"""Explicit loopback-only Magpie transport and offline supplier reconciliation."""
import csv
from decimal import Decimal
from hashlib import sha256
import http.client
import json
import os
from pathlib import Path
import secrets
import subprocess
from time import monotonic,time

MODEL="pinai/deepseek-v4.1-flash-1214"
PROVIDER,SERVED=MODEL.split("/",1)
PORT=3425
OUT=2048
BUDGET=450_000_000  # nanodollars, a ceiling for this experiment
PRICE=(150,3,600)
MAX_CALLS=80


def digest(data):
    return sha256(data if isinstance(data,bytes) else data.encode()).hexdigest()


def journal(path):
    return [json.loads(line) for line in path.read_bytes().splitlines() if line]


def read_model():
    client=http.client.HTTPConnection("127.0.0.1",PORT,timeout=10)
    try:
        client.request("GET","/v1/models")
        reply=client.getresponse()
        assert reply.status==200
        entry,=[m for m in json.load(reply)["data"] if m["id"]==MODEL]
        assert entry["owned_by"]==PROVIDER and "/v1/responses" in entry["native_endpoints"]
        assert "low" in entry["reasoning_levels"] and entry["tool_call"]
        assert tuple(Decimal(entry["pricing"][k])*10**9 for k in
                     ("prompt","input_cache_read","completion"))==PRICE
        return {k:entry[k] for k in ("id","display_name","owned_by","pricing","reasoning_levels","native_endpoints")}
    finally:
        client.close()


def wire(q):
    reviewer=any(m.get("role")=="system" and "fresh, read-only counterexample reviewer" in m.get("content","")
                 for m in q["input"])
    assert (q["model"]==MODEL and q["reasoning"]=={"effort":"low"} and q["stream"]
            and not q["store"] and q["max_output_tokens"]==(512 if reviewer else OUT))
    return json.dumps(q,ensure_ascii=False,separators=(",",":")).encode()


def parse(data):
    messages=[]
    for line in data.splitlines():
        if line.startswith(b"data:") and line[5:].strip() not in (b"",b"[DONE]"):
            messages.append(json.loads(line[5:].strip()))
    finals=[v for v in messages if v["type"] in ("response.completed","response.incomplete")]
    assert len(finals)==1 and not any(v["type"] in ("response.failed","error") for v in messages)
    final=finals[0]["response"]
    usage=final["usage"]
    n,generated=usage["input_tokens"],usage["output_tokens"]
    cached=usage.get("input_tokens_details",{}).get("cached_tokens")
    assert 0<=generated<=OUT and 0<=n<=65536 and (cached is None or 0<=cached<=n)
    assert final["id"]
    return dict(response=digest(final["id"]),model=final.get("model"),stop=finals[0]["type"],
                usage=usage,input=n,output=generated,cached=cached,
                reasoning=usage.get("output_tokens_details",{}).get("reasoning_tokens"),
                price_upper=PRICE[0]*(n-(cached or 0))+PRICE[1]*(cached or 0)+PRICE[2]*generated)


class Pin:
    def __init__(self,root,spent=0,calls=0):
        self.path=root/"ledger.jsonl"
        self.path.touch(exist_ok=False)
        self.keys={}
        self.seen=set()
        self.used=spent
        self.calls=calls
        self.blocked=False

    def log(self,row):
        with self.path.open("a",encoding="utf8") as stream:
            stream.write(json.dumps(row,ensure_ascii=True)+"\n")
            stream.flush()
            os.fsync(stream.fileno())

    def forward(self,name,i,q):
        payload=wire(q)
        reserve=PRICE[0]*(len(payload)+8192)+OUT*PRICE[2]
        assert not self.blocked and (name,i) not in self.seen
        if self.used+reserve>BUDGET or self.calls>=MAX_CALLS:
            raise RuntimeError("admission stop before forwarding")
        self.seen.add((name,i))
        sid=self.keys.setdefault(name,"focus-recall-"+secrets.token_hex(16))
        tag=dict(name=name,index=i,wire=digest(payload),size=len(payload),session=digest(sid))
        self.log(dict(tag,state="reserved",reserve=reserve,time=int(time())))
        self.blocked=True
        self.calls+=1
        started=monotonic()
        conn=http.client.HTTPConnection("127.0.0.1",PORT,timeout=150)
        try:
            conn.request("POST","/v1/responses",payload,{"Content-Type":"application/json",
                         "x-magpie-session":sid,"x-opencode-session":sid,"User-Agent":"focus-agent-benchmark/1.0"})
            res=conn.getresponse()
            data=res.read()
            request=res.headers.get("x-request-id")
            if res.status!=200:
                raise RuntimeError(f"gateway HTTP {res.status}")
            row=parse(data)
        except Exception as exc:
            self.log(dict(tag,state="unknown",failure=type(exc).__name__,status=getattr(locals().get("res"),"status",None)))
            raise RuntimeError("unsettled gateway attempt, stopped") from None
        finally:
            conn.close()
        self.used+=row["price_upper"]
        self.log(dict(tag,**row,state="reported",elapsed_ms=round(1000*(monotonic()-started)),
                      request=digest(request) if request else None))
        assert row["model"] in (MODEL,SERVED) and row["price_upper"]<=reserve and self.used<=BUDGET
        self.blocked=False
        return data


def supplier():
    raw=subprocess.run(["magpie.com","usage","--csv","--provider",PROVIDER,"--last","3h"],
                       capture_output=True,check=True,timeout=60).stdout
    return list(csv.DictReader(raw.decode("utf-8-sig").splitlines()))


def settle(receipt,rows):
    assert receipt["state"]=="reported"
    matches=[v for v in rows if (v["response_id"] and digest(v["response_id"])==receipt["response"])
             or (v["request_id"] and digest(v["request_id"])==receipt["request"])]
    item,=matches
    assert item["status"]=="200" and item["rejected"]=="false" and item["swapped"]=="false"
    assert item["requested_model"]==MODEL and item["served_model"]==SERVED and item["provider"]==PROVIDER
    assert item["endpoint"]=="/v1/responses"
    n,c,w,g=(int(item[k] or 0) for k in ("input_tokens","cache_read_tokens","cache_write_tokens","output_tokens"))
    assert n+c+w==receipt["input"] and g==receipt["output"]
    assert receipt["cached"] is None or c==receipt["cached"]
    amount=Decimal(item["cost_usd"])
    assert abs(amount*10**9-receipt["price_upper"])<=1000
    return dict(fresh=n,cached=c,write=w,output=g,input=n+c+w,usd=str(amount),
                served=item["served_model"],provider=item["provider"],rejected=False,swapped=False,
                request=digest(item["request_id"]),response=digest(item["response_id"]),
                tries=item.get("tries"),effort=item.get("effort"),latency_ms=int(item["duration_ms"]))
