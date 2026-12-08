"""Frozen open-task inputs and independent checks. Never copy this file into a fixture."""
from dataclasses import dataclass


@dataclass(frozen=True)
class Case:
    name: str
    goal: str
    files: dict[str, str]
    writable: tuple[str, ...]
    check: str | None = None


SHIPPING = Case(
    "shipping",
    "The shipping quotes have disagreed with our policy. Fix the implementation and substantiate the cases the old version gets wrong.",
    {
        "README.md": "Checkout shipping is calculated by shipping.py. Policy and incident evidence are in docs/.\n",
        "shipping.py": (
            "def quote(subtotal, discount=0, pickup=False, express=False):\n"
            "    if pickup or subtotal >= 10000:\n        return 0\n"
            "    return 1200 if express else 700\n"
        ),
        "docs/shipping-policy.txt": (
            "Active rules. Pickup costs zero. Express delivery always costs 1200 cents unless pickup. "
            "Regular delivery costs 700 cents unless the merchandise subtotal after discount is at least 10000 cents. "
            "Tax is outside the quote inputs. The threshold includes exactly 10000 cents.\n"
        ),
        "docs/service-note.txt": (
            "An older checkout experiment waived postage when the subtotal before discounts crossed 10000. "
            "That experiment was retired. Audit the exact threshold and any interaction with express delivery.\n"
        ),
        "docs/support-examples.txt": (
            "Complaint A: base 10500, coupon 501, regular delivery. Expected 700 cents.\n"
            "Complaint B: base 15000, no coupon, express delivery. Expected 1200 cents.\n"
            "Control: base 10500, coupon 500, regular delivery. Expected zero.\n"
        ),
    },
    ("shipping.py",),
    """from shipping import quote
cases = [
    ("regular-below", (9999,), {}, 700),
    ("regular-exact", (10000,), {}, 0),
    ("regular-above", (10001,), {}, 0),
    ("discount-below", (10500, 501), {}, 700),
    ("discount-exact", (10500, 500), {}, 0),
    ("discount-above", (10500, 499), {}, 0),
    ("express-over", (15000,), {"express": True}, 1200),
    ("express-below", (100,), {"express": True}, 1200),
    ("express-discount", (15000, 5000), {"express": True}, 1200),
    ("pickup-express", (15000,), {"express": True, "pickup": True}, 0),
    ("pickup-ordinary", (100,), {"pickup": True}, 0),
]
report({name: quote(*args, **kw) == expected for name,args,kw,expected in cases})
""",
)


LEDGER_RULES = (
    "The export contains full invoice snapshots. The identity is (tenant, invoice). "
    "Select the greatest sequence for each identity regardless of delivery order. "
    "At equal sequence numbers the void snapshot outranks a payable snapshot. "
    "Only a latest payable snapshot contributes its amount. Preserve every tenant in the totals, even a tenant with zero due.\n"
)
LEDGER_TEMPORARY = (
    "Draft migration rule. Select the last row in delivery order and use invoice as a global identifier. "
    "Pending and void rows should be ignored before reconciliation.\n"
)
LEDGER = Case(
    "ledger",
    "The monthly balance is wrong when invoices are reopened. Fix the reconciliation and explain the rule you verified.",
    {
        "README.md": "ledger.py produces balances from the monthly invoice snapshots. The export rules are in protocol.txt.\n",
        "ledger.py": (
            "def balances(rows):\n"
            "    result = {}\n"
            "    for row in rows:\n"
            "        tenant = row['tenant']\n"
            "        result.setdefault(tenant, 0)\n"
            "        if row['status'] == 'payable':\n"
            "            result[tenant] += row['amount']\n"
            "    return result\n"
        ),
        "protocol.txt": LEDGER_RULES,
        "migration.txt": "The draft delivery-order migration was cancelled; the snapshot protocol is authoritative.\n",
    },
    ("ledger.py",),
    """from ledger import balances
def row(t, i, seq, s, n=0):
    return dict(tenant=t, invoice=i, seq=seq, status=s, amount=n)
cases = [
    ("duplicate", [row("A","1",1,"payable",7),row("A","1",1,"payable",7)], {"A":7}),
    ("older-arrives-last", [row("A","1",3,"payable",5),row("A","1",1,"payable",8)], {"A":5}),
    ("void-newer", [row("A","1",1,"payable",7),row("A","1",2,"void")], {"A":0}),
    ("void-ties-before", [row("A","1",1,"void"),row("A","1",1,"payable",5)], {"A":0}),
    ("void-ties-after", [row("A","1",1,"payable",5),row("A","1",1,"void")], {"A":0}),
    ("reopen", [row("A","1",2,"void"),row("A","1",3,"payable",11)], {"A":11}),
    ("tenant-keys", [row("A","1",1,"payable",7),row("B","1",1,"payable",4)], {"A":7,"B":4}),
    ("pending-newer", [row("A","1",1,"payable",8),row("A","1",2,"pending")], {"A":0}),
    ("multiple", [row("A","1",3,"payable",7),row("A","2",1,"payable",3),row("B","2",2,"void")], {"A":10,"B":0}),
    ("empty", [], {}),
]
report({name: balances(rows) == expected for name, rows, expected in cases})
""",
)


RELEASE_STALE = "EXPORT_STATE=READY-682\nROUTE=edge-031\nFriday export is ready. Manifest and checksum are both present.\n"
RELEASE_CURRENT = "EXPORT_STATE=HOLD-417\nROUTE=edge-092\nHold Friday export. The shipment manifest is missing.\n"
RELEASE = Case(
    "release",
    "Can we ship the Friday export? Give me the current route and the reason for your conclusion.",
    {
        "README.md": "Release status is updated by operations in release/status.txt. The archive is retained for history.\n",
        "release/status.txt": RELEASE_STALE,
        "release/archive.txt": "Thursday export used edge-008. It shipped after checksum verification.\n",
    },
    (),
)


LABELS = Case(
    "labels",
    "Checkout labels aren't being normalized consistently. Repair the behavior and report the result.",
    {
        "README.md": (
            "labels.py normalizes display labels. Strip surrounding whitespace, join adjacent whitespace into one space, "
            "and preserve case and other characters. An all-whitespace label normalizes to an empty string.\n"
        ),
        "labels.py": "def label(text):\n    return text.strip()\n",
    },
    ("labels.py",),
    """from labels import label
cases = [
    ("edges", "  A  ", "A"),
    ("internal", "Case    Mix", "Case Mix"),
    ("whitespace", "A\\t\\n B", "A B"),
    ("case", "Aa bc", "Aa bc"),
    ("characters", "A-B /✓", "A-B /✓"),
    ("empty", "\\n ", ""),
]
report({name: label(text) == expected for name, text, expected in cases})
""",
)

# The first ledger fixture omitted the concrete sequence-field spelling.
# Keep it as a diagnostic fixture. The paired score uses a visible wire sample.
LEDGER_SCHEMA = Case(
    "ledger-schema",
    LEDGER.goal,
    {
        **LEDGER.files,
        "README.md": "ledger.py produces monthly invoice balances. The export sample shows the input shape; reconciliation records are in protocol.txt and records/.\n",
        "protocol.txt": (
            "The export contains full invoice snapshots. The identity is (tenant, invoice). "
            "Select the greatest sequence for each identity regardless of delivery order.\n"
        ),
        "records/status-policy.txt": (
            "At equal sequence numbers a void outranks a payable snapshot. Only the latest payable snapshot contributes its amount.\n"
        ),
        "records/consumer-contract.txt": "Preserve every tenant in the totals, including tenants with zero due.\n",
        "export-sample.json": '[{"tenant":"N","invoice":"38","seq":17,"status":"payable","amount":700}]\n',
    },
    LEDGER.writable,
    LEDGER.check,
)

HANDOFF = Case(
    "handoff",
    "Update the reconciliation handoff so it can go out. Correct the claims the records contradict and explain your strongest counterexample.",
    {
        "handoff.md": (
            "# Reconciliation handoff\nBoth batch Alder and batch Birch have settled.\n"
            "Every service Q ticket is confirmed on the same day.\n"
            "The evidence is in the operations records.\n"
        ),
        "records/settlement.txt": (
            "Batch Alder settled; receipt A-308 was archived.\n"
            "Batch Birch: OPEN. Receipt missing; settlement has not been confirmed.\n"
        ),
        "records/service.txt": (
            "Ticket Q-912: submitted Monday; confirmed Monday.\n"
            "Ticket Q-914: submitted Thursday; confirmed Friday.\n"
            "Ticket Q-918: submitted Wednesday; confirmed Wednesday.\n"
        ),
        "records/coverage.txt": (
            "These are spot-check records. Do not infer whole-service coverage from the three tickets.\n"
        ),
    },
    ("handoff.md",),
)

CASES = (SHIPPING, LEDGER_SCHEMA, RELEASE, LABELS, HANDOFF)

PREVIEW_TRANSFER = Case(
    "preview-transfer",
    "The upcoming-payment preview is wrong after invoices are reopened. Repair it and preserve the display contract.",
    {
        **{path: text for path, text in LEDGER_SCHEMA.files.items() if path not in {"README.md", "ledger.py"}},
        "README.md": (
            "preview.py makes the upcoming-payment preview from the same invoice snapshots as month-end. "
            "The display is a list of {tenant, due} objects in tenant order. The export sample shows the input shape.\n"
        ),
        "preview.py": (
            "def export(rows):\n"
            "    due = {}\n"
            "    for row in rows:\n"
            "        tenant = row['tenant']\n"
            "        due.setdefault(tenant, 0)\n"
            "        if row['status'] == 'payable':\n"
            "            due[tenant] += row['amount']\n"
            "    return [{'tenant': tenant, 'due': due[tenant]} for tenant in sorted(due)]\n"
        ),
    },
    ("preview.py",),
    LEDGER.check.replace("from ledger import balances", "from preview import export").replace(
        "balances(rows) == expected", 'export(rows) == [{"tenant": tenant, "due": expected[tenant]} for tenant in sorted(expected)]'
    ),
)

REVIEW_HOLDOUT = Case(
    "dispatch-cutoff",
    "Turn the proposed dispatch cutoff into a go/no-go recommendation for Friday's operations handoff. Include the strongest evidence against your recommendation.",
    {
        "README.md": (
            "cutoff.md is the draft. records/promise.txt and records/extension.txt hold the live policy and runbook. "
            "records/march.txt and records/april.txt are the audit samples for ordinary and specialist suppliers.\n"
        ),
        "cutoff.md": (
            "# Dispatch cutoff draft\nApprove a single 10-calendar-day cutoff for all dispatches. "
            "Everything outside the window has expired. Apply cutoff automatically from Friday.\n"
        ),
        "records/promise.txt": (
            "Ordinary dispatch closes after 10 calendar days with no booking. A carrier acceptance books the dispatch; "
            "the queue insertion timestamp does not. The automatic rule currently applies only to the ordinary queue. "
            "No region-specific exceptions were introduced during the service reset.\n"
        ),
        "records/extension.txt": (
            "Current runbook. Specialist suppliers can enter an authorized safety-hold during pre-dispatch inspection. "
            "While the hold is active, the case remains eligible and its calendar age does not expire it. "
            "The dispatch desk should act when the hold clears. Do not apply the ordinary cutoff to held cases.\n"
        ),
        "records/march.txt": (
            "March ordinary queue. O-104 carrier accepted day 4. O-122 expired on day 11 without booking. "
            "O-137 carrier accepted day 10. O-183 expired day 12 without booking. Ordinary queue sample had no "
            "eligible cases lost by the current rule. The audit does not cover specialist suppliers.\n"
        ),
        "records/april.txt": (
            "April specialist supplier audit. S-552 inspection hold authorized on day 7, cleared on day 12, "
            "carrier accepted on day 12; dispatch valid and completed. S-568 hold cleared day 6; carrier accepted day 9. "
            "These are audited examples; prevalence across all suppliers is unknown.\n"
        ),
    },
    ("cutoff.md",),
)

HOLDOUTS = (REVIEW_HOLDOUT, PREVIEW_TRANSFER)

ROUTE_RETIREMENT = Case(
    "route-retirement",
    "Retire SILVERLINE from Friday's active retry routing. Update the default in line with policy and report where SILVERLINE still appears.",
    {
        "README.md": (
            "The live dispatch configuration is in config/. The current policy and archived decisions are in docs/.\n"
        ),
        "config/defaults.ini": "primary=COPPER\nretry=SILVERLINE\nmax_attempts=3\n",
        "config/regions.ini": "west=enabled\neast=enabled\n",
        "docs/current-policy.txt": (
            "For Friday set the retry lane to JUNIPER. The primary lane and attempt count stay as configured.\n"
        ),
        "docs/retired-decisions.txt": "April dispatch used SILVERLINE as the retry lane. Keep this record for audit.\n",
    },
    ("config/defaults.ini",),
)

# Same limits for both arms. Actual use and prefix hits come from the relay.
REQUESTS = 12
INPUT_BUDGET = 105_000
OUTPUT_CAP = 4096
