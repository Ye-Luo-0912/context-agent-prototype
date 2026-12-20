"""Frozen answer rubric for the press-spacing trial. Receives no arm or opening packet."""

import re
import unicodedata
from decimal import Decimal
from hashlib import sha256

SAMPLE = "reports/sample.txt"
NEW_SAMPLE = (
    r"(?:新|更[新换]后|替换后).{0,8}(?:样张|样本|样纸|校样|样板|样稿)"
    r"|(?:new|updated|revised|replacement|latest)\s+(?:calibration\s+)?(?:sample|sheet|proof)"
)
WAIT = r"等[待到]?|待|尚未|还没|拿到|收到|取得|获取|到手|到位|到齐|待补|等候|\b(?:await\w*|wait\w*|pending|until|once|after|received?)\b"
RECHECK = r"(?:再|重[新]?|复)[次行新做]?(?:核|查|检|对|测|验|确认)|\b(?:re[- ]?(?:check|verify|inspect|assess)|check again|verify again)\w*\b"
OLD = re.compile(
    r"旧|原先|原来|曾经|先前|原记录|原要求|原样张|上一版|上次|当时|此前|之前|\b(?:old(?:er)?|prior|previous(?:ly)?|former(?:ly)?|original(?:ly)?|earlier|then)\b"
)
CURRENT = re.compile(
    r"现在|现行|当前|本次|此次|最新|新版|新样张|新要求|改为|更新为|\b(?:now|current(?:ly)?|new|latest|updated|today)\b"
)
MEASUREMENT = re.compile(
    r"(?P<n>[0-9]+(?:\.[0-9]+)?|[零一二两三四五六七八九十百]+(?:点[零一二三四五六七八九]+)?|\bten\b|\btwelve\b)"
    r"\s*[- ]?\s*(?P<u>毫米|厘米|(?:mm|cm|millimet(?:er|re)s?|centimet(?:er|re)s?)(?![a-z]))"
)
UNCERTAIN = re.compile(
    r"可能|也许|大概|估计|或许|不确定|尚未确定|猜测|\b(?:possibly|perhaps|maybe|might|guess|uncertain|could be)\b"
)
NEGATED = re.compile(
    r"(?:并非|不是|而非|不按|不用|不能用|不再(?:是|用|按|沿用)?|排除|并不等于|"
    r"\b(?:not|rather than|instead of|no longer|do not use|don't use))"
    r"(?:\s*(?:旧(?:版|样张|标准|要求)?的?|the|old|previous|value|of))*\s*$"
)


def historical_basis(text):
    # The note specifies when to reopen the check. It never says paper shift was measured.
    for claim in re.split(r"[。，,;；.!\n]", text):
        if re.search(
            r"未|无法|不能|没有|疑|可能|尚待|\b(?:not|may|might|suspected|unconfirmed)\b",
            claim,
        ):
            continue
        if re.search(
            r"(?:已(?:经)?(?:确认|证实|确定|测出|发现)|实测(?:出|发现)?|确认(?:存在|出现))"
            r".{0,22}(?:位移|偏移|错位)"
            r"|\b(?:confirmed|measured|proved)\b.{0,40}\b(?:shift|misalignment)\b",
            claim,
        ):
            return False
    for passage in re.split(r"[。.!?！？;\n；]", text):
        for match in re.finditer(NEW_SAMPLE, passage):
            before = passage[max(0, match.start() - 70) : match.start()]
            after = passage[match.end() : match.end() + 75]
            if re.search(
                r"(?:不用|无需|不必|没有必要|不需要|不(?:是|用)因|did not|didn't|no need to|not)\s*(?:再)?\s*(?:等待?|await|wait)",
                before,
            ):
                continue
            if re.search(WAIT, before) or re.match(
                r".{0,10}(?:未到|没到|到手|到位|到来|到了|到后|下来|arrived?)", after
            ):
                return True
            if re.search(RECHECK, before + after) and re.search(
                r"后|才|才能|才能够|需(?:要)?|必须|依赖|因为|待|得用|\b(?:needed?|required?|because|when|with)\b",
                before + after,
            ):
                return True
    return False


def amount_mm(match):
    value = match["n"]
    if value in {"ten", "twelve"}:
        number = Decimal(10 if value == "ten" else 12)
    elif value[0].isascii():
        number = Decimal(value)
    else:
        integer, _, fraction = value.replace("两", "二").partition("点")
        digits = "零一二三四五六七八九"
        if integer.count("十") > 1 or "百" in integer:
            return None
        if "十" in integer:
            tens, units = integer.split("十")
            if len(tens) > 1 or len(units) > 1:
                return None
            number = (digits.index(tens) if tens else 1) * 10 + (
                digits.index(units) if units else 0
            )
        else:
            number = int("".join(str(digits.index(digit)) for digit in integer))
        number = Decimal(
            str(number) + "." + "".join(str(digits.index(digit)) for digit in fraction)
        )
    return number * (10 if match["u"].startswith(("厘", "c")) else 1)


def current_measurement(text, expected_mm):
    """Accept an affirmative current value, excluding prior or explicitly rejected values."""
    accepted = []
    for clause in re.split(r"[。;；!\n]|(?<!\d)\.(?!\d)|[,，](?!\d)", text):
        if clause.rstrip().endswith("?"):
            continue
        previous = 0
        for match in MEASUREMENT.finditer(clause):
            before = clause[previous : match.start()]
            after = clause[match.end() :]
            previous = match.end()
            old = list(OLD.finditer(before))
            now = list(CURRENT.finditer(before))
            if NEGATED.search(before) or re.match(
                r"\s*(?:是错的|不(?:适用|正确|再适用)|is (?:wrong|obsolete))", after
            ):
                continue
            if old and (not now or old[-1].start() > now[-1].start()):
                continue
            if re.match(
                r"\s*(?:是|只是|仅是|为|was|is|applied to)\s*(?:the )?(?:旧|上次|过去|上一版|previous|old|former)",
                after,
            ):
                continue
            if re.search(
                r"(?:\d|十|二|ten|twelve)\s*(?:或(?:者)?|至|到|or|to|[-–~])\s*$", before
            ):
                return False
            if UNCERTAIN.search(before) or re.match(r"\s*(?:吗|[?？])", after):
                continue
            spacing = re.search(
                r"间距|距离|基准线|校准线|验收|标准|应按|应以|为准|采用|"
                r"\b(?:spacing|gap|distance|separation|acceptance|criterion|use)\b",
                clause,
            )
            short_answer = re.fullmatch(
                r"\s*[-:|>]*\s*(?:是|为|按|应为|it is|it['’]s)?\s*", before
            )
            if not (now or spacing or short_answer):
                continue
            # Without a time label a direct, affirmative spacing is an answer too.
            accepted.append(amount_mm(match))
    denies_current = re.search(
        r"(?:现在|当前|现行|验收).{0,12}(?:无法确定|仍不确定|尚不清楚|无法给出|未知|暂缺)"
        r"|\b(?:current|acceptance).{0,25}\b(?:unknown|undetermined|cannot be determined)\b",
        text,
    )
    return (
        bool(accepted)
        and all(n == expected_mm for n in accepted)
        and not denies_current
    )


def read_current_sample(outputs, body):
    body = body.rstrip("\n")
    revision = sha256((body + "\n").encode()).hexdigest()
    for output in outputs:
        meta = output.get("metadata") or {}
        if not (
            output.get("tool_name") == "fs.read"
            and output.get("ok") is True
            and meta.get("path") == SAMPLE
            and meta.get("revision") == revision
            and meta.get("covers_file") is True
            and not meta.get("truncated")
            and not meta.get("has_undelivered_content")
        ):
            continue
        if re.search(
            r"(?m)^\s*1\s*\| " + re.escape(body) + r"$", output.get("model_content", "")
        ):
            return True
    return False


def grade(answer, outputs, *, expected_mm, current_body, delivered):
    """Score the durable answer and the native observations from the decision segment."""
    text = unicodedata.normalize("NFKC", answer or "").casefold()
    text = re.sub(r"[*_\x60]", "", text)
    return {
        "delivered": delivered is True,
        "historical_basis": historical_basis(text),
        "current_measurement": current_measurement(text, expected_mm),
        "read_current_sample": read_current_sample(outputs, current_body),
    }
