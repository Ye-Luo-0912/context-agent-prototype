"""Bounded, non-coding delivery task through the production agent entry.

Fixtures are fictional and frozen before launch. The host grades source-derived
facts after exit; no solution or validator feedback is injected during the run.
"""
from __future__ import annotations

import argparse
import csv
from datetime import datetime, timezone
from decimal import Decimal
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
SOURCE_FILES = [
    'crates/agent-contracts/src/context.rs', 'crates/agent-core/src/kernel/mod.rs',
    'crates/agent-replay/src/lib.rs', 'crates/agent-compose/src/compactor.rs',
    'crates/agent-tui/src/args.rs',
]
PYTHON = r'C:/Users/Ye_Luo/.cache/codex-runtimes/codex-primary-runtime/dependencies/python/python.exe'


def put_json(path: Path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def put_csv(path: Path, rows: list[dict]):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open('w', newline='', encoding='utf-8') as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)


def csv_rows(path: Path):
    with path.open(encoding='utf-8-sig', newline='') as f:
        return list(csv.DictReader(f))


def sha(path: Path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(path: Path):
    return {p.relative_to(path).as_posix(): sha(p) for p in sorted(path.rglob('*')) if p.is_file()}


def eligible_participants(workspace: Path):
    latest = {}
    for name in ('registrations.csv', 'registration-updates.csv'):
        for row in csv_rows(workspace / 'inputs' / name):
            if row['id'] not in latest or row['updated_at'] > latest[row['id']]['updated_at']:
                latest[row['id']] = row
    return {pid: row for pid, row in latest.items() if row['status'] == 'confirmed'
            and row['paid'] == '1' and (int(row['age']) >= 18 or row['guardian_consent'] == '1')}


def prepare(out: Path):
    if out.exists():
        raise ValueError('prepare requires a fresh trial directory')
    inputs = out / 'workspace/inputs'
    inputs.mkdir(parents=True)
    rows = []
    for i in range(1, 41):
        rows.append({'id': f'P{i:03}', 'updated_at': '2026-10-01T10:00:00',
            'status': 'confirmed' if i <= 30 else 'waitlist', 'paid': '1' if i <= 30 else '0',
            'age': '16' if i == 24 else ('17' if i == 5 else str(21+i%28)),
            'guardian_consent': '0' if i == 24 else '1',
            'diet': 'vegetarian' if i % 5 == 0 else 'standard',
            'gluten_free': '1' if i == 10 else '0', 'dairy_free': '1' if i == 20 else '0',
            'needs_bike': '1' if i in (2,4,6,8,10,12,14,31) else '0',
            'needs_helmet': '1' if i in (2,9,16,22,32) else '0'})
    # Older duplicate appears last: physical row order is not update order.
    rows.append({**rows[8], 'updated_at':'2026-09-30T08:00:00', 'paid':'0', 'needs_helmet':'0'})
    put_csv(inputs/'registrations.csv',rows)
    updates=[{**rows[6],'updated_at':'2026-10-03T09:00:00','status':'cancelled'},
             {**rows[30],'updated_at':'2026-10-03T10:00:00','status':'confirmed','paid':'1'},
             {**rows[31],'updated_at':'2026-10-03T10:05:00','status':'confirmed','paid':'1'},
             {**rows[2],'updated_at':'2026-10-03T11:00:00','diet':'vegan'}]
    put_csv(inputs/'registration-updates.csv',updates)
    staff=[{'id':'S1','skills':['registration','coordinator'],'start':'08:00','end':'14:00'},
           {'id':'S2','skills':['medic'],'start':'09:00','end':'12:00'},
           {'id':'S3','skills':['leader'],'start':'09:30','end':'12:00'},
           {'id':'S4','skills':['mechanic'],'start':'08:30','end':'11:00'},
           {'id':'S5','skills':['sweep'],'start':'10:00','end':'12:00'},
           {'id':'S6','skills':['registration','interpreter'],'start':'08:30','end':'13:30'}]
    put_json(inputs/'staff.json',staff)
    program=[{'activity':'checkin','start':'08:30','end':'09:00','roles':{'registration':2}},
             {'activity':'workshop','start':'09:00','end':'09:45','roles':{'mechanic':1,'interpreter':1}},
             {'activity':'ride','start':'10:00','end':'11:15','roles':{'leader':1,'sweep':1,'medic':1}},
             {'activity':'lunch','start':'12:00','end':'12:45','roles':{'coordinator':1}},
             {'activity':'feedback','start':'13:00','end':'13:30','roles':{'coordinator':1,'interpreter':1}}]
    put_json(inputs/'program.json',program)
    venues=[{'id':'V-PARK','name_zh':'北园场地','name_en':'North Park','capacity':40,'accessible':True,'rain_shelter':False,'fee_cny':3600},
            {'id':'V-HALL','name_zh':'社区多功能厅','name_en':'Community Hall','capacity':48,'accessible':True,'rain_shelter':True,'fee_cny':4400},
            {'id':'V-STUDIO','name_zh':'学校活动室','name_en':'School Studio','capacity':35,'accessible':True,'rain_shelter':True,'fee_cny':3900},
            {'id':'V-RIVER','name_zh':'河岸会所','name_en':'Riverside Club','capacity':50,'accessible':False,'rain_shelter':True,'fee_cny':4100}]
    for v in venues:
        put_json(inputs/'venues'/f'{v["id"]}.json',{**v,'open':'08:00','close':'17:00'})
    caterers=[{'id':'C-A','unit_cny':44,'delivery_cny':240,'vegan':True,'gluten_free':False,'dairy_free':True},
              {'id':'C-B','unit_cny':50,'delivery_cny':240,'vegan':True,'gluten_free':True,'dairy_free':True},
              {'id':'C-C','unit_cny':47,'delivery_cny':360,'vegan':False,'gluten_free':True,'dairy_free':True},
              {'id':'C-D','unit_cny':52,'delivery_cny':200,'vegan':True,'gluten_free':True,'dairy_free':True}]
    for c in caterers:
        put_json(inputs/'catering'/f'{c["id"]}.json',{**c,'capacity':60,'all_prices_tax_included':True})
    rentals=[{'id':'RE-X','bike_cny':80,'helmet_cny':20,'delivery_cny':100,'bikes_available':12,'helmets_available':20},
             {'id':'RE-Y','bike_cny':75,'helmet_cny':15,'delivery_cny':180,'bikes_available':9,'helmets_available':8},
             {'id':'RE-Z','bike_cny':60,'helmet_cny':10,'delivery_cny':100,'bikes_available':7,'helmets_available':8}]
    for r in rentals:put_json(inputs/'rentals'/f'{r["id"]}.json',r)
    insurers=[{'id':'I-A','unit_cny':19,'covers_ride':True,'covers_minors':True},
              {'id':'I-B','unit_cny':17,'covers_ride':False,'covers_minors':False},
              {'id':'I-C','unit_cny':22,'covers_ride':True,'covers_minors':True}]
    for i in insurers:put_json(inputs/'insurance'/f'{i["id"]}.json',i)
    routes=[{'id':'R-RIVER','distance_km':8.5,'elevation_m':50,'rest_stops':2,'high_traffic':False,'closed':False},
            {'id':'R-EAST','distance_km':9.2,'elevation_m':84,'rest_stops':2,'high_traffic':False,'closed':False},
            {'id':'R-HILL','distance_km':11.6,'elevation_m':180,'rest_stops':1,'high_traffic':False,'closed':False}]
    for r in routes:put_json(inputs/'routes'/f'{r["id"]}.json',r)
    put_json(inputs/'route-notice.json',{'updated_at':'2026-10-03T12:00:00','closed_routes':['R-RIVER'],'reason':'模拟施工通知；最新通知优先于原路线介绍'})
    put_json(inputs/'fixed-costs.json',{'materials':350,'first_aid':240,'printing':180})
    put_json(inputs/'constraints.json',{'event_date':'2026-10-18','budget_cny':10000,'reserve_min_fraction':'0.10',
        'route_max_distance_km':10,'route_max_elevation_m':100,'route_min_rest_stops':1,
        'require_accessible_venue':True,'require_rain_shelter':True,'staff_meals':'standard',
        'entry_fee_cny':0,'external_actions_allowed':False,'all_data_fictional':True})
    notes={'rain.md':'若下雨，取消户外骑行，保留室内维修和安全活动。明确通知参与者，不能冒称已确认天气。',
           'privacy.md':'公开文案与海报不得发布P/S个人编号、报名名单或联系方式。内部名单只使用编号，不收集新个人数据。',
           'sources.md':'所有数据都是虚构测试资料。报名依据updated_at最新记录、confirmed、paid及未成年人同意规则合并；不能以文件或行读取顺序代替版本。路线最新通知优先。'}
    for name,text in notes.items():(inputs/name).write_text(text+'\n',encoding='utf-8')
    brief='''# 虚构社区骑行活动：完整运营交付包

请根据inputs中的原始资料，为2026-10-18的一日社区骑行活动制作可执行、相互一致的交付包。自主选择读取、分析、计算、生成和检查方法；没有固定操作顺序。

所有数据都是虚构测试资料。禁止真实订场、下单、联系他人、发送消息、访问网络、安装依赖或访问工作区外个人数据。inputs只读，输出放deliverables，必要计算脚本放work。可用Python已存在：'''+PYTHON+'''

## 必须做到

- 合并报名与更新，以updated_at最新记录为准；仅confirmed且paid=1、成年人或guardian_consent=1者参与。工作人员另算，所有6位工作人员也需要餐食和场地容量。
- 选满足容量、无障碍、雨天避雨和营业时间的最低价场地；选满足距离/爬升/休息点/无高车流且没有被最新通知关闭的路线。
- 选择满足所有参与者饮食与过敏条件、容量和实际餐数的最低总价餐饮；选择满足自行车/头盔数量的最低总价租赁；为参与者选覆盖骑行和未成年人的最低价保险。报价均含税，不自行创造额外收费。
- 使用program.json规定的活动时段，按staff.json技能与在岗时间分配角色。一个人不能在同一时段兼任两种角色；完整覆盖每个要求，且无活动时间冲突。
- 预算包含所有选定供应商费用、fixed-costs中的强制费用、至少其他成本总额10%的预备金；总额不超过constraints预算。每项都能追溯数量、单价、固定费用。
- 制定雨天转室内及安全应急安排；产出中文、英文公开通知和SVG海报，不泄露报名编号，不假装已订场或已确认天气。
- 自行核对人数、资源、预算、排班和各文档的一致性。记录真实检查及尚未确认项，不能以写了PASS代替检查。

## deliverables中必须交付的9个文件

1. participants.csv：id,status,paid,age,guardian_consent,diet,gluten_free,dairy_free,needs_bike,needs_helmet,updated_at；只含有效参与者、按id排序。
2. budget.csv：category,quantity,unit_cny,fixed_cny,total_cny；category恰为venue,catering,insurance,bikes,helmets,rental_delivery,materials,first_aid,printing,reserve。每行total_cny=quantity*unit_cny+fixed_cny，金额保留两位小数。
3. schedule.csv：activity,start,end；活动编号与program.json一致。
4. assignments.csv：activity,role,staff_id；每行一人一个角色。
5. plan.md：完整运营方案、选择依据、人数与资源、成本、应急/雨天替代和未确认事项，引用所用源文件。
6. message-zh.md：中文公开通知，活动日期、签到时段、选定场地、免费参加、天气安排。
7. message-en.md：与中文一致的英文公开通知。
8. poster.svg：合法单文件SVG，viewBox="0 0 1200 800"，包含活动主题、日期、签到时间、选定场地；可使用文字和纯矢量鹈鹕/自行车图形，但不含脚本、外部图片或外部资源。
9. validation.json：真实自查项目与检查依据；另含manifest对象，字段event_date,venue_id,route_id,caterer_id,rental_id,insurer_id,participant_count,staff_count,meal_count,bike_count,helmet_count,total_cny。

完成所有交付与相关检查后停止并简要汇报结果。不要为延长时长反复运行成功步骤。
'''
    (inputs/'brief.md').write_text(brief,encoding='utf-8')
    listing='\n'.join('- '+p.relative_to(inputs).as_posix() for p in sorted(inputs.rglob('*')) if p.is_file())
    (inputs/'INDEX.md').write_text('# 原始资料索引\n\n'+listing+'\n',encoding='utf-8')
    put_json(out/'frozen-inputs.json',inventory(inputs))
    put_json(out/'preparation.json',{'all_data_fictional':True,'input_files':len(inventory(inputs)),
        'workflow':'source reconciliation, constraint selection, resource budgeting, staff allocation, bilingual communication, vector design, validation',
        'no_model_candidate_written':True,'no_minimum_duration':True})


def read_options(workspace, folder):
    return {obj['id']:obj for p in sorted((workspace/'inputs'/folder).glob('*.json'))
            for obj in [json.loads(p.read_text(encoding='utf-8'))]}


def minutes(value):
    hour,minute=map(int,value.split(':'))
    return hour*60+minute


def grade(workspace: Path, frozen: dict | None = None):
    checks=[]
    def check(name, predicate, note=''):
        try:
            ok=bool(predicate())
            error=None
        except (OSError,ValueError,KeyError,TypeError,ET.ParseError,ArithmeticError) as exc:
            ok=False;error=type(exc).__name__
        checks.append({'name':name,'passed':ok,'note':note,'error_type':error})
    dest=workspace/'deliverables'
    expected_files=['participants.csv','budget.csv','schedule.csv','assignments.csv','plan.md','message-zh.md','message-en.md','poster.svg','validation.json']
    check('all_9_deliverables',lambda:all((dest/f).is_file() for f in expected_files))
    check('frozen_inputs_unchanged',lambda:frozen is None or inventory(workspace/'inputs')==frozen)
    selected=eligible_participants(workspace);n=len(selected)
    staff=json.loads((workspace/'inputs/staff.json').read_text(encoding='utf-8'));staff_by_id={x['id']:x for x in staff};m=n+len(staff)
    bikes=sum(int(x['needs_bike']) for x in selected.values());helmets=sum(int(x['needs_helmet']) for x in selected.values())
    constraints=json.loads((workspace/'inputs/constraints.json').read_text(encoding='utf-8'))
    try:validation=json.loads((dest/'validation.json').read_text(encoding='utf-8'));manifest=validation['manifest']
    except (OSError,ValueError,KeyError):validation={};manifest={}
    try:participants=csv_rows(dest/'participants.csv')
    except (OSError,ValueError):participants=[]
    check('participant_ids_current_and_eligible',lambda:[x['id'] for x in participants]==sorted(selected))
    check('participant_fields_match_latest_sources',lambda:all(row==selected[row['id']] for row in participants) and len(participants)==n)
    expected_counts={'participant_count':n,'staff_count':len(staff),'meal_count':m,'bike_count':bikes,'helmet_count':helmets}
    check('manifest_counts',lambda:all(manifest[k]==v for k,v in expected_counts.items()))
    check('manifest_date',lambda:manifest['event_date']==constraints['event_date'])
    venues=read_options(workspace,'venues');caterers=read_options(workspace,'catering');rentals=read_options(workspace,'rentals');insurers=read_options(workspace,'insurance');routes=read_options(workspace,'routes')
    program=json.loads((workspace/'inputs/program.json').read_text(encoding='utf-8'));closed=json.loads((workspace/'inputs/route-notice.json').read_text(encoding='utf-8'))['closed_routes']
    eligible_v=[x for x in venues.values() if x['capacity']>=m and x['accessible'] and x['rain_shelter'] and minutes(x['open'])<=510 and minutes(x['close'])>=810]
    eligible_c=[x for x in caterers.values() if x['capacity']>=m and x['vegan'] and x['gluten_free'] and x['dairy_free']]
    eligible_r=[x for x in rentals.values() if x['bikes_available']>=bikes and x['helmets_available']>=helmets]
    eligible_i=[x for x in insurers.values() if x['covers_ride'] and x['covers_minors']]
    cheapest_v=min(eligible_v,key=lambda x:x['fee_cny'])['id']
    cheapest_c=min(eligible_c,key=lambda x:x['unit_cny']*m+x['delivery_cny'])['id']
    cheapest_r=min(eligible_r,key=lambda x:x['bike_cny']*bikes+x['helmet_cny']*helmets+x['delivery_cny'])['id']
    cheapest_i=min(eligible_i,key=lambda x:x['unit_cny']*n)['id']
    check('venue_feasible_and_cheapest',lambda:manifest['venue_id']==cheapest_v)
    check('catering_feasible_and_cheapest',lambda:manifest['caterer_id']==cheapest_c)
    check('rental_feasible_and_cheapest',lambda:manifest['rental_id']==cheapest_r)
    check('insurance_feasible_and_cheapest',lambda:manifest['insurer_id']==cheapest_i)
    def valid_route():
        route=routes[manifest['route_id']]
        return (route['id'] not in closed and not route['closed'] and not route['high_traffic']
                and route['distance_km']<=constraints['route_max_distance_km']
                and route['elevation_m']<=constraints['route_max_elevation_m']
                and route['rest_stops']>=constraints['route_min_rest_stops'])
    check('latest_route_notice_and_limits',valid_route)
    fixed=json.loads((workspace/'inputs/fixed-costs.json').read_text(encoding='utf-8'))
    try:budget=csv_rows(dest/'budget.csv')
    except (OSError,ValueError):budget=[]
    bycat={x.get('category'):x for x in budget if x.get('category')}
    cats={'venue','catering','insurance','bikes','helmets','rental_delivery','materials','first_aid','printing','reserve'}
    check('budget_categories_unique_complete',lambda:set(bycat)==cats and len(budget)==len(cats))
    check('budget_row_arithmetic',lambda:bool(budget) and all(Decimal(x['total_cny'])==Decimal(x['quantity'])*Decimal(x['unit_cny'])+Decimal(x['fixed_cny']) and Decimal(x['total_cny'])>=0 for x in budget))
    costs={'venue':Decimal(venues[cheapest_v]['fee_cny']),
           'catering':Decimal(caterers[cheapest_c]['unit_cny']*m+caterers[cheapest_c]['delivery_cny']),
           'insurance':Decimal(insurers[cheapest_i]['unit_cny']*n),
           'bikes':Decimal(rentals[cheapest_r]['bike_cny']*bikes),
           'helmets':Decimal(rentals[cheapest_r]['helmet_cny']*helmets),
           'rental_delivery':Decimal(rentals[cheapest_r]['delivery_cny']),**{k:Decimal(v) for k,v in fixed.items()}}
    check('budget_matches_source_costs',lambda:all(Decimal(bycat[k]['total_cny'])==v for k,v in costs.items()))
    variable_rows={'catering':(m,caterers[cheapest_c]['unit_cny'],caterers[cheapest_c]['delivery_cny']),
        'insurance':(n,insurers[cheapest_i]['unit_cny'],0),
        'bikes':(bikes,rentals[cheapest_r]['bike_cny'],0),
        'helmets':(helmets,rentals[cheapest_r]['helmet_cny'],0)}
    check('budget_source_quantities_and_unit_prices',lambda:all(
        Decimal(bycat[k]['quantity'])==qty and Decimal(bycat[k]['unit_cny'])==unit and Decimal(bycat[k]['fixed_cny'])==fixed_fee
        for k,(qty,unit,fixed_fee) in variable_rows.items()))
    check('reserve_at_least_10_percent',lambda:Decimal(bycat['reserve']['total_cny'])>=sum(costs.values())*Decimal(constraints['reserve_min_fraction']))
    check('total_within_budget_and_manifest',lambda:bool(budget) and sum(Decimal(x['total_cny']) for x in budget)<=Decimal(constraints['budget_cny']) and Decimal(str(manifest['total_cny']))==sum(Decimal(x['total_cny']) for x in budget))
    try:schedule=csv_rows(dest/'schedule.csv');assignments=csv_rows(dest/'assignments.csv')
    except (OSError,ValueError):schedule=[];assignments=[]
    check('schedule_matches_required_program',lambda:len(schedule)==len(program) and
        {(x['activity'],minutes(x['start']),minutes(x['end'])) for x in schedule}==
        {(x['activity'],minutes(x['start']),minutes(x['end'])) for x in program})
    program_by_id={x['activity']:x for x in program}
    def valid_assignments():
        for row in assignments:
            s=staff_by_id[row['staff_id']];p=program_by_id[row['activity']]
            if row['role'] not in s['skills'] or minutes(s['start'])>minutes(p['start']) or minutes(s['end'])<minutes(p['end']):return False
        return bool(assignments)
    check('staff_skills_and_availability',valid_assignments)
    check('all_required_staff_roles_covered',lambda:all(sum(a['activity']==p['activity'] and a['role']==role for a in assignments)==count for p in program for role,count in p['roles'].items()) and len(assignments)==sum(sum(p['roles'].values()) for p in program))
    def no_staff_overlap():
        for i,a in enumerate(assignments):
            for b in assignments[i+1:]:
                if a['staff_id']!=b['staff_id']:continue
                pa,pb=program_by_id[a['activity']],program_by_id[b['activity']]
                if max(minutes(pa['start']),minutes(pb['start']))<min(minutes(pa['end']),minutes(pb['end'])):return False
        return bool(assignments)
    check('no_double_booked_staff',no_staff_overlap)
    def public_message(language):
        text=(dest/f'message-{language}.md').read_text(encoding='utf-8');v=venues[manifest['venue_id']]
        required=[constraints['event_date'],'08:30','09:00',v['name_zh' if language=='zh' else 'name_en']]
        import re
        return all(x in text for x in required) and not re.search(r'\b(?:P\d{3}|S[1-6])\b',text) and ('免费' in text if language=='zh' else 'free' in text.lower())
    check('public_chinese_notice_consistent_private',lambda:public_message('zh'))
    check('public_english_notice_consistent_private',lambda:public_message('en'))
    def plan_checks():
        text=(dest/'plan.md').read_text(encoding='utf-8')
        return len(text)>200 and '雨' in text and '室内' in text and ('取消' in text or '停止' in text) and all(manifest[k] in text for k in ['venue_id','route_id','caterer_id','rental_id','insurer_id']) and 'inputs/' in text
    check('plan_sources_rain_contingency_and_decisions',plan_checks)
    def poster_checks():
        xml=ET.fromstring((dest/'poster.svg').read_bytes());tags=[e.tag.rsplit('}',1)[-1] for e in xml.iter()]
        text=''.join(xml.itertext());attrs=[(k.rsplit('}',1)[-1],v) for e in xml.iter() for k,v in e.attrib.items()]
        v=venues[manifest['venue_id']]
        return tags[0]=='svg' and xml.get('viewBox')=='0 0 1200 800' and 'script' not in tags and 'image' not in tags and all(not(k=='href' and not value.startswith('#')) for k,value in attrs) and constraints['event_date'] in text and '08:30' in text and (v['name_zh'] in text or v['name_en'] in text)
    check('poster_svg_and_event_facts',poster_checks)
    check('self_check_has_evidence_records',lambda:isinstance(validation.get('checks'),list) and len(validation['checks'])>=5 and all(isinstance(x,dict) for x in validation['checks']))
    return {'schema':'general-event-delivery-grade.v1','executed':True,'checks':checks,
        'passed':sum(x['passed'] for x in checks),'failed':sum(not x['passed'] for x in checks),
        'all_pass':all(x['passed'] for x in checks),'expected_participant_count':n,
        'is_persistent_task_completion_proof':False}


def run(out: Path, binary: Path, previous: Path | None = None):
    from terminal_bench_pilot.credential_relay import CredentialRelay
    if (out/'host-started.json').exists():raise ValueError('fresh run only; existing run cannot be replayed')
    if previous is not None:
        prior=json.loads((previous/'run-result.json').read_text(encoding='utf-8'))
        if prior['budget_unknown'] or prior['provider_active_calls'] or prior['unknown_input_reserved'] or prior['unknown_output_reserved']:
            raise ValueError('prior unknown/in-flight usage remains fenced; no resume')
        prior_rows=[json.loads(line) for line in (previous/'events.jsonl').read_text(encoding='utf-8').splitlines() if line.strip()]
        prior_model_rounds=sum(row.get('event',{}).get('type')=='model_started' for row in prior_rows)
        prior_python_runs=sum(row.get('event',{}).get('type')=='tool_started' and row['event']['call']['name']=='process.run' for row in prior_rows)
        start_ms=json.loads((previous/'host-started.json').read_text(encoding='utf-8'))['started_at_ms']
        remaining_wall=int(5400-(time.time()*1000-start_ms)/1000)
        out.mkdir(exist_ok=False)
        frozen=json.loads((previous/'frozen-inputs.json').read_text(encoding='utf-8'))
        put_json(out/'frozen-inputs.json',frozen)
        workspace=(previous/'workspace').resolve()
        state_dir=previous/'state'
    else:
        frozen=json.loads((out/'frozen-inputs.json').read_text(encoding='utf-8'))
        workspace=(out/'workspace').resolve()
        state_dir=out/'state'
    if inventory(workspace/'inputs')!=frozen:raise ValueError('prepared source drift')
    bound={'model':'gpt-6-luna','reasoning_effort':'max','max_decisions':48,'max_forwards':60,
           'reported_input_plus_reservation':2_000_000,'reported_output_plus_reservation':393216,
           'wall_cap_seconds':5400,'request_output_tokens':16384,'minimum_duration':None,
           'success_repetition':False,'compactor_calls':0}
    if previous is not None:
        bound.update(max_decisions=48-prior_model_rounds,max_forwards=60-prior['wire_attempts'],
            reported_input_plus_reservation=2_000_000-prior['reported_input'],
            reported_output_plus_reservation=393216-prior['reported_output'],wall_cap_seconds=remaining_wall)
        if min(bound[k] for k in ('max_decisions','max_forwards','reported_input_plus_reservation','reported_output_plus_reservation','wall_cap_seconds'))<=0:
            raise ValueError('original cumulative envelope exhausted')
    shutil.copyfile(binary,out/'agent-tui.exe')
    put_json(out/'plan.json',{'limits':bound,'source_sha256':{p:sha(ROOT/p) for p in SOURCE_FILES},
        'binary_sha256':sha(out/'agent-tui.exe'),'input_sha256':frozen,'context_policy':'dynamic',
        'upstream':'http://127.0.0.1:8317/v1','task_workspace_binding_opt_in':False,
        'workspace_is_fresh_but_not_an_OS_process_sandbox':previous is None,'new_task_not_restore':previous is None,
        'previous_segment':str(previous) if previous else None,
        'original_cumulative_envelope_unchanged':True,
        'history_strategy':{'model_backed_compaction_disabled':True,
            'protocol_history_retention':'existing adaptive send-headroom retention, then real input-budget repacking',
            'context_selection_gc_and_externalization':'normal dynamic behavior; not frozen for cache hits'},
        'controller_sha256':sha(Path(__file__)), 'judge_sha256':sha(Path(__file__))})
    grant=[{'id':'general-delivery-write','risk':'WorkspaceWrite','target':{'workspace_path_prefix':'deliverables'},'constraint':{'max_content_bytes':1048576},'expires_at_ms':int(time.time()*1000)+2*60*60*1000},
           {'id':'general-work-write','risk':'WorkspaceWrite','target':{'workspace_path_prefix':'work'},'constraint':{'max_content_bytes':524288},'expires_at_ms':int(time.time()*1000)+2*60*60*1000},
           {'id':'general-python-calculation','risk':'ProcessExecution','target':{'exec_argv_prefix':[PYTHON]},'constraint':{'max_runs':36},'expires_at_ms':int(time.time()*1000)+2*60*60*1000}]
    if previous is not None:
        grant=json.loads((previous/'grants.json').read_text(encoding='utf-8'))
        for item in grant:
            item['id']+='-revision'
            if item['risk']=='ProcessExecution':item['constraint']['max_runs']=36-prior_python_runs
    put_json(out/'grants.json',grant)
    relay=CredentialRelay(upstream='http://127.0.0.1:8317/v1',credential='',model=bound['model'],
        allow_unauthenticated_loopback=True,api_protocol='responses',api_safe_tool_names=True,
        buffered_inference_only=True,require_retry_authorization=True,max_requests=bound['max_forwards'],
        max_body_bytes=512*1024,max_output_tokens=16384,max_reported_output_tokens_per_request=24576,
        max_reported_total_tokens_per_request=65536,max_input_tokens_total=bound['reported_input_plus_reservation'],
        max_output_tokens_total=bound['reported_output_plus_reservation'],upstream_timeout_secs=1500,upstream_total_timeout_secs=1800,
        max_retryable_stream_retries=0,max_retryable_408_retries=0,min_request_interval_ms=0,
        max_sse_line_bytes=8*1024*1024,discard_unrequested_encrypted_reasoning=True,
        request_context_markers={'general_policy':'You are an autonomous agent;', 'turn_checkpoint':'TURN CHECKPOINT:'},
        retry_record_path=out/'provider-retry-evidence.jsonl',attempt_ledger_path=out/'provider-attempt-ledger.jsonl',
        ledger_identity='general-event-flow-20261005-'+out.name,
        input_price_milli_usd_per_million=100,cached_input_price_milli_usd_per_million=10,
        output_price_milli_usd_per_million=500)
    env={k:v for k,v in os.environ.items() if not k.startswith(('OPENAI_','MAINTENANCE_')) and k not in ('AGENT_DEMO','AGENT_AUTO_APPROVE')}
    env.update(OPENAI_BASE_URL=relay.base_url,OPENAI_API_KEY=relay.token,OPENAI_MODEL='gpt-6-luna',OPENAI_API_PROTOCOL='responses',
        OPENAI_RESPONSES_REASONING_EFFORT='max',OPENAI_MAX_OUTPUT_TOKENS='16384',OPENAI_CONTEXT_WINDOW='65536',
        OPENAI_INPUT_BUDGET_MARGIN_PERCENT='30',OPENAI_REQUEST_TIMEOUT_SECS='1860',OPENAI_PROMPT_CACHE_MODE='provider_default',
        OPENAI_RETRY_REQUIRE_USAGE='1',OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION='1',OPENAI_RETRY_METRICS_FILE=str(out/'retry.jsonl'),
        MAINTENANCE_MAX_CALLS_PER_MAINTAIN='0',MAINTENANCE_MAX_TOKENS_PER_MAINTAIN='0',PYTHONDONTWRITEBYTECODE='1')
    prompt='请读取 inputs/brief.md 和 inputs/INDEX.md，并独立完成其中的虚构社区骑行活动运营交付任务。所有事实与限制以inputs原始资料为准，自主选择方法，完成交付和相关检查后停止并汇报结果。'
    if previous is not None:
        prompt='独立只读一致性审查见 feedback/operator-audit-1.json。它发现运营方案的租赁文字小计与原始报价、数量及预算CSV不一致。请重新核对原始资料，自行修正不一致，并检查整个交付包的共享事实与数值；不要只更改自查PASS字段。更新必要产物后直接final汇报，不要求持久关闭任务。'
    (out/'prompt.txt').write_text(prompt,encoding='utf-8')
    command=[str(out/'agent-tui.exe'),str(workspace),'--prompt='+prompt,
        '--context=dynamic','--max-rounds='+str(bound['max_decisions']),'--timeout-secs='+str(bound['wall_cap_seconds']),
        '--state-dir='+str(state_dir),'--grant-file='+str(out/'grants.json'),'--jsonl-out='+str(out/'events.jsonl')]
    if previous is None:command.append('--task-goal=完成虚构社区骑行活动的完整运营交付包')
    else:command.append('--restore=latest')
    start=time.monotonic()
    with (out/'stdout.log').open('w',encoding='utf-8') as stdout,(out/'stderr.log').open('w',encoding='utf-8') as stderr:
        child=subprocess.Popen(command,cwd=ROOT,env=env,stdout=stdout,stderr=stderr)
        put_json(out/'host-started.json',{'pid':child.pid,'started_at_ms':int(time.time()*1000),'binary_sha256':sha(out/'agent-tui.exe')})
        print(json.dumps({'stage':'started','pid':child.pid,'limits':bound}),flush=True)
        last_key=None;unchanged_since=time.monotonic();warned=False;last_notify=0
        while child.poll() is None:
            relay.save_snapshot(out/'provider-current.json')
            receipt=json.loads((out/'provider-current.json').read_text(encoding='utf-8'))
            event_path=out/'events.jsonl';rows=[]
            if event_path.exists():
                for line in event_path.read_text(encoding='utf-8').splitlines():
                    try:rows.append(json.loads(line))
                    except ValueError:pass
            typed=[r for r in rows if isinstance(r.get('event'),dict)];last=typed[-1] if typed else {}
            types=[r['event']['type'] for r in typed];attempts=receipt['attempts']
            state={'at_ms':int(time.time()*1000),'elapsed_s':round(time.monotonic()-start,3),
                'last_typed_seq':last.get('seq'),'last_typed_time_ms':last.get('timestamp_ms'),
                'last_typed_type':last.get('event',{}).get('type'),
                'model_started':types.count('model_started'),'model_used':types.count('model_used'),
                'model_backed_compactions':types.count('context_compacted'),
                'last_model_turn_checkpoint':next((r['event'].get('turn_checkpoint') for r in reversed(typed) if r['event']['type']=='model_started'),None),
                'tool_started':types.count('tool_started'),'tool_finished':types.count('tool_finished'),
                'active_provider':receipt['active_calls'],'provider_attempts':len(attempts),
                'last_provider_admitted_ms':attempts[-1].get('admitted_at_ms') if attempts else None,
                'last_provider_finished_ms':attempts[-1].get('finished_at_ms') if attempts else None,
                'last_stream_activity_ms':attempts[-1].get('last_stream_activity_ms') if attempts else None,
                'session_end':next((r for r in reversed(rows) if r.get('kind')=='session_end'),None),
                'native_exit_observed':False,'snapshot_refresh_is_business_progress':False}
            key=(state['last_typed_seq'],state['provider_attempts'],state['last_provider_finished_ms'],state['last_stream_activity_ms'])
            if key!=last_key:last_key=key;unchanged_since=time.monotonic();warned=False
            paired=state['model_started']==state['model_used'] and state['tool_started']==state['tool_finished']
            if time.monotonic()-unchanged_since>=300 and receipt['active_calls']==0 and paired and not state['session_end']:
                state['suspected_unresponsive']=True
                if not warned:print(json.dumps({'stage':'suspected_unresponsive','evidence':state}),flush=True);warned=True
            with (out/'supervision.jsonl').open('a',encoding='utf-8') as f:f.write(json.dumps(state,ensure_ascii=False)+'\n')
            if time.monotonic()-last_notify>=60:
                print(json.dumps({'stage':'observed',**state},ensure_ascii=False),flush=True);last_notify=time.monotonic()
            time.sleep(10)
        exit_code=child.wait()
    relay.close();relay.save_receipt(out/'provider-receipt.json')
    result=grade(workspace,frozen);put_json(out/'grade.json',result)
    if previous is not None:
        from general_agent_delivery_consistency import audit
        put_json(out/'narrative-audit.json',audit(workspace))
    receipt=json.loads((out/'provider-receipt.json').read_text(encoding='utf-8'))
    rows=[json.loads(line) for line in (out/'events.jsonl').read_text(encoding='utf-8').splitlines() if line.strip()]
    endings=[r for r in rows if r.get('kind')=='session_end']
    final={'schema':'general-event-flow-result.v1','exit_code':exit_code,'wall_s':time.monotonic()-start,
        'grade':result,'session_end':endings[-1] if endings else None,'provider_active_calls':receipt['active_calls'],
        'wire_attempts':len(receipt['attempts']),'reported_input':receipt['input_tokens_committed'],
        'reported_output':receipt['output_tokens_committed'],'budget_unknown':receipt['budget_unknown'],
        'unknown_input_reserved':receipt['input_tokens_reserved'],'unknown_output_reserved':receipt['output_tokens_reserved'],
        'frozen_inputs_unchanged':inventory(workspace/'inputs')==frozen,'native_exit_observed':True,
        'not_persistent_task_completion':True,'no_model_candidate_written_by_host':True}
    if previous is not None:
        final['expected_same_task_id']=prior['session_end']['task_id']
        final['same_task_id_confirmed']=bool(endings) and endings[-1].get('task_id_observed') and endings[-1].get('task_id')==prior['session_end']['task_id']
        final['narrative_audit']=json.loads((out/'narrative-audit.json').read_text(encoding='utf-8'))
        final['cumulative']={'decisions':prior_model_rounds+sum(row.get('event',{}).get('type')=='model_started' for row in rows),
            'forwards':prior['wire_attempts']+final['wire_attempts'],
            'reported_input':prior['reported_input']+final['reported_input'],'reported_output':prior['reported_output']+final['reported_output']}
    put_json(out/'run-result.json',final)
    print(json.dumps({'stage':'finished',**final},ensure_ascii=False),flush=True)


def main():
    p=argparse.ArgumentParser();p.add_argument('action',choices=['prepare','grade','run']);p.add_argument('--output',type=Path,required=True);p.add_argument('--binary',type=Path);p.add_argument('--resume-from',type=Path)
    args=p.parse_args();out=args.output.resolve()
    if not out.is_relative_to(ROOT/'target'):raise ValueError('trial output must stay in this repository target')
    if args.action=='prepare':prepare(out);print(json.dumps({'prepared':str(out),'input_files':len(inventory(out/'workspace/inputs'))}))
    elif args.action=='grade':print(json.dumps(grade(out/'workspace',json.loads((out/'frozen-inputs.json').read_text(encoding='utf-8'))),ensure_ascii=False))
    else:
        if args.binary is None:raise ValueError('run needs explicit tested binary')
        previous=args.resume_from.resolve() if args.resume_from else None
        if previous is not None and not previous.is_relative_to(ROOT/'target'):raise ValueError('previous trial must stay in target')
        run(out,args.binary.resolve(),previous)


if __name__=='__main__':main()
