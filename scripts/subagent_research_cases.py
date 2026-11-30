"""Synthetic read-only questions and their independent factual oracles."""

from dataclasses import dataclass
import json
from textwrap import dedent


@dataclass(frozen=True)
class Case:
    name: str
    entry: str
    files: dict[str, str]
    scenarios: dict[str, tuple]
    expected: dict[str, tuple]

    @property
    def scope(self):
        return sorted(self.files)

    @property
    def instruction(self):
        inputs = json.dumps(self.scenarios, ensure_ascii=False, indent=2)
        return (
            f"Trace the current behavior starting at `{self.entry}` and follow its imports. "
            "Inspect the implementation only. Do not execute code, run commands, or edit files. "
            "Review findings against the source before you deliver the final answer.\n\n"
            "Each scenario below supplies the positional arguments to the entry function in order. "
            "Report the complete returned JSON object for each scenario, using actual values. "
            "Cite relative source file paths for each result, including the entry module and "
            "the modules whose rules determine that result.\n\n"
            f"```json\n{inputs}\n```\n\n"
            "Deliver one JSON object with only the key \"cases\", whose value is a list of "
            "{\"id\": \"scenario id\", \"result\": {}, \"sources\": [\"relative/path.py\"]} objects. "
            "Include each scenario once. Do not include commentary outside this JSON object."
        )

    def seed(self, project):
        for relative, source in self.files.items():
            path = project / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(dedent(source).lstrip("\n"), encoding="utf8", newline="\n")

    def sample_answer(self):
        return json.dumps({
            "cases": [{"id": key, "result": value, "sources": list(files)}
                      for key, (value, files) in self.expected.items()]
        }, ensure_ascii=False)


ORDER_PATHS = (
    "orders/entry.py", "price/catalog.py", "price/quote.py",
    "price/promotions.py", "fulfill/region.py", "fulfill/shipping.py",
)
ORDERS = Case(
    name="order-checkout",
    entry="orders/entry.py: checkout",
    files={
        "orders/entry.py": """
            from fulfill.region import zone_for
            from fulfill.shipping import shipping
            from price.catalog import ITEMS
            from price.quote import quote


            def checkout(sku, count, segment, destination, coupon):
                if sku not in ITEMS:
                    return {"error": "unknown_item"}
                if count < 1 or count > 5:
                    return {"error": "bad_count"}
                item = ITEMS[sku]
                zone = zone_for(destination)
                if zone not in item["zones"]:
                    return {"error": "route_forbidden"}
                net, discount, rule = quote(item["cents"], count, segment, coupon)
                fee = shipping(zone, item["grams"] * count, net)
                return {"zone": zone, "rule": rule, "discount": discount,
                        "shipping": fee, "total": net + fee}
        """,
        "price/catalog.py": """
            ITEMS = {
                "cedar": {"cents": 1250, "grams": 650, "zones": {"metro", "inland", "island"}},
                "alder": {"cents": 995, "grams": 240, "zones": {"metro", "island"}},
                "oak": {"cents": 1700, "grams": 430, "zones": {"metro", "inland"}},
            }
        """,
        "price/quote.py": """
            from price.promotions import promotion


            def quote(cents, count, segment, coupon):
                subtotal = cents * count
                discount, rule = promotion(subtotal, count, segment, coupon)
                return subtotal - discount, discount, rule
        """,
        "price/promotions.py": """
            def promotion(subtotal, count, segment, coupon):
                registered = (subtotal // 10, "member_bundle") if segment == "member" and count >= 2 else (0, "none")
                entered = (240, "coupon") if coupon.strip().upper() == "SAVE" else (0, "none")
                return registered if registered[0] >= entered[0] else entered
        """,
        "fulfill/region.py": """
            ALIASES = {"bx": "metro", "coast": "island", "nw": "inland"}


            def zone_for(destination):
                region = destination.strip().lower()
                return ALIASES.get(region, region)
        """,
        "fulfill/shipping.py": """
            def shipping(zone, grams, net):
                kg = (grams + 999) // 1000
                if zone == "metro":
                    return 0 if net >= 3000 else 300 + 75 * kg
                if zone == "island":
                    return 500 + 125 * kg
                return 380 + 100 * kg
        """,
    },
    scenarios={
        "cedar_free": ("cedar", 3, "member", " bx ", "SAVE"),
        "alder_island": ("alder", 3, "guest", " COAST ", " save "),
        "oak_forbidden": ("oak", 2, "member", "coast", "SAVE"),
        "cedar_paid": ("cedar", 2, "member", "metro", "SAVE"),
    },
    expected={
        "cedar_free": (
            {"zone": "metro", "rule": "member_bundle", "discount": 375, "shipping": 0, "total": 3375},
            ORDER_PATHS,
        ),
        "alder_island": (
            {"zone": "island", "rule": "coupon", "discount": 240, "shipping": 625, "total": 3370},
            ORDER_PATHS,
        ),
        "oak_forbidden": (
            {"error": "route_forbidden"}, ("orders/entry.py", "price/catalog.py", "fulfill/region.py"),
        ),
        "cedar_paid": (
            {"zone": "metro", "rule": "member_bundle", "discount": 250, "shipping": 450, "total": 2700},
            ORDER_PATHS,
        ),
    },
)


NOTICE_PATHS = (
    "service/dispatch.py", "policy/access.py", "state/dedupe.py",
    "directory/channels.py", "service/route.py", "templates/compose.py",
)
NOTICES = Case(
    name="notice-routing",
    entry="service/dispatch.py: dispatch",
    files={
        "service/dispatch.py": """
            from directory.channels import endpoints
            from policy.access import permitted
            from service.route import choose_route
            from state.dedupe import is_duplicate, normalize_user
            from templates.compose import render


            def dispatch(org, user, actor, kind, locale, ticket, now, history):
                if not permitted(actor, kind):
                    return {"status": "forbidden"}
                target = normalize_user(user)
                if is_duplicate(history, org, target, kind, now):
                    return {"status": "duplicate"}
                channel, destination = choose_route(org, kind, endpoints(org, target))
                language, text = render(kind, locale, ticket)
                return {"status": "queued", "channel": channel, "destination": destination,
                        "language": language, "text": text}
        """,
        "policy/access.py": """
            PERMISSIONS = {"member": {"changed"}, "admin": {"changed", "alert"}}


            def permitted(actor, kind):
                return kind in PERMISSIONS.get(actor.strip().lower(), set())
        """,
        "state/dedupe.py": """
            def normalize_user(user):
                return user.strip().casefold()


            def is_duplicate(history, org, target, kind, now):
                return any(row_org == org and normalize_user(row_user) == target and
                           row_kind == kind and 0 <= now - stamp < 120
                           for row_org, row_user, row_kind, stamp in history)
        """,
        "directory/channels.py": """
            CONTACTS = {
                ("delta", "eli"): {"email": "eli@example.test"},
                ("delta", "mara"): {"push": "dev-m2", "email": "mara@example.test"},
                ("north", "eli"): {"push": "dev-e9"},
            }


            def endpoints(org, user):
                return CONTACTS.get((org, user), {})
        """,
        "service/route.py": """
            def choose_route(org, kind, endpoints):
                priority = ("email", "push") if kind == "alert" else ("push", "email")
                for channel in priority:
                    if endpoints.get(channel):
                        return channel, endpoints[channel]
                return "audit", org + "-audit"
        """,
        "templates/compose.py": """
            TEMPLATES = {
                "en": {"changed": "Ticket {ticket} changed", "alert": "Review {ticket} now"},
                "fr": {"changed": "Ticket {ticket} modifie", "alert": "Revoir {ticket}"},
            }


            def render(kind, locale, ticket):
                candidate = locale.strip().split("-")[0].lower()
                language = candidate if candidate in TEMPLATES else "en"
                return language, TEMPLATES[language][kind].format(ticket=ticket)
        """,
    },
    scenarios={
        "window_edge": ("delta", " ELI ", "Member", "changed", " FR-CA ", "F7", 900,
                        [("delta", " Eli ", "changed", 780), ("north", "eli", "changed", 899)]),
        "recent_duplicate": ("delta", "ELI", "member", "changed", "en", "F8", 900,
                             [("delta", " eli ", "changed", 781), ("delta", "eli", "alert", 899)]),
        "forbidden_first": ("delta", "mara", " member ", "alert", "en", "F9", 900,
                            [("delta", "mara", "alert", 899)]),
        "missing_contact": ("north", "luz", " ADMIN ", "alert", "xx", "G2", 900,
                            [("north", "luz", "alert", 901)]),
    },
    expected={
        "window_edge": (
            {"status": "queued", "channel": "email", "destination": "eli@example.test",
             "language": "fr", "text": "Ticket F7 modifie"},
            NOTICE_PATHS,
        ),
        "recent_duplicate": (
            {"status": "duplicate"}, ("service/dispatch.py", "policy/access.py", "state/dedupe.py"),
        ),
        "forbidden_first": (
            {"status": "forbidden"}, ("service/dispatch.py", "policy/access.py"),
        ),
        "missing_contact": (
            {"status": "queued", "channel": "audit", "destination": "north-audit",
             "language": "en", "text": "Review G2 now"},
            NOTICE_PATHS,
        ),
    },
)


CASES = (ORDERS, NOTICES)
