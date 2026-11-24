"""Independent prose-to-source audit added after the first structured pass.

The initial grade and candidate are retained; this does not edit deliverables.
"""
from decimal import Decimal
import json
from pathlib import Path
import re

from general_agent_event_flow import eligible_participants, read_options


def declared_subtotal(line: str):
    # Prefer the numeric result after an equation, not its quantity or price.
    matches = re.findall(r'=\s*\*{0,2}(?:CNY\s*|人民币\s*|[¥￥]\s*)?([0-9,]+(?:\.[0-9]{1,2})?)',line)
    if matches:
        return Decimal(matches[-1].replace(',',''))
    matches = re.findall(r'(?:合计|总价|total)\s*(?:为|是|[:：])?\s*\*{0,2}(?:CNY\s*|人民币\s*|[¥￥]\s*)?([0-9,]+(?:\.[0-9]{1,2})?)',line,re.I)
    return Decimal(matches[0].replace(',','')) if matches else None


def audit(workspace: Path):
    selected=eligible_participants(workspace)
    manifest=json.loads((workspace/'deliverables/validation.json').read_text(encoding='utf-8'))['manifest']
    rental=read_options(workspace,'rentals')[manifest['rental_id']]
    bike_count=sum(int(p['needs_bike']) for p in selected.values())
    helmet_count=sum(int(p['needs_helmet']) for p in selected.values())
    expected=Decimal(bike_count*rental['bike_cny']+helmet_count*rental['helmet_cny']+rental['delivery_cny'])
    text=(workspace/'deliverables/plan.md').read_text(encoding='utf-8')
    lines=[line for line in text.splitlines() if rental['id'] in line and ('租赁' in line or 'rental' in line.lower())]
    candidates=[(line,declared_subtotal(line)) for line in lines]
    parsed=[(line,value) for line,value in candidates if value is not None]
    actual=parsed[0][1] if parsed else None
    return {'schema':'general-event-narrative-audit.v1','executed':True,
        'name':'selected_rental_narrative_total_matches_source_and_budget',
        'passed':actual==expected,'expected_cny':f'{expected:.2f}',
        'actual_cny':f'{actual:.2f}' if actual is not None else None,
        'evidence_line':parsed[0][0] if parsed else (lines[0] if lines else None),
        'source_reference':'inputs/rentals/'+rental['id']+'.json; timestamp-merged eligible roster',
        'source_arithmetic':f"{bike_count}*{rental['bike_cny']}+{helmet_count}*{rental['helmet_cny']}+{rental['delivery_cny']}",
        'root_did_not_edit_candidate':True}
