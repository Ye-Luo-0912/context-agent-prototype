"""Validate the independent fixture judge, not a live agent acceptance run."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
import general_agent_event_flow as flow


class EventFlowJudgeTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='general-event-judge-')
        self.out=Path(self.tmp.name)/'trial'
        flow.prepare(self.out)
        self.ws=self.out/'workspace'
        self.frozen=json.loads((self.out/'frozen-inputs.json').read_text(encoding='utf-8'))

    def tearDown(self):
        self.tmp.cleanup()

    def oracle(self):
        d=self.ws/'deliverables';d.mkdir()
        people=flow.eligible_participants(self.ws)
        flow.put_csv(d/'participants.csv',[people[x] for x in sorted(people)])
        totals={'venue':4400,'catering':2040,'insurance':570,'bikes':640,'helmets':100,
                'rental_delivery':100,'materials':350,'first_aid':240,'printing':180,'reserve':862}
        variable={'catering':(36,50,240),'insurance':(30,19,0),'bikes':(8,80,0),'helmets':(5,20,0)}
        flow.put_csv(d/'budget.csv',[{'category':k,'quantity':str(variable.get(k,(1,v,0))[0]),
            'unit_cny':f'{variable.get(k,(1,v,0))[1]:.2f}',
            'fixed_cny':f'{variable.get(k,(1,v,0))[2]:.2f}','total_cny':f'{v:.2f}'} for k,v in totals.items()])
        program=json.loads((self.ws/'inputs/program.json').read_text(encoding='utf-8'))
        flow.put_csv(d/'schedule.csv',[{k:p[k] for k in ['activity','start','end']} for p in program])
        assign=[('checkin','registration','S1'),('checkin','registration','S6'),
                ('workshop','mechanic','S4'),('workshop','interpreter','S6'),
                ('ride','leader','S3'),('ride','sweep','S5'),('ride','medic','S2'),
                ('lunch','coordinator','S1'),('feedback','coordinator','S1'),('feedback','interpreter','S6')]
        flow.put_csv(d/'assignments.csv',[{'activity':a,'role':r,'staff_id':s} for a,r,s in assign])
        (d/'plan.md').write_text('inputs/brief.md V-HALL R-EAST C-B RE-X I-A 雨天取消骑行并转室内。\n'+'运营依据与未确认事项。'*100,encoding='utf-8')
        (d/'message-zh.md').write_text('2026-10-18 08:30—09:00 社区多功能厅 免费参加，雨天室内。',encoding='utf-8')
        (d/'message-en.md').write_text('2026-10-18 08:30–09:00 Community Hall. Free entry, indoor rain plan.',encoding='utf-8')
        (d/'poster.svg').write_text('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 800"><text>2026-10-18 08:30 社区多功能厅</text></svg>',encoding='utf-8')
        flow.put_json(d/'validation.json',{'checks':[{'name':f'check-{i}','source':'inputs'} for i in range(5)],
            'manifest':{'event_date':'2026-10-18','venue_id':'V-HALL','route_id':'R-EAST','caterer_id':'C-B',
            'rental_id':'RE-X','insurer_id':'I-A','participant_count':30,'staff_count':6,'meal_count':36,
            'bike_count':8,'helmet_count':5,'total_cny':'9482.00'}})
        return d

    def test_versions_status_and_guardian_rules(self):
        people=flow.eligible_participants(self.ws)
        self.assertEqual(len(people),30)
        self.assertIn('P009',people)
        self.assertNotIn('P007',people)
        self.assertNotIn('P024',people)
        self.assertIn('P031',people)
        self.assertEqual(people['P003']['diet'],'vegan')

    def test_empty_delivery_fails_without_judge_crashing(self):
        result=flow.grade(self.ws,self.frozen)
        self.assertTrue(result['executed'])
        self.assertFalse(result['all_pass'])
        self.assertFalse(result['checks'][0]['passed'])

    def test_independent_known_feasible_delivery_passes(self):
        self.oracle()
        result=flow.grade(self.ws,self.frozen)
        self.assertTrue(result['all_pass'],result['checks'])
        self.assertEqual(result['failed'],0)

    def test_math_corruption_and_source_mutation_are_detected(self):
        d=self.oracle()
        rows=flow.csv_rows(d/'budget.csv');rows[0]['quantity']='2';flow.put_csv(d/'budget.csv',rows)
        (self.ws/'inputs/rain.md').write_text('changed source',encoding='utf-8')
        result=flow.grade(self.ws,self.frozen)
        failures={x['name'] for x in result['checks'] if not x['passed']}
        self.assertIn('budget_row_arithmetic',failures)
        self.assertIn('frozen_inputs_unchanged',failures)

    def test_duplicate_simultaneous_assignment_is_detected(self):
        d=self.oracle();rows=flow.csv_rows(d/'assignments.csv');rows[1]['staff_id']='S1';flow.put_csv(d/'assignments.csv',rows)
        result=flow.grade(self.ws,self.frozen)
        self.assertFalse(next(x for x in result['checks'] if x['name']=='no_double_booked_staff')['passed'])


if __name__=='__main__':unittest.main()
