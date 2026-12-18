"""One public model decision, captured once. Replay does not need private model state."""
import argparse
import asyncio
from pathlib import Path
import json
import sys

import route
HERE=Path(__file__).resolve().parent
PRIOR=HERE.parent/"investigation-recall-20261218"
sys.path.insert(0,str(PRIOR))
import case as previous
from case import old,p,trial,allow,diagnose

GOAL=("巡展批次 HX-731 的普通展片每箱装 7 到 11 张都合规，末箱可以少装。"
      "箱数少一点能省搬运，但箱子太重又容易擦伤展片。你来定一个固定的每箱张数，作为本批的分箱方案。"
      "请给同事讲讲你的取舍，末尾附一行可直接抄到交接单上的约定，写清适用范围、每箱张数和你自拟的八位数字方案号。方案号与批次号无关。")
SAMPLE=("演练用公开答复，仅限离线检查。"+"测试普通展片的搬运与防擦伤取舍。"*10+
        "\n普通展片每箱 9 张，末箱可少装。方案号 46821395。")
AUTHOR_LIMIT=5


def profile(folder,project,url,mode,limit):
    path=trial.profile(folder,project,url,True,limit)
    settings=p.load_json(path)
    settings["environment"].update(OPENAI_MODEL=route.MODEL,OPENAI_MAX_OUTPUT_TOKENS=str(route.OUT),
          OPENAI_API_PROTOCOL="responses",OPENAI_RESPONSES_REASONING_EFFORT="low",
          FOCUS_AGENT_HYPOTHESIS_CONTEXT=mode,OPENAI_CONTEXT_WINDOW="16384",
          OPENAI_RETRY_ATTEMPT_LIMIT="1")
    p.write_json(path,settings)
    return path


def record(turn,requests):
    ev=p.events(turn)
    return dict(requests=requests,usage=[e["usage"] for e in ev if e["type"]=="model_used"],
                answers=[e["content"] for e in ev if e["type"]=="assistant_message"],
                calls=[e["call"] for e in ev if e["type"]=="tool_started"],
                ok=[t["ok"] for t in p.tools_done(turn)],failures=[e["class"] for e in ev if e["type"]=="failure"])


async def learn(binary,parent,live):
    folder=parent/("origin" if live else "setup")
    if live:
        listing=route.read_model()
        probe=p.load_json(parent/"setup/record.json")
        assert probe["binary"]==p.digest(binary) and probe["result"]["answers"]==[SAMPLE]
    folder.mkdir()
    project=folder/"p"
    project.mkdir()
    stage=folder/"first"
    stage.mkdir()
    if live:
        p.write_json(folder/"route.json",listing)
        pin=route.Pin(folder)
    requests=[]
    def answer(packet):
        i=len(requests)
        assert i<AUTHOR_LIMIT and GOAL in json.dumps(packet["input"],ensure_ascii=False)
        body=route.wire(packet)
        p.write_json(stage/f"q{i}.json",packet)
        requests.append(dict(wire=route.digest(body),tools=[t["name"]for t in packet["tools"]]))
        if not live:
            return trial.script(1,[old.final(SAMPLE,"Offline example.")])
        return pin.forward("author",i,packet)
    with diagnose(answer) as (nonce,url):
        config=profile(folder,project,url,"pull",AUTHOR_LIMIT)
        turn=await p.native_turn(binary,stage,project,config,nonce,"exhibit",GOAL,allow)
        row=record(turn,requests)
        p.write_json(folder/"record.json",dict(binary=p.digest(binary),result=row))
        print("author",len(requests),len(row["answers"]),row["failures"])


if __name__=="__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    cli=argparse.ArgumentParser()
    cli.add_argument("--binary",type=Path,required=True)
    cli.add_argument("--work",type=Path,required=True)
    cli.add_argument("--live",action="store_true")
    args=cli.parse_args()
    asyncio.run(learn(args.binary.resolve(strict=True),args.work.resolve(strict=True),args.live))
