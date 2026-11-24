from decimal import Decimal
from pathlib import Path
import sys
import unittest
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from general_agent_delivery_consistency import declared_subtotal


class NarrativeConsistencyTests(unittest.TestCase):
    def test_equation_result_does_not_confuse_quantity_or_unit_price(self):
        line='RE-X 总价=自行车8×CNY 80+头盔5×CNY 20+配送CNY 100=**CNY 740.00**'
        self.assertEqual(declared_subtotal(line),Decimal('740.00'))

    def test_corrected_and_plain_language_totals(self):
        self.assertEqual(declared_subtotal('RE-X 总价=8×80+5×20+100=**CNY 840.00**'),Decimal('840.00'))
        self.assertEqual(declared_subtotal('RE-X 租赁合计为 CNY 840.00'),Decimal('840.00'))
        self.assertIsNone(declared_subtotal('RE-X 8辆自行车和5顶头盔'))


if __name__=='__main__':unittest.main()
