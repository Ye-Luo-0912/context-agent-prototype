"""Offline audit of the reservation stop. No provider or credential access."""
import json
from unittest.mock import patch

from case import CAP, START, OUTPUT, old, read_ledger, trial, p, metered
from inspect_recall import verify_charges, native_matches
from live_recall import prior_totals

NAME="keep-reference"
FROZEN="51d0219ca4282ddc80647892dcc4bd5a797e5cbf8cafca8819d00344f5bd3fce"
REQUESTS=("f41080d9f09810380bb09dc311625f57f92ef5bb530d8ded5f5b573eba8ab1c8",
          "26f97f9223897c979922cffccaae8bb304aadcea97b4b382cdc443e427163996")


def audit(work):
    prior_totals(work)
    root=work/"measured"
    file=root/"ledger.jsonl"
    assert p.digest(file)==FROZEN
    used,charges=verify_charges(file,START,CAP,set())
    assert used==77_447_588 and len(charges)==17
    assert (NAME,1) not in charges and not (root/f"check-{NAME}-1").exists()
    a,b=charges[NAME,0]
    folder=root/NAME/"12"
    paths=[folder/f"q{i}.json" for i in range(2)]
    assert tuple(map(p.digest,paths))==REQUESTS
    before,after=map(p.load_json,paths)
    with patch.object(metered,"MAX_OUT",OUTPUT):
        reserve=(len(metered.encode(after,trial.MODEL,"0"*32))+8192)*100+400*OUTPUT
    assert reserve==2_728_200 and used+reserve>CAP
    ev=[x["event"]["event"] for x in read_ledger(folder/"native.jsonl") if x["kind"]=="event"]
    actual,=[e["call"] for e in ev if e["type"]=="tool_started"]
    done,=[e["output"] for e in ev if e["type"]=="tool_finished"]
    first,blocked=[e["usage"] for e in ev if e["type"]=="model_used"]
    native_matches(before,first,b,a)
    assert blocked["attempt_accounting"]["fully_reported"]==0 and blocked["input_tokens"] is None
    assert not any(e["type"]=="assistant_message" for e in ev)
    call,=[m for m in after["input"] if m.get("type")=="function_call"]
    assert actual["name"]=="search.grep" and call["name"]=="search_grep"
    assert done["ok"] and call["call_id"]==actual["id"]==done["call_id"]
    assert json.loads(call["arguments"])==actual["arguments"]=={"pattern":"VR-582"}
    frames=[dict(type="response.output_item.done",output_index=0,item=call),
            dict(type="response.completed",response={"id":"local_search_replay","usage":b["usage"]})]
    replay="".join("data: "+json.dumps(x)+"\n\n" for x in frames).encode()
    return used,[before,after],replay
