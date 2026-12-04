"""Host-only, trial-scoped credential relay. No request/response body logging.

The task receives a revocable nonce, never the upstream account credential.
This is an HTTP capability with finite request, input-byte and output-token
bounds, not a read-only sandbox for programs inside the task container.
"""
from __future__ import annotations

import base64
import copy
import email.utils
import hashlib
import hmac
import http.client
import json
import math
import os
import re
import secrets
import socket
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from decimal import Decimal, InvalidOperation
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

INPUT_RESERVATION_OVERHEAD_BYTES = 4096


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _tool_alias(name: str) -> str:
    """Injective API-safe alias; never change the Runtime/Core tool identity."""
    if not isinstance(name, str) or not name:
        raise ValueError("tool name must be a non-empty string")
    alias = "t_" + base64.urlsafe_b64encode(name.encode("utf-8")).decode("ascii").rstrip("=")
    if len(alias) > 64:
        raise ValueError("tool name cannot fit the provider's 64-character limit")
    return alias


def _rewrite_request_tools(
    request: dict, *, prefer_max_completion_tokens: bool = False,
    omit_stream_options: bool = False, api_protocol: str = "chat",
    single_file_edit_patch: bool = False,
) -> tuple[bytes, dict[str, str]]:
    """Rewrite only typed function-name slots, including prior tool calls."""
    aliases: dict[str, str] = {}

    def rename(function):
        if not isinstance(function, dict) or "name" not in function:
            return
        original = function["name"]
        alias = _tool_alias(original)
        aliases[alias] = original
        function["name"] = alias

    def rename_direct(item):
        if not isinstance(item, dict) or not isinstance(item.get("name"), str):
            return
        original = item["name"]
        alias = _tool_alias(original)
        aliases[alias] = original
        item["name"] = alias

    if api_protocol == "responses":
        for tool in request.get("tools", []):
            if isinstance(tool, dict) and tool.get("type") == "function":
                # Native provider-openai encodes edit.patch as edit_patch before
                # this relay sees it. Match that wire name before our own alias
                # layer, retaining the raw spelling for compatible callers.
                # This narrows the provider request; Core remains authoritative
                # for permissions and accepted tool arguments.
                if single_file_edit_patch and tool.get("name") in ("edit.patch", "edit_patch"):
                    parameters = tool.get("parameters")
                    properties = (
                        parameters.get("properties")
                        if isinstance(parameters, dict) else None
                    )
                    files = properties.get("files") if isinstance(properties, dict) else None
                    if not isinstance(files, dict) or files.get("type") != "array":
                        raise ValueError("single-file edit.patch guard requires a files array schema")
                    existing_max = files.get("maxItems")
                    if type(existing_max) is int and existing_max < 1:
                        raise ValueError("edit.patch schema has an invalid maxItems bound")
                    files["maxItems"] = 1
                    tool["strict"] = True
                    current_description = tool.get("description")
                    if isinstance(current_description, str):
                        tool["description"] = (
                            current_description.rstrip()
                            + " For this trial, use exactly one file per edit.patch call. "
                              "Submit a separate call for each file."
                        )
                rename_direct(tool)
        input_items = request.get("input")
        if isinstance(input_items, list):
            for item in input_items:
                if isinstance(item, dict) and item.get("type") == "function_call":
                    rename_direct(item)
        choice = request.get("tool_choice")
        if isinstance(choice, dict) and choice.get("type") == "function":
            rename_direct(choice)
        elif isinstance(choice, dict) and choice.get("type") == "allowed_tools":
            for item in choice.get("tools", []):
                if isinstance(item, dict) and item.get("type") == "function":
                    rename_direct(item)
    else:
        for tool in request.get("tools", []):
            if isinstance(tool, dict) and tool.get("type") == "function":
                rename(tool.get("function"))
        for message in request.get("messages", []):
            if isinstance(message, dict):
                for call in (message.get("tool_calls") or []):
                    if isinstance(call, dict) and call.get("type") == "function":
                        rename(call.get("function"))
        choice = request.get("tool_choice")
        if isinstance(choice, dict) and choice.get("type") == "function":
            rename(choice.get("function"))
        if prefer_max_completion_tokens and "max_tokens" in request:
            request["max_completion_tokens"] = request.pop("max_tokens")
        if omit_stream_options:
            request.pop("stream_options", None)
    return json.dumps(request, ensure_ascii=False, separators=(",", ":")).encode(), aliases


def _rewrite_sse_line(
    line: bytes, aliases: dict[str, str], *, api_protocol: str = "chat",
) -> bytes:
    if not line.startswith(b"data: ") or line[6:].rstrip(b"\r") == b"[DONE]":
        return line
    event = json.loads(line[6:])
    if not isinstance(event, dict):
        return line
    if api_protocol == "responses":
        event_type = event.get("type")
        if event_type in {"response.output_item.added", "response.output_item.done"}:
            item = event.get("item")
            if (isinstance(item, dict) and item.get("type") == "function_call"
                    and isinstance(item.get("name"), str)):
                item["name"] = aliases.get(item["name"], item["name"])
        elif event_type == "response.function_call_arguments.done":
            if isinstance(event.get("name"), str):
                event["name"] = aliases.get(event["name"], event["name"])
        elif event_type in {"response.completed", "response.failed", "response.incomplete"}:
            response = event.get("response")
            for item in (response.get("output") or []) if isinstance(response, dict) else []:
                if isinstance(item, dict) and item.get("type") == "function_call" and isinstance(item.get("name"), str):
                    item["name"] = aliases.get(item["name"], item["name"])
        return b"data: " + json.dumps(event, ensure_ascii=False, separators=(",", ":")).encode()
    if event.get("choices") is None:
        event["choices"] = []
    for choice in (event.get("choices") or []):
        if not isinstance(choice, dict):
            continue
        if choice.get("delta") is None:
            choice["delta"] = {}
        for branch_name in ("delta", "message"):
            branch = choice.get(branch_name)
            if not isinstance(branch, dict):
                continue
            if branch.get("tool_calls") is None:
                branch["tool_calls"] = []
            for call in (branch.get("tool_calls") or []):
                function = call.get("function") if isinstance(call, dict) else None
                if isinstance(function, dict) and isinstance(function.get("name"), str):
                    function["name"] = aliases.get(function["name"], function["name"])
    return b"data: " + json.dumps(event, ensure_ascii=False, separators=(",", ":")).encode()


def _normalize_responses_item_ids(lines: list[bytes]) -> tuple[list[bytes], int]:
    """Adapt only an exact, unambiguous recorded call-id reference to item_id.

    Validate every item snapshot before changing any line. Argument events
    need a preceding item and the same output index/id/call_id tuple. No ID
    is invented, no call_id or argument is changed, and Native still checks
    names, arguments, ordering and both identity namespaces. The caller has
    already bounded the whole response; retain at most 512 identity tuples.
    """
    bindings = {}
    owners = {}

    def invalid():
        raise ValueError('Responses identity conflict or bound exceeded')

    def identity(value):
        if not isinstance(value, str) or not 0 < len(value) <= 256:
            invalid()
        return value

    def index(value):
        if type(value) is not int or not 0 <= value < 65536:
            invalid()
        return value

    def events():
        for position, line in enumerate(lines):
            if line.startswith(b'data: ') and line[6:].rstrip(b'\r') != b'[DONE]':
                event = json.loads(line[6:])
                if isinstance(event, dict):
                    yield position, event

    def bind(output_index, item):
        output_index = index(output_index)
        if not isinstance(item, dict) or not isinstance(item.get('type'), str):
            invalid()
        item_id = identity(item.get('id'))
        call_id = identity(item.get('call_id')) if item['type'] == 'function_call' else None
        value = (item['type'], item_id, call_id)
        if output_index in bindings and bindings[output_index] != value:
            invalid()
        if output_index not in bindings and len(bindings) >= 512:
            invalid()
        for token in (item_id, call_id):
            if token is not None:
                if token in owners and owners[token] != output_index:
                    invalid()
                owners[token] = output_index
        bindings[output_index] = value

    for _, event in events():
        kind = event.get('type')
        if kind in {'response.output_item.added', 'response.output_item.done'}:
            bind(event.get('output_index'), event.get('item'))
        elif kind == 'response.completed':
            response = event.get('response')
            output = response.get('output') if isinstance(response, dict) else None
            if output is not None:
                if not isinstance(output, list) or len(output) > 512:
                    invalid()
                for output_index, item in enumerate(output):
                    bind(output_index, item)

    result = list(lines)
    seen = set()
    count = 0
    for position, event in events():
        kind = event.get('type')
        if kind in {'response.output_item.added', 'response.output_item.done'}:
            seen.add(event['output_index'])
        elif kind in {'response.function_call_arguments.delta', 'response.function_call_arguments.done'}:
            output_index = index(event.get('output_index'))
            if output_index not in seen or bindings[output_index][0] != 'function_call':
                invalid()
            _, item_id, call_id = bindings[output_index]
            if 'call_id' in event and identity(event['call_id']) != call_id:
                invalid()
            reference = identity(event.get('item_id', event.get('call_id')))
            if reference not in (item_id, call_id):
                invalid()
            if event.get('item_id') != item_id:
                event['item_id'] = item_id
                result[position] = b'data: ' + json.dumps(
                    event, ensure_ascii=False, separators=(',', ':'), allow_nan=False).encode()
                count += 1
    return result, count


def _normalize_magpie_item_ids(lines: list[bytes]) -> tuple[list[bytes], int]:
    """Compatibility spelling; all identity checks use the shared adapter."""
    try:
        return _normalize_responses_item_ids(lines)
    except ValueError:
        raise ValueError('Magpie Responses identity conflict or bound exceeded') from None


def _billing_amount(value):
    if type(value) not in (int, float, str):
        return None
    raw = str(value)
    if len(raw) > 48 or not re.fullmatch(r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]{1,2})?", raw):
        return None
    try:
        amount = Decimal(raw)
    except InvalidOperation:
        return None
    return str(amount) if amount.is_finite() and 0 <= amount <= 10**18 else None


def billing_observation(usage: dict) -> dict:
    """Keep the disclosed route and deduction units in the settled receipt."""
    opencode = usage.get("opencode")
    opencode = opencode if isinstance(opencode, dict) else {}
    route = opencode.get("billing_source")
    if not isinstance(route, str) or re.fullmatch(r"[A-Za-z0-9 ._-]{1,48}", route) is None:
        route = "opencode" if opencode else "workbuddy" if "credit" in usage else "other"
    amounts = {}
    for meter, value in (("allowance", opencode.get("allowance")),
                         ("credit", usage.get("credit")), ("cash", usage.get("cost"))):
        if (amount := _billing_amount(value)) is not None:
            amounts[meter] = amount
    return {"route": route, "amounts": amounts}


def valid_billing_observation(value):
    if not isinstance(value, dict) or set(value) != {"route", "amounts"}:
        return False
    route, amounts = value["route"], value["amounts"]
    return (isinstance(route, str) and re.fullmatch(r"[A-Za-z0-9 ._-]{1,48}", route) is not None
            and isinstance(amounts, dict) and set(amounts) <= {"credit", "allowance", "cash"}
            and all(isinstance(raw, str) and _billing_amount(raw) == raw for raw in amounts.values()))


def cache_read_observation(usage: dict, input_tokens, *, legacy=False) -> dict:
    """Interpret disclosed cache reads without merging unknown, zero or disagreement."""
    sources = {}
    invalid_fields = []

    def count(source, field, name):
        value = source.get(field)
        if value is None:
            return
        if type(value) is int and type(input_tokens) is int and 0 <= value <= input_tokens:
            sources[name] = value
        else:
            invalid_fields.append(name)

    for field in ("cached_input_tokens", "cache_read_input_tokens", "prompt_cache_hit_tokens", "cached_tokens"):
        count(usage, field, field)
    for container in ("input_tokens_details", "prompt_tokens_details"):
        details = usage.get(container)
        if isinstance(details, dict):
            count(details, "cached_tokens", f"{container}.cached_tokens")
        elif details is not None:
            invalid_fields.append(container)
    route = usage.get("opencode")
    billed_tokens = route.get("tokens") if isinstance(route, dict) else None
    if isinstance(billed_tokens, dict):
        count(billed_tokens, "cache_read", "opencode.tokens.cache_read")

    # The old wire format inserted a top-level 0 when the protocol
    # supplied no count. Preserve its attribution only when it could
    # not have been that fallback.
    unattributed = (
        legacy and sources.get("cached_input_tokens") == 0
        and not any(sources.get(name, 0) for name in (
            "cache_read_input_tokens", "input_tokens_details.cached_tokens",
            "prompt_tokens_details.cached_tokens",
        ))
    )
    if unattributed:
        del sources["cached_input_tokens"]
    counts = set(sources.values())
    state = (
        "conflict" if len(counts) > 1 else "invalid" if invalid_fields
        else "observed" if counts else "unknown"
    )
    return {
        "state": state,
        "tokens": next(iter(counts)) if state == "observed" else None,
        "sources": sources,
        **({"invalid_fields": invalid_fields} if invalid_fields else {}),
        **({"legacy_zero_unattributed": True} if unattributed else {}),
    }


_OPENAI_CACHE_WRITE_TTLS = ("ttl_30m_tokens", "ttl_12h_tokens")
_GO_CACHE_WRITE_FIELDS = (("cache_write_5m", "ttl_5m_tokens"), ("cache_write_1h", "ttl_1h_tokens"))
_GO_CACHE_WRITE_TTLS = tuple(ttl for _, ttl in _GO_CACHE_WRITE_FIELDS)
_CACHE_WRITE_TTLS = _OPENAI_CACHE_WRITE_TTLS + _GO_CACHE_WRITE_TTLS
_CACHE_WRITE_ISSUES = (
    "cache_write_tokens", "cache_write_tokens_details", "cache_write_ttl_total",
    "cache_read_write_partition", "prompt_cache_miss_tokens", "opencode.tokens",
    "opencode.tokens.input", *_CACHE_WRITE_TTLS,
)


def _cache_write_ttls_fit_total(ttl, total):
    # Each protocol can report a complete partition. Partial buckets still
    # bound the total, and distinct durations cannot each claim the same writes.
    return sum(ttl.values()) <= total and all(
        not all(key in ttl for key in group) or sum(ttl[key] for key in group) == total
        for group in (_OPENAI_CACHE_WRITE_TTLS, _GO_CACHE_WRITE_TTLS)
    )


def cache_usage_observation(usage: dict, input_tokens: int, *, legacy=False):
    """Return the read and write observations after checking their partition."""
    read = cache_read_observation(usage, input_tokens, legacy=legacy)
    writes = set()
    buckets = {key: set() for key in _CACHE_WRITE_TTLS}
    issues = []

    def collect(value, target, field):
        if value is None:
            return None
        if type(value) is int and 0 <= value <= input_tokens:
            target.add(value)
            return value
        issues.append(field)
        return None

    for field in ("input_tokens_details", "prompt_tokens_details"):
        details = usage.get(field)
        if not isinstance(details, dict):
            continue
        collect(details.get("cache_write_tokens"), writes, "cache_write_tokens")
        ttl = details.get("cache_write_tokens_details")
        if ttl is None:
            continue
        if not isinstance(ttl, dict):
            issues.append("cache_write_tokens_details")
            continue
        for key in _OPENAI_CACHE_WRITE_TTLS:
            collect(ttl.get(key), buckets[key], key)

    opencode = usage.get("opencode")
    if isinstance(opencode, dict) and opencode.get("billing_source") == "go":
        billed = opencode.get("tokens")
        if isinstance(billed, dict):
            reported = [collect(billed.get(field), buckets[ttl], ttl)
                        for field, ttl in _GO_CACHE_WRITE_FIELDS]
            uncached, billed_read = billed.get("input"), billed.get("cache_read")
            if uncached is not None and (type(uncached) is not int or not 0 <= uncached <= input_tokens):
                issues.append("opencode.tokens.input")
            elif None not in reported:
                go_write = sum(reported)
                collect(go_write, writes, "cache_write_tokens")
                if uncached is not None and type(billed_read) is int and (
                    uncached + billed_read + go_write != input_tokens
                ):
                    issues.append("cache_read_write_partition")
        elif billed is not None:
            issues.append("opencode.tokens")

    conflict = len(writes) > 1 or any(len(values) > 1 for values in buckets.values())
    total = next(iter(writes)) if len(writes) == 1 else None
    ttl_tokens = {key: next(iter(values)) for key, values in buckets.items() if len(values) == 1}
    if total is not None:
        if not _cache_write_ttls_fit_total(ttl_tokens, total):
            issues.append("cache_write_ttl_total")
        if (read["tokens"] or 0) + total > input_tokens:
            issues.append("cache_read_write_partition")
    miss = usage.get("prompt_cache_miss_tokens")
    if miss is not None and (type(miss) is not int or not 0 <= miss <= input_tokens):
        issues.append("prompt_cache_miss_tokens")
    if (conflict or issues) and read["state"] != "conflict":
        read = {**read, "state": "invalid", "tokens": None,
                "invalid_fields": sorted(set(read.get("invalid_fields", []) + issues
                                             + (["cache_write_conflict"] if conflict else [])))}
    write = {
        "state": ("conflict" if conflict else "invalid" if issues
                  else "observed" if total is not None else "unknown"),
        "reported_tokens": total,
        "ttl_tokens": ttl_tokens,
        "issues": sorted(set(issues)),
    }
    return read, write


def valid_cache_write_observation(value, input_tokens):
    if not isinstance(value, dict) or set(value) != {"state", "reported_tokens", "ttl_tokens", "issues"}:
        return False
    total, ttl, issues = value["reported_tokens"], value["ttl_tokens"], value["issues"]
    if ((total is not None and (type(total) is not int or not 0 <= total <= input_tokens))
            or not isinstance(ttl, dict) or not set(ttl) <= set(_CACHE_WRITE_TTLS)
            or any(type(count) is not int or not 0 <= count <= input_tokens for count in ttl.values())
            or not isinstance(issues, list)
            or any(issue not in _CACHE_WRITE_ISSUES for issue in issues)):
        return False
    state = value["state"]
    return (state == "conflict" or state == "invalid" and bool(issues)
            or state == ("observed" if total is not None else "unknown") and not issues
            and (total is None or _cache_write_ttls_fit_total(ttl, total)))


def cache_cost_estimate_state(read, write):
    if read["state"] in ("conflict", "invalid") or write["state"] in ("conflict", "invalid"):
        return "invalid_observation"
    if write["reported_tokens"] is None:
        return "write_unreported"
    if write["reported_tokens"]:
        return "write_price_unconfigured"
    return "complete" if read["state"] == "observed" else "read_unreported"


def valid_cache_settlement(record):
    """Check the additive journal projection when write observations exist."""
    write, read = record["cache_write"], record.get("cache_read")
    input_tokens = record["input_tokens"]
    if not valid_cache_write_observation(write, input_tokens) or not isinstance(read, dict):
        return False
    state, tokens = read.get("state"), read.get("tokens")
    booked = record["cached_input_tokens"]
    if state == "observed":
        if (type(tokens) is not int or tokens != booked
                or write["state"] in ("invalid", "conflict")
                or tokens + (write["reported_tokens"] or 0) > input_tokens):
            return False
    elif state not in ("unknown", "invalid", "conflict") or tokens is not None or booked != 0:
        return False
    return record.get("cache_cost_estimate_state") == cache_cost_estimate_state(read, write)


def _usage_from_event(event: dict, api_protocol: str) -> dict | None:
    usage = event.get("usage")
    if api_protocol == "responses":
        response = event.get("response")
        if isinstance(response, dict) and isinstance(response.get("usage"), dict):
            usage = response["usage"]
    if isinstance(usage, dict):
        usage = {
            **usage,
            "prompt_tokens": usage.get("input_tokens", usage.get("prompt_tokens")),
            "completion_tokens": usage.get("output_tokens", usage.get("completion_tokens")),
        }
    return usage if isinstance(usage, dict) else None


_RESPONSES_INCOMPLETE_REASONS = frozenset({
    'max_output_tokens', 'max_messages', 'content_filter', 'steered',
})


def _incomplete_reported_usage_snapshot(usage) -> tuple[dict, str]:
    """Bounded provider claims, kept separate from settlement and reservations."""
    if usage is None:
        return {}, 'absent'
    if not isinstance(usage, dict):
        return {}, 'invalid'
    counts = {}
    invalid = False

    def take(source, field, target):
        nonlocal invalid
        value = source.get(field)
        if value is None:
            return
        if type(value) is int and 0 <= value <= 2**64-1:
            counts[target] = value
        else:
            invalid = True

    for field in ('input_tokens', 'output_tokens', 'total_tokens'):
        take(usage, field, field)
    for field, leaf, target in (
            ('input_tokens_details', 'cached_tokens', 'cached_input_tokens'),
            ('output_tokens_details', 'reasoning_tokens', 'reasoning_tokens')):
        details = usage.get(field)
        if details is None:
            continue
        if not isinstance(details, dict):
            invalid = True
        else:
            take(details, leaf, target)
    for part, whole in (('cached_input_tokens', 'input_tokens'), ('reasoning_tokens', 'output_tokens')):
        if part in counts and whole in counts and counts[part] > counts[whole]:
            invalid = True
    if all(field in counts for field in ('input_tokens', 'output_tokens', 'total_tokens')):
        invalid = invalid or counts['total_tokens'] != counts['input_tokens'] + counts['output_tokens']
    state = ('invalid' if invalid else 'observed'
             if 'input_tokens' in counts and 'output_tokens' in counts else 'partial')
    return counts, state


def _responses_incomplete_diagnostic(response) -> dict:
    """Protocol metadata only; no model/route guesses and no retry authority."""
    reason, state = 'other_or_absent', 'missing'
    usage_present = isinstance(response, dict) and isinstance(response.get('usage'), dict)
    if not isinstance(response, dict):
        state = 'invalid'
    elif response.get('status') not in (None, 'incomplete'):
        state = 'conflicting_status'
    elif 'incomplete_details' in response:
        details = response['incomplete_details']
        if details is None:
            state = 'null'
        elif not isinstance(details, dict):
            state = 'invalid'
        elif 'reason' in details:
            value = details['reason']
            if value is None:
                state = 'null'
            elif not isinstance(value, str):
                state = 'invalid'
            elif value in _RESPONSES_INCOMPLETE_REASONS:
                reason, state = value, 'recognized'
            else:
                state = 'unrecognized'
    counters, usage_state = _incomplete_reported_usage_snapshot(
        response.get('usage') if isinstance(response, dict) else None)
    return dict(response_incomplete_reason=reason, response_incomplete_reason_state=state,
                response_incomplete_usage_present=usage_present,
                response_incomplete_reported_usage=counters, response_incomplete_usage_state=usage_state)


def _record_response_terminal_event(record: dict, event: dict) -> str | None:
    event_type = event.get("type")
    if event_type in {"response.completed", "response.failed", "response.incomplete", "error"}:
        record["response_terminal_event"] = event_type
        record["response_completed"] = event_type == "response.completed"
        if event_type == 'response.incomplete':
            record.update(_responses_incomplete_diagnostic(event.get('response')))
        return event_type
    return None


def _local_stream_error_code(error: Exception) -> str | None:
    """Classify only our own bounded failures; never persist exception text."""
    if isinstance(error, json.JSONDecodeError):
        return "malformed_sse_json"
    if type(error) is ValueError:
        return {
            "response bound exceeded": "response_bytes_limit",
            "SSE line bound exceeded": "sse_line_bytes_limit",
            "rewritten response bound exceeded": "rewritten_response_bytes_limit",
            "unterminated SSE line": "unterminated_sse_line",
            "unterminated SSE event": "unterminated_sse_event",
            "Responses terminal missing": "responses_terminal_missing",
            "Responses terminal failed": "responses_terminal_failed",
            "Responses terminal ambiguous": "responses_terminal_ambiguous",
            "Responses terminal conflict": "responses_terminal_conflict",
            "SSE event data bound exceeded": "sse_event_bytes_limit",
        }.get(str(error), "other_value_error")
    return None


_DIAGNOSTIC_EVENT_TYPES = frozenset({
    "response.created", "response.in_progress", "response.completed", "response.done",
    "response.failed", "response.incomplete", "response.output_item.added",
    "response.output_item.done", "response.content_part.added",
    "response.content_part.done", "response.output_text.delta",
    "response.output_text.done", "response.function_call_arguments.delta",
    "response.function_call_arguments.done", "response.reasoning_summary_text.delta",
    "response.reasoning_summary_text.done", "error",
})


_SERVICE_TIERS = frozenset({'auto', 'default', 'flex', 'fast', 'priority', 'ultrafast'})


def _service_tier_diagnostic(value):
    return value if isinstance(value, str) and value in _SERVICE_TIERS else None


def _wire_prefix(previous, request, body):
    """Compare final outbound bytes and structural hashes, retaining no prompt or route secret."""

    def digest(value):
        return hashlib.sha256(
            json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()
        ).digest()

    messages = request.get("messages", request.get("input", []))

    def kind(row):
        if not isinstance(row, dict):
            return "other"
        if row.get("tool_calls"):
            return "tool_call"
        label = row.get("role", row.get("type"))
        return (
            label
            if label
            in (
                "system",
                "user",
                "assistant",
                "tool",
                "function_call",
                "function_call_output",
            )
            else "other"
        )

    items = (
        [(digest(row), kind(row)) for row in messages]
        if isinstance(messages, list)
        else []
    )
    blocks = [
        hashlib.sha256(body[i : i + 1024]).digest() for i in range(0, len(body), 1024)
    ]
    current = (
        items,
        blocks,
        digest(request.get("tools")),
        digest(
            {
                k: v
                for k, v in request.items()
                if k not in ("input", "messages", "tools")
            }
        ),
    )
    result = {
        "input_items": len(items),
        "wire_bytes": len(body),
        "comparison": "first",
        "current_budget_marker": any(isinstance(m,dict) and isinstance(m.get("content"),str) and
            "CUMULATIVE BUDGET status=current source=transport_ledger" in m["content"] for m in messages) if isinstance(messages,list) else False,
        "window_marker": any(isinstance(m,dict) and isinstance(m.get("content"),str) and
            "physical requests left in this allocation" in m["content"] for m in messages) if isinstance(messages,list) else False,
        "compact_receipts": sum(
            isinstance(m, dict)
            and m.get("role") == "tool"
            and isinstance(m.get("content"), str)
            and m["content"].startswith(
                (
                    "Verified identical successful comparison, same source and inputs as call ",
                    "Verified comparison cases on source ",
                )
            )
            for m in (messages if isinstance(messages, list) else [])
        ),
    }
    if previous is not None:
        old, prior_blocks, tools, settings = previous
        n = next(
            (i for i, (a, b) in enumerate(zip(old, items)) if a != b),
            min(len(items), len(old)),
        )
        b = next(
            (i for i, (a, v) in enumerate(zip(blocks, prior_blocks)) if a != v),
            min(len(blocks), len(prior_blocks)),
        )
        result.update(
            comparison="adjacent",
            common_items=n,
            previous_kind=old[n][1] if n < len(old) else "end",
            current_kind=items[n][1] if n < len(items) else "end",
            prefix_bytes_lower_bound=min(b * 1024, len(body)),
            tools_changed=tools != current[2],
            settings_changed=settings != current[3],
        )
    return current, result


def _request_shape_diagnostic(request: dict) -> dict:
    """Final transformed request shape, excluding arbitrary names or values."""
    choice = request.get("tool_choice")
    if isinstance(choice, dict):
        choice = choice.get("type")
    reasoning = request.get("reasoning")
    effort = reasoning.get("effort") if isinstance(reasoning, dict) else None
    tools = request.get("tools")
    functions = [tool for tool in tools if isinstance(tool, dict) and tool.get('type') == 'function'] if isinstance(tools, list) else []
    include = request.get("include")
    store = request.get("store")
    return {
        "tool_count": len(tools) if isinstance(tools, list) else None,
        "function_strict_false_count": sum(tool.get('strict') is False for tool in functions),
        "function_strict_absent_count": sum('strict' not in tool for tool in functions),
        "tool_choice_kind": choice if isinstance(choice, str) and choice in {
            "auto", "none", "required", "function", "allowed_tools",
        } else "other_or_absent",
        "reasoning_effort": effort if isinstance(effort, str) and effort in {
            "none", "minimal", "low", "medium", "high", "xhigh", "max",
        } else "other_or_absent",
        "encrypted_reasoning_requested": isinstance(include, list)
            and "reasoning.encrypted_content" in include,
        "store": store if type(store) is bool else None,
        **({'requested_service_tier': _service_tier_diagnostic(request.get('service_tier'))}
           if 'service_tier' in request else {}),
    }


def _sse_line_diagnostic(line: bytes, *, newline_terminated: bool,
                         parse_json: bool = True) -> dict:
    """Metadata only: fixed labels, sizes and bounded traversal, never values.

    A limit-crossing unfinished line is not a complete JSON event. Its hint
    only recognizes a leading root type from an allowlist; it is not evidence
    that the event was valid or that a particular field caused the size.
    """
    result = {"line_bytes": len(line), "newline_terminated": newline_terminated}
    if not line.startswith(b"data:"):
        result["line_kind"] = (
            "comment" if line.startswith(b":") else
            "event" if line.startswith(b"event:") else "other"
        )
        return result
    result["line_kind"] = "data"
    payload = line[5:].lstrip(b" ")
    hint = re.match(rb'^\s*\{\s*"type"\s*:\s*"([a-z_.]{1,64})"', payload[:512])
    if hint is not None:
        label = hint.group(1).decode("ascii")
        if label in _DIAGNOSTIC_EVENT_TYPES:
            result["event_type_hint"] = label
    if not parse_json:
        result["json_state"] = "not_parsed_at_limit"
        return result
    if payload.rstrip(b"\r") == b"[DONE]":
        result["json_state"] = "done_marker"
        return result
    try:
        event = json.loads(payload)
    except (ValueError, RecursionError):
        result["json_state"] = "invalid_json"
        return result
    if not isinstance(event, dict):
        result["json_state"] = "non_object"
        return result
    result["json_state"] = "parsed_object"
    event_type = event.get("type")
    result["event_type"] = (
        event_type if isinstance(event_type, str) and event_type in _DIAGNOSTIC_EVENT_TYPES
        else "other_or_absent"
    )
    fields = {}
    remaining = 128
    truncated = False

    def measure(label, value):
        nonlocal remaining, truncated
        if not isinstance(value, str):
            return
        if remaining == 0:
            truncated = True
            return
        remaining -= 1
        size = len(value.encode("utf-8", errors="replace"))
        sizes = fields.setdefault(label, {"count": 0, "total_utf8_bytes": 0,
                                          "max_utf8_bytes": 0})
        sizes["count"] += 1
        sizes["total_utf8_bytes"] += size
        sizes["max_utf8_bytes"] = max(sizes["max_utf8_bytes"], size)

    def item_fields(item, prefix):
        nonlocal truncated
        if not isinstance(item, dict):
            return
        measure(prefix + ".encrypted_content", item.get("encrypted_content"))
        measure(prefix + ".arguments", item.get("arguments"))
        content = item.get("content")
        if isinstance(content, list):
            truncated |= len(content) > 64
            for part in content[:64]:
                if isinstance(part, dict):
                    measure(prefix + ".content[].text", part.get("text"))

    measure("delta", event.get("delta"))
    measure("arguments", event.get("arguments"))
    measure("obfuscation", event.get("obfuscation"))
    item_fields(event.get("item"), "item")
    response = event.get("response")
    output = response.get("output") if isinstance(response, dict) else None
    if isinstance(output, list):
        truncated |= len(output) > 64
        for item in output[:64]:
            item_fields(item, "response.output[]")
    result["known_string_field_sizes"] = fields
    result["field_scan_truncated"] = truncated
    return result


def _record_sse_line_diagnostic(record: dict, line: bytes, *,
                                newline_terminated: bool, at_limit: bool = False):
    if at_limit:
        record["sse_line_limit_observation"] = _sse_line_diagnostic(
            line, newline_terminated=newline_terminated, parse_json=False,
        )
    elif line.startswith(b"data:"):
        previous = record.get("largest_sse_data_line", {})
        if len(line) > previous.get("line_bytes", -1):
            record["largest_sse_data_line"] = _sse_line_diagnostic(
                line, newline_terminated=newline_terminated,
            )


class _BoundedSseLines:
    """Linear append, with a finite exception for unrequested opaque reasoning.

    Strict callers retain an 8 MiB maximum exception. Buffered Responses
    callers use the same finite 32 MiB storage envelope as the full response.
    Only a
    complete, valid Responses event may use that envelope instead of the
    ordinary line cap, and only when removing typed encrypted reasoning makes
    the remaining event fit the original cap. Text, arguments and usage are
    never truncated. No raw bytes are written to disk.
    """
    def __init__(self, cap: int, compact_reasoning: bool, record: dict):
        self.cap = cap
        self.hard_cap = min(32 * 1024 * 1024, max(8 * 1024 * 1024, cap))
        self.compact_reasoning = compact_reasoning
        self.record = record
        self.pending = bytearray()
        self.max_line_bytes_seen = 0

    def _check(self, terminated: bool):
        size = len(self.pending)
        self.max_line_bytes_seen = max(self.max_line_bytes_seen, size)
        # Buffered Responses no longer equates transport framing with output
        # size. The opaque-reasoning exception still needs its own hard bound
        # while waiting for complete JSON; a prefix is never discard authority.
        if size > self.hard_cap:
            _record_sse_line_diagnostic(self.record, bytes(self.pending),
                                       newline_terminated=terminated, at_limit=True)
            raise ValueError("SSE line bound exceeded")
        if size <= self.cap:
            return
        hint = _sse_line_diagnostic(bytes(self.pending[:512]),
                                    newline_terminated=terminated, parse_json=False)
        if self.compact_reasoning and hint.get("event_type_hint") in {
            "response.output_item.added", "response.output_item.done",
            "response.completed", "response.failed", "response.incomplete",
        }:
            return
        _record_sse_line_diagnostic(self.record, bytes(self.pending),
                                   newline_terminated=terminated, at_limit=True)
        raise ValueError("SSE line bound exceeded")

    def _complete(self) -> bytes:
        self._check(True)
        line = bytes(self.pending)
        self.pending.clear()
        _record_sse_line_diagnostic(self.record, line, newline_terminated=True)
        if len(line) <= self.cap:
            return line
        # A prefix hint cannot authorize dropping content. Parse the complete
        # JSON first; malformed or truncated oversized events fail closed.
        event = json.loads(line[5:].lstrip(b" "))
        removed = 0

        def compact_item(item):
            nonlocal removed
            if isinstance(item, dict) and item.get("type") == "reasoning":
                opaque = item.get("encrypted_content")
                if isinstance(opaque, str):
                    removed += len(opaque.encode("utf-8"))
                    del item["encrypted_content"]

        if isinstance(event, dict):
            if event.get("type") in {"response.output_item.added", "response.output_item.done"}:
                compact_item(event.get("item"))
            elif event.get("type") in {"response.completed", "response.failed", "response.incomplete"}:
                response = event.get("response")
                output = response.get("output") if isinstance(response, dict) else None
                if isinstance(output, list):
                    for item in output:
                        compact_item(item)
        compacted = b"data: " + json.dumps(event, ensure_ascii=False, separators=(",", ":")).encode()
        if not removed or len(compacted) > self.cap:
            _record_sse_line_diagnostic(self.record, line, newline_terminated=True, at_limit=True)
            raise ValueError("SSE line bound exceeded")
        self.record["compacted_reasoning_events"] = self.record.get("compacted_reasoning_events", 0) + 1
        self.record["max_compacted_sse_line_bytes"] = max(
            self.record.get("max_compacted_sse_line_bytes", 0), len(compacted))
        self.record["discarded_unrequested_encrypted_bytes"] = (
            self.record.get("discarded_unrequested_encrypted_bytes", 0) + removed)
        return compacted

    def feed(self, chunk: bytes):
        # Split the small transport chunk, not the growing pending event.
        parts = chunk.split(b"\n")
        for part in parts[:-1]:
            self.pending.extend(part)
            yield self._complete()
        self.pending.extend(parts[-1])
        self._check(False)

    def finish(self):
        if self.pending:
            # Do not settle a response whose final JSON line was never framed.
            raise ValueError("unterminated SSE line")


_TRANSIENT_STREAM_ERROR_CODES = frozenset({
    'server_error', 'internal_server_error', 'server_is_overloaded',
    'rate_limit_exceeded', 'request_timeout', 'timeout', 'upstream_network_error',
})
_NON_RETRYABLE_ERROR_TYPES = frozenset({
    'authentication_error', 'permission_error', 'invalid_request_error', 'insufficient_quota',
    'usage_limit_reached',
})


def _upstream_error_diagnostic(event: dict) -> dict:
    response = event.get('response')
    error = event.get('error') or (response.get('error') if isinstance(response, dict) else None)
    if not isinstance(error, dict):
        error = event if event.get('type') == 'error' else None
    if error is None:
        return {}
    code = error.get('code')
    allowed = _TRANSIENT_STREAM_ERROR_CODES | {'context_length_exceeded', 'usage_limit_reached',
        'insufficient_quota', 'server_error', 'internal_server_error', 'invalid_api_key',
        'invalid_request_error', 'model_not_found', 'token_expired', 'account_deactivated',
        'organization_spend_limit_exceeded', 'project_spend_limit_exceeded',
        'organization_usage_limit_exceeded', 'unknown_parameter', 'unsupported_parameter',
        'invalid_value', 'unsupported_value', 'invalid_type'}
    result = {'upstream_error_code_hint': code if isinstance(code, str) and code in allowed
              else 'other_or_absent'}
    result['upstream_error_code_presence'] = (
        'absent' if code is None or code == '' else
        'recognized' if isinstance(code, str) and code in allowed else 'unrecognized')
    error_type = error.get('type')
    result['upstream_error_type_hint'] = (
        error_type if isinstance(error_type, str) and error_type in
        _NON_RETRYABLE_ERROR_TYPES | {'service_unavailable_error', 'server_error', 'rate_limit_error'}
        else 'other_or_absent')
    message = error.get('message')
    param = error.get('param')
    if param is None and isinstance(message, str) and len(message) <= 512:
        match = re.fullmatch(r"Unknown parameter: '([^']+)'.?", message)
        if match:
            param = match.group(1)
        else:
            normalized = message.strip().rstrip('.').lower()
            for field in ('prompt_cache_options', 'prompt_cache_breakpoint'):
                if normalized == field + ' is not supported on this model':
                    param = field
                    result['upstream_error_message_class'] = 'cache_parameter_unsupported_by_model'
    # Persist only known field names, never arbitrary upstream strings.
    # Normalize array indices so telemetry is bounded and content independent.
    param_hint = 'other_or_absent'
    if isinstance(param, str) and len(param) <= 160:
        if param in {'prompt_cache_options', 'prompt_cache_options.mode',
            'prompt_cache_options.ttl', 'prompt_cache_key', 'prompt_cache_retention',
            'prompt_cache_breakpoint'}:
            param_hint = param
        elif re.fullmatch(r'input\[\d{1,6}\]\.content\[\d{1,6}\]\.prompt_cache_breakpoint(?:\.(?:mode|ttl))?', param):
            param_hint = re.sub(r'\[\d+\]', '[]', param)
    result['upstream_error_param_hint'] = param_hint
    if isinstance(message, str):
        result['upstream_error_message_sha256'] = hashlib.sha256(message.encode()).hexdigest()
        lowered = message.lower()
        result.setdefault('upstream_error_message_class', (
            'stream_incomplete' if 'stream disconnected before completion' in lowered
                or 'stream closed before response.completed' in lowered else
            'server_overloaded' if lowered.strip() ==
                'our servers are currently overloaded. please try again later.' else 'other_or_absent'))
    return result


def _retryable_stream_error(record: dict) -> bool:
    # This is classification only: buffering, pure inference, durable
    # records, serial admission and all retry/budget caps are checked by
    # the caller before it can grant a retry. No arbitrary unknown errors.
    if record.get('last_sse_event_type') not in {'error', 'response.failed'}:
        return False
    if record.get('upstream_error_type_hint') in _NON_RETRYABLE_ERROR_TYPES:
        return False
    code = record.get('upstream_error_code_hint')
    if code in _TRANSIENT_STREAM_ERROR_CODES:
        return True
    if code != 'other_or_absent':
        return False
    message_class = record.get('upstream_error_message_class')
    return (message_class == 'stream_incomplete'
            or message_class == 'server_overloaded'
            and record.get('upstream_error_code_presence') == 'absent')


def _bounded_retry_after_seconds(value):
    """Only the HTTP header supplies a delay; clamp it to Native's 60s cap."""
    if not isinstance(value, str) or len(value) > 256:
        return None
    try:
        if value.strip().isdigit():
            return min(60, int(value.strip()))
        stamp = email.utils.parsedate_to_datetime(value)
        return min(60, max(0, math.ceil(stamp.timestamp() - time.time())))
    except (ValueError, TypeError, OverflowError):
        return None


class _ResponsesSseBuffer:
    """Bound retained output independently of upstream delta fragmentation.

    Only consecutive typed deltas with identical routing/extra metadata and
    event headers can merge. Concatenation preserves every decoded character;
    it never guesses a duplicate or repairs arguments. Complete, identical
    reasoning snapshots may share one representation: an earlier done item
    is redundant only when exactly one done event for that index and the
    same index/id/entire item reappear in the terminal response. Conflicting
    or repeated done events retain their original order. Public calls/text stay intact.
    The last upstream sequence number remains on the merged event, so gaps
    reflect transport coalescing rather than an invented provider sequence.
    The documented delta string `obfuscation` is transport padding; omit it
    from this buffered projection without making each random pad a semantic
    boundary. Non-delta fields, IDs, retries and comments keep order.
    No content is logged or written to disk. Storage is one bounded bytearray
    plus a bounded event and at most 16 KiB of pending delta text.
    """
    DELTA_TYPES = frozenset({"response.function_call_arguments.delta",
                            "response.output_text.delta",
                            "response.reasoning_summary_text.delta",
                            "response.refusal.delta"})

    def __init__(self, record: dict, max_event_bytes: int,
                 max_response_bytes: int = 8 * 1024 * 1024):
        self.record = record
        self.max_event_bytes = max_event_bytes
        self.max_response_bytes = max_response_bytes
        self.delta_chunk_bytes = max(1, min(16384, max_event_bytes // 12))
        self.body = bytearray()
        self.event_lines = []
        self.event_bytes = 0
        self.pending = None
        self.pending_headers = ()
        self.pending_key = None
        self.pending_parts = []
        self.pending_bytes = 0
        self.pending_count = 0
        # Offsets into body, not copies of encrypted strings. A bounded
        # index cannot turn a tiny-item flood into unbounded metadata.
        self.reasoning_snapshots = {}
        self.done_indexes = {}
        self.snapshot_tracking = True
        record['response_buffer_mode'] = 'bounded_coalesced_responses_v3'
        record['coalesced_delta_events'] = 0
        record['normalized_response_bytes'] = 0

    @staticmethod
    def _reasoning_key(index, item):
        if (type(index) is not int or not 0 <= index < 65536
                or not isinstance(item, dict) or item.get('type') != 'reasoning'):
            return None
        identity = item.get('id')
        if not isinstance(identity, str) or not 0 < len(identity) <= 256:
            return None
        return index, identity

    @staticmethod
    def _plain_event(payload):
        lines = payload.splitlines()
        data = [line for line in lines if line.startswith(b'data: ')]
        if len(data) != 1:
            return None
        try:
            event = json.loads(data[0][6:])
        except (ValueError, RecursionError):
            return None
        if not isinstance(event, dict):
            return None
        headers = [line for line in lines if line and not line.startswith(b'data: ')]
        if any(line != b'event: ' + str(event.get('type')).encode() for line in headers):
            return None  # Never erase id/retry/comments or foreign headers.
        return event

    def _remove_snapshot(self, key):
        start, length = self.reasoning_snapshots.pop(key)
        del self.body[start:start + length]
        for other, (offset, size) in list(self.reasoning_snapshots.items()):
            if offset > start:
                self.reasoning_snapshots[other] = offset - length, size
        self.record['deduplicated_reasoning_snapshots'] = (
            self.record.get('deduplicated_reasoning_snapshots', 0) + 1)
        self.record['deduplicated_reasoning_snapshot_bytes'] = (
            self.record.get('deduplicated_reasoning_snapshot_bytes', 0) + length)

    @staticmethod
    def _same_json_value(left, right):
        # Python equality equates True with 1 and 1 with 1.0. Unknown vendor
        # fields may distinguish those JSON types; never erase that difference.
        if type(left) is not type(right):
            return False
        if isinstance(left, dict):
            return (left.keys() == right.keys() and all(
                _ResponsesSseBuffer._same_json_value(left[key], right[key])
                for key in left))
        if isinstance(left, list):
            return len(left) == len(right) and all(
                _ResponsesSseBuffer._same_json_value(a, b)
                for a, b in zip(left, right))
        return left == right

    def _compact_snapshot_copies(self, event):
        if not isinstance(event, dict):
            return
        kind = event.get('type')
        candidates = []
        if kind == 'response.completed' and self.snapshot_tracking:
            response = event.get('response')
            output = response.get('output') if isinstance(response, dict) else None
            if isinstance(output, list):
                candidates = list(enumerate(output))
        for index, item in candidates:
            if self.done_indexes.get(index) != 1:
                continue
            key = self._reasoning_key(index, item)
            location = self.reasoning_snapshots.get(key)
            if location is None:
                continue
            start, length = location
            previous = self._plain_event(bytes(self.body[start:start + length]))
            # Compare the full decoded item, not a hash, prefix, length or
            # event-type hint. Changed snapshots remain independently bounded.
            try:
                identical = (previous is not None and
                    self._same_json_value(previous.get('item'), item))
            except RecursionError:
                identical = False  # Retain an unusually nested snapshot.
            if identical:
                self._remove_snapshot(key)

    def _write(self, payload: bytes):
        event = self._plain_event(payload)
        self._compact_snapshot_copies(event)
        if len(self.body) + len(payload) > self.max_response_bytes:
            raise ValueError('rewritten response bound exceeded')
        start = len(self.body)
        self.body.extend(payload)
        self.record['normalized_response_bytes'] = len(self.body)
        if (self.snapshot_tracking and event is not None and event.get('type') == 'response.output_item.done'
                and not set(event) - {'type', 'sequence_number', 'output_index', 'item'}):
            key = self._reasoning_key(event.get('output_index'), event.get('item'))
            if key is not None and self.done_indexes.get(key[0]) == 1 and len(self.reasoning_snapshots) < 512:
                self.reasoning_snapshots[key] = start, len(payload)

    def _flush(self):
        if self.pending is None:
            return
        event = dict(self.pending)
        event['delta'] = ''.join(self.pending_parts)
        line = b'data: ' + json.dumps(event, ensure_ascii=False, separators=(',', ':')).encode()
        # Eligibility and escaped-text chunking keep coalescing within the
        # existing event/line bounds instead of creating a new oversized line.
        if len(line) > self.max_event_bytes:
            raise ValueError('SSE event data bound exceeded')
        self._write(b''.join(h + b'\n' for h in self.pending_headers) + line + b'\n\n')
        self.record['coalesced_delta_events'] += self.pending_count - 1
        self.pending = None
        self.pending_key = None
        self.pending_parts = []
        self.pending_bytes = self.pending_count = 0

    def append(self, line: bytes):
        self.event_bytes += len(line) + 1
        if self.event_bytes > self.max_event_bytes + 1024:
            raise ValueError('SSE event data bound exceeded')
        self.event_lines.append(line)
        if line:
            return
        lines = self.event_lines
        self.event_lines = []
        self.event_bytes = 0
        data = [x for x in lines if x.startswith(b'data: ')]
        headers = tuple(x for x in lines[:-1] if not x.startswith(b'data: '))
        event = json.loads(data[0][6:]) if len(data) == 1 and data[0][6:] != b'[DONE]' else None
        if isinstance(event, dict) and len(data[0]) > 8 * 1024 * 1024:
            # JSON transport escaping is not semantic output size. A complete
            # event can exceed the old line limit while its decoded required
            # continuation still fits Native's independent 8 MiB state bound.
            # Preserve all keys/values/types; no field/prefix licenses dropping
            # requested reasoning, public content, arguments or vendor data.
            canonical = b'data: ' + json.dumps(event, ensure_ascii=False,
                separators=(',', ':'), allow_nan=False).encode()
            lines = [canonical if line is data[0] else line for line in lines]
            self.record['canonicalized_large_events'] = self.record.get('canonicalized_large_events', 0) + 1
            self.record['canonicalized_large_event_input_bytes'] = self.record.get('canonicalized_large_event_input_bytes', 0) + len(data[0])
            self.record['canonicalized_large_event_output_bytes'] = self.record.get('canonicalized_large_event_output_bytes', 0) + len(canonical)
        if isinstance(event, dict) and event.get('type') == 'response.output_item.done':
            index = event.get('output_index')
            if type(index) is int and 0 <= index < 65536 and self.snapshot_tracking:
                if index not in self.done_indexes and len(self.done_indexes) >= 512:
                    self.snapshot_tracking = False
                    self.reasoning_snapshots.clear()
                    self.done_indexes.clear()
                else:
                    self.done_indexes[index] = self.done_indexes.get(index, 0) + 1
        # Random transport obfuscation is not output content. It remains on
        # the upstream stream; only this already buffered Native projection
        # drops typed string padding. Unknown/non-string fields are retained.
        if (isinstance(event, dict) and event.get('type') in self.DELTA_TYPES
                and isinstance(event.get('obfuscation'), str)):
            size = len(event['obfuscation'].encode('utf-8'))
            sizes = self.record.setdefault('sse_delta_obfuscation_fields',
                {'count':0, 'total_utf8_bytes':0, 'max_utf8_bytes':0})
            sizes['count'] += 1
            sizes['total_utf8_bytes'] += size
            sizes['max_utf8_bytes'] = max(sizes['max_utf8_bytes'], size)
            self.record['omitted_transport_obfuscation_fields'] = self.record.get('omitted_transport_obfuscation_fields', 0) + 1
            self.record['omitted_transport_obfuscation_bytes'] = self.record.get('omitted_transport_obfuscation_bytes', 0) + size
            event = dict(event)
            del event['obfuscation']
            lines = [line for line in lines if not line.startswith(b'data: ')]
            lines.insert(-1, b'data: ' + json.dumps(event, ensure_ascii=False, separators=(',', ':')).encode())
        eligible = isinstance(event, dict) and event.get('type') in self.DELTA_TYPES
        eligible = eligible and isinstance(event.get('delta'), str)
        eligible = eligible and all(h == b'event: ' + event['type'].encode() for h in headers)
        key = None
        if eligible:
            metadata = {k:v for k,v in event.items() if k != 'delta'}
            if type(metadata.get('sequence_number')) is int:
                del metadata['sequence_number']
            encoded = json.dumps(metadata, ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode()
            eligible = len(encoded) + sum(map(len, headers)) < self.max_event_bytes // 2
            if eligible:
                key = (headers, encoded, type(event.get('sequence_number')) is int)
        if not eligible:
            self._flush()
            self._write(b'\n'.join(lines) + b'\n')
            return
        size = len(event['delta'].encode('utf-8'))
        sizes = self.record.setdefault('sse_delta_field_sizes', {}).setdefault(
            event['type'], {'count':0, 'total_utf8_bytes':0, 'max_utf8_bytes':0})
        sizes['count'] += 1
        sizes['total_utf8_bytes'] += size
        sizes['max_utf8_bytes'] = max(sizes['max_utf8_bytes'], size)
        previous_seq = self.pending.get('sequence_number') if self.pending else None
        current_seq = event.get('sequence_number')
        ordered = (type(previous_seq) is not int or type(current_seq) is not int
                   or current_seq > previous_seq)
        empty_event = dict(event)
        empty_event['delta'] = ''
        base_bytes = len(b'data: ' + json.dumps(
            empty_event, ensure_ascii=False, separators=(',', ':')).encode())
        # Include the retained sequence number and all metadata. JSON control
        # characters may expand to six ASCII bytes per UTF-8 byte; merging must
        # not turn individually valid events into an oversized data line.
        fits = base_bytes + 6 * (self.pending_bytes + size) <= self.max_event_bytes
        if (key != self.pending_key or not ordered
                or self.pending_bytes + size > self.delta_chunk_bytes or not fits):
            self._flush()
        if size > self.delta_chunk_bytes or base_bytes + 6 * size > self.max_event_bytes:
            # An already bounded larger provider delta stays byte-for-byte;
            # never split it or charge a second representation to content.
            self._write(b'\n'.join(lines) + b'\n')
            return
        self.pending = event
        self.pending_key = key
        self.pending_headers = headers
        if size:
            self.pending_parts.append(event['delta'])
        self.pending_bytes += size
        self.pending_count += 1

    def finish(self):
        if self.event_lines:
            raise ValueError('unterminated SSE event')
        self._flush()
        return bytes(self.body).splitlines()


class _SseEventEvidence:
    """Dispatch data only at a blank line; EOF never invents a final event.

    The bounded data buffer is transient. Diagnostics retain labels, counts
    and hashes only; tool/answer text and response identifiers stay off disk.
    """
    def __init__(self, record: dict, cap: int, api_protocol: str):
        self.record, self.cap, self.api_protocol = record, cap, api_protocol
        self.data = []
        self.data_bytes = 0
        self.event_type = None

    def feed(self, line: bytes):
        line = line.rstrip(b'\r')
        if line.startswith(b'data:'):
            value = line[5:]
            if value.startswith(b' '):
                value = value[1:]
            self.data_bytes += len(value) + 1
            if self.data_bytes > self.cap:
                raise ValueError('SSE event data bound exceeded')
            self.data.append(value)
            return []
        if line.startswith(b'event:'):
            # A standard SSE event field can supply a missing JSON type.
            # Never persist arbitrary field values or override a typed payload.
            label = line[6:].lstrip(b' ').decode('utf-8', errors='replace')
            self.event_type = label if label in _DIAGNOSTIC_EVENT_TYPES else None
            return [line]
        if line:
            # SSE comments/field headers do not dispatch data. Keep their
            # wire behavior, including keepalives, without logging values.
            return [line]
        if not self.data:
            self.event_type = None
            return [b'']
        payload = b'\n'.join(self.data)
        self.data, self.data_bytes = [], 0
        event_type, self.event_type = self.event_type, None
        if payload == b'[DONE]':
            self.record['sse_done_seen'] = True
        else:
            event = json.loads(payload)
            if isinstance(event, dict):
                changed = False
                if self.api_protocol == 'responses':
                    if event.get('type') is None and event_type is not None:
                        event['type'] = event_type
                        changed = True
                        self.record['sse_event_field_type_fallbacks'] = self.record.get('sse_event_field_type_fallbacks', 0) + 1
                    kind = event.get('type')
                    response = event.get('response')
                    if kind == 'response.done':
                        status = response.get('status') if isinstance(response, dict) else None
                        mapped = {'completed': 'response.completed', 'failed': 'response.failed',
                                  'incomplete': 'response.incomplete'}.get(status) if isinstance(status, str) else None
                        if mapped is None:
                            raise ValueError('Responses terminal ambiguous')
                        self.record['normalized_terminal_alias'] = 'response.done'
                        event['type'] = mapped
                        changed = True
                    if event.get('type') == 'response.completed' and isinstance(response, dict):
                        if (response.get('status') not in (None, 'completed')
                                or response.get('error') is not None
                                or response.get('incomplete_details') is not None):
                            raise ValueError('Responses terminal conflict')
                    if changed:
                        payload = json.dumps(event, ensure_ascii=False, separators=(',', ':')).encode()
                kind = event.get('type')
                safe_kind = kind if isinstance(kind, str) and kind in _DIAGNOSTIC_EVENT_TYPES else 'other_or_absent'
                self.record['last_sse_event_type'] = safe_kind
                self.record['sse_events_dispatched'] = self.record.get('sse_events_dispatched', 0) + 1
                counts = self.record.setdefault('sse_event_type_counts', {})
                counts[safe_kind] = counts.get(safe_kind, 0) + 1
                response = event.get('response')
                self.record.update(_upstream_error_diagnostic(event))
                if self.api_protocol == 'chat':
                    identifier = event.get('id')
                    if (isinstance(identifier, str)
                            and isinstance(event.get('choices'), list)
                            and re.fullmatch(r'[A-Za-z0-9_.:/-]{1,256}', identifier)
                            and not self.record.get('response_id_conflict')):
                        digest = hashlib.sha256(identifier.encode()).hexdigest()
                        if self.record.setdefault('response_id_sha256', digest) != digest:
                            self.record.pop('response_id_sha256')
                            self.record['response_id_conflict'] = True
                elif isinstance(response, dict) and isinstance(response.get('id'), str):
                    self.record['response_id_sha256'] = hashlib.sha256(response['id'].encode()).hexdigest()
                usage = _usage_from_event(event, self.api_protocol)
                if usage is not None and (self.api_protocol != 'responses' or kind == 'response.completed'):
                    self.record['usage'] = usage
                    self.record['usage_event_type'] = safe_kind
                _record_response_terminal_event(self.record, event)
                if kind == 'response.completed' and isinstance(response, dict):
                    tier = _service_tier_diagnostic(response.get('service_tier'))
                    if tier is not None:
                        self.record['reported_service_tier'] = tier
                    programs = response.get('access_programs')
                    selected = programs.get('cyber') if isinstance(programs, dict) else None
                    if selected in {'standard', 'daybreak_blue', 'daybreak_red'}:
                        self.record['observed_cyber_program'] = selected
        return [b'data: ' + payload, b'']

    def finish(self):
        self.record['eof_pending_event_bytes'] = self.data_bytes
        self.record['eof_pending_data_lines'] = len(self.data)
        if self.api_protocol == 'responses' and self.record.get('response_terminal_event') in {
                'error', 'response.failed', 'response.incomplete'}:
            raise ValueError('Responses terminal failed')
        if self.data:
            raise ValueError('unterminated SSE event')
        if self.api_protocol == 'responses' and not self.record.get('response_completed'):
            raise ValueError('Responses terminal missing')


def _repair_missing_tool_ids(lines: list[bytes]) -> tuple[list[bytes], int]:
    """Give MiMo's id-less call an identity before its first streamed delta.

    Inspect the whole bounded response first: a later provider id always wins.
    This changes transport correlation only; Runtime/Core still validate the
    original tool name, arguments, and effect authorization.
    """
    events: list[dict | None] = []
    first: dict[tuple[int, int], tuple[int, int, int]] = {}
    provider_ids: set[str] = set()
    has_id: set[tuple[int, int]] = set()
    malformed_id: set[tuple[int, int]] = set()
    for line_index, line in enumerate(lines):
        event = None
        if line.startswith(b"data: ") and line[6:].rstrip(b"\r") != b"[DONE]":
            value = json.loads(line[6:])
            if isinstance(value, dict):
                event = value
                for choice_position, choice in enumerate(value.get("choices") or []):
                    if not isinstance(choice, dict):
                        continue
                    choice_index = choice.get("index", 0)
                    if type(choice_index) is not int or choice_index < 0:
                        continue
                    delta = choice.get("delta")
                    if not isinstance(delta, dict):
                        continue
                    for call_position, call in enumerate(delta.get("tool_calls") or []):
                        if not isinstance(call, dict):
                            continue
                        tool_index = call.get("index")
                        if type(tool_index) is not int or tool_index < 0:
                            continue
                        key = (choice_index, tool_index)
                        first.setdefault(key, (line_index, choice_position, call_position))
                        call_id = call.get("id")
                        if isinstance(call_id, str) and call_id:
                            provider_ids.add(call_id)
                            has_id.add(key)
                        elif call_id is not None:
                            malformed_id.add(key)
        events.append(event)

    repaired = 0
    for key, (line_index, choice_position, call_position) in first.items():
        if key in has_id or key in malformed_id:
            continue
        call = events[line_index]["choices"][choice_position]["delta"]["tool_calls"][call_position]
        while True:
            synthetic = f"call_relay_{secrets.token_hex(12)}_{key[1]}"
            if synthetic not in provider_ids:
                break
        provider_ids.add(synthetic)
        call["id"] = synthetic
        repaired += 1

    output = []
    for line, event in zip(lines, events):
        output.append(
            b"data: " + json.dumps(event, ensure_ascii=False, separators=(",", ":")).encode()
            if event is not None else line
        )
    return output, repaired


class _UpstreamDeadlineExceeded(TimeoutError):
    pass


class _RelayClosedBeforeDispatch(Exception):
    pass


class _ManagedUpstreamResponse:
    """Own a loopback HTTP socket so total and idle bounds stay distinct."""

    def __init__(self, url, body, headers, idle_seconds, total_seconds):
        target = urllib.parse.urlsplit(url)
        self.deadline = time.monotonic() + total_seconds
        self.idle_seconds = idle_seconds
        self.connection = http.client.HTTPConnection(target.hostname, target.port,
            timeout=min(idle_seconds, total_seconds))
        self.response = None
        self.socket = None
        self.timer = None
        self.expired = threading.Event()
        try:
            self.connection.connect()
            self.socket = self.connection.sock
            self._arm()
            # read1 is bounded per call, but HTTP header readline and bounded
            # error-body read can otherwise reset socket idle time repeatedly.
            # Own the socket so one wall deadline also interrupts those reads.
            self.timer = threading.Timer(max(0, self.deadline-time.monotonic()), self._expire)
            self.timer.daemon = True
            self.timer.start()
            self.connection.request('POST', target.path, body=body, headers=headers)
            self._arm()
            self.response = self.connection.getresponse()
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded')
            self.status, self.headers = self.response.status, self.response.headers
        except Exception:
            self.close()
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded') from None
            raise

    def _expire(self):
        self.expired.set()
        try:
            self.socket.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def _arm(self):
        remaining = self.deadline - time.monotonic()
        if remaining <= 0:
            raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded')
        self.socket.settimeout(min(self.idle_seconds, remaining))

    def read1(self, size):
        if self.response.isclosed():
            return b''
        self._arm()
        try:
            chunk = self.response.read1(size)
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded')
            return chunk
        except (OSError, http.client.HTTPException):
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded') from None
            raise

    def read(self, size):
        if self.response.isclosed():
            return b''
        self._arm()
        try:
            chunk = self.response.read(size)
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded')
            return chunk
        except (OSError, http.client.HTTPException):
            if self.expired.is_set() or time.monotonic() >= self.deadline:
                raise _UpstreamDeadlineExceeded('upstream absolute deadline exceeded') from None
            raise

    def close(self):
        if self.timer is not None:
            self.timer.cancel()
        if self.response is not None:
            self.response.close()
        self.connection.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


class _AttemptLedger:
    """Append-only accounting evidence; never a replay or task authority."""

    MAX_LINE = 8192

    def __init__(self, path: Path, identity: str, limits: dict):
        if not re.fullmatch(r'[a-z0-9][a-z0-9-]{1,100}', identity):
            raise ValueError('ledger requires a bounded isolated identity')
        self.path = Path(path)
        self.sequence = 0
        self.previous = '0' * 64
        self.failed = False
        self.length = 0
        # O_EXCL also refuses empty ledgers left by a failed admission.
        fd = os.open(self.path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            stat = os.fstat(fd)
            self.file_identity = (stat.st_dev, stat.st_ino)
            os.fsync(fd)
        finally:
            os.close(fd)
        if os.name == 'posix':
            directory = os.open(self.path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        self.append('opened', {'identity': identity, 'limits': limits})

    def append(self, kind: str, data: dict):
        if self.failed:
            raise OSError('ledger write previously failed')
        row = {'version': 1, 'sequence': self.sequence + 1,
            'previous_sha256': self.previous, 'kind': kind,
            'recorded_at_ms': int(time.time() * 1000), 'data': data}
        encoded = json.dumps(row, sort_keys=True, separators=(',', ':')).encode()
        row['sha256'] = hashlib.sha256(encoded).hexdigest()
        encoded = json.dumps(row, sort_keys=True, separators=(',', ':')).encode() + b'\n'
        if len(encoded) > self.MAX_LINE:
            self.failed = True
            raise OSError('bounded ledger record exceeded')
        try:
            # Never recreate a deleted journal or append past an unobserved
            # replacement/truncation. Losing the evidence path fences traffic.
            with self.path.open('r+b') as stream:
                stat = os.fstat(stream.fileno())
                if (self.path.is_symlink() or stat.st_size != self.length
                        or (stat.st_dev, stat.st_ino) != self.file_identity):
                    raise OSError('ledger path changed')
                stream.seek(0, os.SEEK_END)
                stream.write(encoded)
                stream.flush()
                os.fsync(stream.fileno())
        except OSError:
            self.failed = True
            raise
        self.sequence = row['sequence']
        self.previous = row['sha256']
        self.length += len(encoded)


def inspect_attempt_ledger(path: Path, *, include_attempts=False) -> dict:
    """Read bounded durable prefix; unfinished calls retain full reservations.

    This export cannot authorize resume, replace a final receipt, or establish
    vendor billing. A torn/corrupt tail is reported, never silently repaired.
    """
    previous = '0' * 64
    sequence = 0
    identity = None
    limits = None
    attempts = {}
    quota_resumes = set()
    output_regenerations = set()
    forward_ceiling = None
    window_changes = 0
    refusals = []
    closed = False
    error = None
    try:
        with Path(path).open('rb') as stream:
            while line := stream.readline(_AttemptLedger.MAX_LINE + 1):
                if len(line) > _AttemptLedger.MAX_LINE or not line.endswith(b'\n'):
                    raise ValueError('partial_or_oversized_tail')
                row = json.loads(line)
                sha = row.pop('sha256')
                if (row['version'] != 1 or row['sequence'] != sequence + 1
                        or row['previous_sha256'] != previous or sha != hashlib.sha256(
                            json.dumps(row, sort_keys=True, separators=(',', ':')).encode()).hexdigest()):
                    raise ValueError('ledger_chain_invalid')
                data = row['data']
                kind = row['kind']
                if kind == 'opened':
                    if sequence or not re.fullmatch(r'[a-z0-9][a-z0-9-]{1,100}', data['identity']):
                        raise ValueError('ledger_header_invalid')
                    limits = data['limits']
                    if (type(limits.get('max_output_limit_regenerations',0)) is not int
                            or not 0 <= limits.get('max_output_limit_regenerations',0) <= 8):
                        raise ValueError('ledger_output_recovery_limit_invalid')
                    if type(limits['max_requests']) is not int or not 1 <= limits['max_requests'] <= 10000:
                        raise ValueError('ledger_limit_invalid')
                    identity = data['identity']
                    forward_ceiling=limits["max_requests"]
                    if type(limits.get('allow_fresh_chat_decisions_after_unknown',False)) is not bool:
                        raise ValueError('ledger_fresh_chat_policy_invalid')
                elif kind == 'not_forwarded':
                    if (limits is None or closed or data.get("forwards")!=len(attempts) or
                        data.get("reason") not in {"request_limit","input_limit","output_limit","price_limit","budget_exceeded"} or
                        len(refusals)>=limits["max_requests"]+4 or
                        not re.fullmatch(r"v1/[0-9a-f-]{36}/[0-9a-f]{64}", data.get("binding","")) or
                        (data.get("operation_id") is not None and not re.fullmatch(r"[0-9a-f-]{36}",data["operation_id"]))):
                        raise ValueError("invalid_preforward_receipt")
                    refusals.append(data)
                elif kind == 'forward_window':
                    if (limits is None or closed or data.get("previous")!=forward_ceiling or
                        type(data.get("ceiling")) is not int or not len(attempts)<=data["ceiling"]<=limits["max_requests"] or
                        data.get("settled_forwards")!=len(attempts) or any(a["state"]!="completed" for a in attempts.values())):
                        raise ValueError("invalid_operator_forward_window")
                    forward_ceiling=data["ceiling"];window_changes+=1
                elif kind == 'admitted':
                    attempt = data['attempt']
                    if (limits is None or closed or type(attempt) is not int
                            or attempt != len(attempts) + 1 or attempt > forward_ceiling
                            or any(type(data[key]) is not int or data[key] < 0 for key in (
                                'input_tokens_reservation', 'output_tokens_reservation'))):
                        raise ValueError('ledger_admission_invalid')
                    source = data.get('regeneration_of_output_limit')
                    if data.get('fresh_decision_after_unknown'):
                        unknown=[row for row in attempts.values() if row['state']=='usage_unknown']
                        if (not limits.get('allow_fresh_chat_decisions_after_unknown') or not unknown
                                or not all(row['finished'] for row in unknown)
                                or data.get('prior_unknown_attempts') != [row['attempt'] for row in unknown]
                                or not re.fullmatch('[0-9a-f]{64}',data.get('request_input_sha256',''))
                                or any(data['request_input_sha256']==row.get('request_input_sha256')
                                    or data.get('request_sha256')==row.get('request_sha256') for row in unknown)
                                or data.get('retry_of_unknown_stream') or data.get('retry_of_unknown_408')):
                            raise ValueError('ledger_fresh_chat_decision_invalid')
                    if source is not None:
                        prior = attempts.get(source) if type(source) is int else None
                        if (prior is None or not prior['finished'] or prior['state'] != 'usage_unknown'
                                or prior.get('output_limit_regeneration_allowed') is not True
                                or source in output_regenerations
                                or len(output_regenerations) >= limits.get('max_output_limit_regenerations',0)
                                or data.get('output_limit_recovery_index') != len(output_regenerations)+1
                                or not re.fullmatch('[0-9a-f]{64}',data.get('request_input_sha256',''))
                                or any(data['request_input_sha256'] == x.get('request_input_sha256')
                                    for x in attempts.values() if x.get('output_limit_regeneration_allowed'))
                                or data.get('retry_of_unknown_stream') or data.get('retry_of_unknown_408')):
                            raise ValueError('ledger_output_regeneration_invalid')
                        output_regenerations.add(source)
                    attempts[attempt] = dict(data, state='unsettled', finished=False)
                elif kind == 'finished':
                    attempt = data['attempt']
                    if attempt not in attempts or attempts[attempt]['finished']:
                        raise ValueError('ledger_settlement_invalid')
                    if ('response_id_conflict' in data and data['response_id_conflict'] is not True
                            or 'response_id_sha256' in data and (
                                'response_id_conflict' in data
                                or not isinstance(data['response_id_sha256'], str)
                                or not re.fullmatch(r'[0-9a-f]{64}', data['response_id_sha256']))):
                        raise ValueError('ledger_response_identity_invalid')
                    if data['state'] == 'completed':
                        if "billing" in data and not valid_billing_observation(data["billing"]):
                            raise ValueError("ledger_billing_observation_invalid")
                        if (any(type(data[key]) is not int or data[key] < 0 for key in (
                                'input_tokens', 'output_tokens', 'cached_input_tokens'))
                                or data['cached_input_tokens'] > data['input_tokens']):
                            raise ValueError('ledger_usage_invalid')
                        if "cache_write" in data and not valid_cache_settlement(data):
                            raise ValueError("ledger_cache_observation_invalid")
                    elif data['state'] != 'usage_unknown':
                        raise ValueError('ledger_state_invalid')
                    if data.get('output_limit_regeneration_allowed') is True:
                        if (not limits.get('max_output_limit_regenerations') or data['state'] != 'usage_unknown'
                                or data.get('response_terminal_event') != 'response.incomplete'
                                or data.get('response_incomplete_reason') != 'max_output_tokens'
                                or data.get('response_incomplete_reason_state') != 'recognized'
                                or data.get('output_limit_recovery_boundary') != 'buffered_function_inference_v1'
                                or data.get('forwarded_response_bytes') != 0
                                or not re.fullmatch('[0-9a-f]{64}',attempts[attempt].get('request_input_sha256',''))):
                            raise ValueError('ledger_output_regeneration_boundary_invalid')
                    attempts[attempt].update(data, finished=True)
                elif kind == 'quota_retry_authorized':
                    attempt = data['attempt']
                    prior = attempts.get(attempt)
                    if (closed or not prior or not prior['finished'] or prior['state'] != 'usage_unknown'
                            or not prior.get('quota_wait_candidate') or attempt in quota_resumes
                            or data['reset_at_ms'] != prior.get('quota_reset_at_ms')
                            or data['request_sha256'] != prior['request_sha256']
                            or not data['reset_at_ms'] <= data['observed_at_ms'] <= data['authorized_at_ms'] < data['deadline_ms']
                            or not re.fullmatch('[0-9a-f]{64}',data['account_fingerprint'])):
                        raise ValueError('quota_retry_record_invalid')
                    quota_resumes.add(attempt)
                    prior.update(quota_retry_authorized=True,retry_record_durable=True)
                elif kind == 'quota_resumed':
                    attempt = data['attempt']
                    prior = attempts.get(attempt)
                    if (closed or not prior or not prior['finished'] or prior['state'] != 'usage_unknown'
                            or not prior.get('quota_wait_candidate') or attempt in quota_resumes
                            or data['reset_at_ms'] != prior.get('quota_reset_at_ms')
                            or not data['reset_at_ms'] <= data['observed_at_ms'] <= data['resumed_at_ms'] < data['deadline_ms']
                            or not re.fullmatch('[0-9a-f]{64}', data['checkpoint_sha256'])
                            or not re.fullmatch('[0-9a-f]{64}', data['account_fingerprint'])):
                        raise ValueError('quota_resume_record_invalid')
                    quota_resumes.add(attempt)
                    prior['quota_resumed'] = True
                elif kind == 'closed':
                    if identity is None or closed:
                        raise ValueError('ledger_close_invalid')
                    closed = True
                else:
                    raise ValueError('ledger_record_invalid')
                sequence += 1
                previous = sha
                if sequence > 30002:
                    raise ValueError('ledger_record_bound')
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        error = 'ledger_unreadable_or_invalid_tail'
    if identity is None and error is None:
        error = 'ledger_header_missing'
    unresolved = [row for row in attempts.values() if row['state'] != 'completed']
    completed = [row for row in attempts.values() if row['state'] == 'completed']
    return {'mode': 'recovered_accounting_evidence', 'identity': identity,
        'may_resume': False, 'valid_records': sequence, 'last_sha256': previous,
        'counts_cover_only_valid_prefix': True,
        'attempt_count_complete': closed and error is None,
        'ledger_error': error, 'admission_closed': closed,
        'usage_complete': closed and not unresolved and error is None,
        'requires_review': not closed or bool(unresolved) or error is not None,
        'attempts_admitted': len(attempts), 'attempts_settled': len(completed),
        'quota_resumes': len(quota_resumes),
        'forward_window_changes': window_changes,
        'not_forwarded': refusals,
        'output_limit_regenerations': len(output_regenerations),
        'stream_retry_reissues': sum(row.get('retry_of_unknown_stream') is True
            for row in attempts.values()),
        'input_tokens_committed': sum(row['input_tokens'] for row in completed),
        'cached_input_tokens_committed': sum(row['cached_input_tokens'] for row in completed),
        'output_tokens_committed': sum(row['output_tokens'] for row in completed),
        'input_tokens_reserved': sum(row['input_tokens_reservation'] for row in unresolved),
        'output_tokens_reserved': sum(row['output_tokens_reservation'] for row in unresolved),
        'unresolved_attempts': unresolved, 'limits': limits,
        **({'attempt_records': list(attempts.values())} if include_attempts else {})}


def _json_nonspace(text, start):
    while start < len(text) and text[start] in " \t\r\n":
        start += 1
    return start


def _json_member_spans(text, start, wanted):
    """Find the exact value spans of the routing fields in a JSON object."""
    decoder = json.JSONDecoder()
    index = _json_nonspace(text, start)
    if text[index:index + 1] != "{":
        raise ValueError("routing fields require a JSON object")
    index = _json_nonspace(text, index + 1)
    found = {}
    while text[index:index + 1] != "}":
        key, end = decoder.raw_decode(text, index)
        colon = _json_nonspace(text, end)
        if not isinstance(key, str) or text[colon:colon + 1] != ":":
            raise ValueError("invalid routing object")
        value_start = _json_nonspace(text, colon + 1)
        _, value_end = decoder.raw_decode(text, value_start)
        if key in wanted:
            if key in found:
                raise ValueError("duplicate routing field")
            found[key] = (value_start, value_end)
        index = _json_nonspace(text, value_end)
        if text[index:index + 1] == "}":
            break
        if text[index:index + 1] != ",":
            raise ValueError("invalid routing object separator")
        index = _json_nonspace(text, index + 1)
    if found.keys() != wanted:
        raise ValueError("missing routing field")
    return found


def _rewrite_pinned_route(body, request, model, partition):
    """Rewrite only the quoted model and leading prefix on the incoming wire."""
    text = body.decode("utf-8-sig")
    fields = {"model", "messages"} if partition is not None else {"model"}
    spans = _json_member_spans(text, 0, fields)
    edits = [(*spans["model"], json.dumps(model, ensure_ascii=False))]
    request["model"] = model
    if partition is not None:
        leading = request.get("messages")
        first = leading[0] if isinstance(leading, list) and leading else None
        if (not isinstance(first, dict) or first.get("role") not in {"system", "developer"}
                or not isinstance(first.get("content"), str)):
            raise ValueError("Go cache partition requires a leading text instruction")
        start = spans["messages"][0]
        if text[start:start + 1] != "[":
            raise ValueError("Go cache partition requires messages")
        content = _json_member_spans(text, start + 1, {"content", "role"})["content"][0]
        if text[content:content + 1] != '"':
            raise ValueError("Go cache partition requires a JSON string")
        edits.append((content + 1, content + 1, json.dumps(partition, ensure_ascii=False)[1:-1]))
        first["content"] = partition + first["content"]
    for begin, end, replacement in sorted(edits, reverse=True):
        text = text[:begin] + replacement + text[end:]
    return text.encode("utf-8")


class CredentialRelay:
    def __init__(self, *, upstream: str, credential: str, model: str,
                 upstream_model: str | None = None,
                 upstream_session_id: str | None = None,
                 upstream_cache_partition: str | None = None,
                 required_service_tier: str | None = None,
                 bind: str = "127.0.0.1", max_requests: int = 40,
                 max_body_bytes: int = 262144, max_output_tokens: int = 8192,
                 max_input_tokens_total: int | None = None,
                 max_output_tokens_total: int | None = None,
                 max_reported_output_tokens_per_request: int | None = None,
                 max_reported_total_tokens_per_request: int | None = None,
                 reported_usage_policy: str = "strict_per_request",
                 max_peak_miss_usd: int | None = None,
                 input_price_milli_usd_per_million: int = 300,
                 cached_input_price_milli_usd_per_million: int | None = None,
                 output_price_milli_usd_per_million: int = 1200,
                 api_safe_tool_names: bool = False,
                 prefer_max_completion_tokens: bool = False,
                 omit_stream_options: bool = False,
                 min_request_interval_ms: int = 0,
                 upstream_timeout_secs: int = 120,
                 repair_missing_tool_call_ids: bool = False,
                 normalize_magpie_tool_item_ids: bool = False,
                 responses_tool_item_id_policy: str | None = None,
                 api_protocol: str = "chat",
                 allow_unauthenticated_loopback: bool = False,
                 max_retryable_408_retries: int = 0,
                 max_retryable_stream_retries: int = 0,
                 max_output_limit_regenerations: int = 0,
                 max_stream_retries_per_request: int = 2,
                 max_consecutive_unknown_attempts: int = 3,
                 allow_fresh_chat_decisions_after_unknown: bool = False,
                 retry_headroom_requests: int = 1,
                 stream_retry_base_delay_seconds: int = 0,
                 buffered_inference_only: bool = False,
                 require_retry_authorization: bool = False,
                 upstream_total_timeout_secs: float | None = None,
                 retry_record_path: Path | None = None,
                 attempt_ledger_path: Path | None = None,
                 ledger_identity: str | None = None,
                 standard_cyber_safeguards: bool = False,
                 single_file_edit_patch: bool = False,
                 request_context_markers: dict[str, str] | None = None,
                 trace_wire_prefix: bool = False,
                 max_sse_line_bytes: int = 1024 * 1024,
                 sse_storage_policy: str = "strict_line",
                 discard_unrequested_encrypted_reasoning: bool = False,
                 quota_suspension: bool = False,
                 quota_account_fingerprint: str | None = None):
        if type(quota_suspension) is not bool or quota_suspension and not (
                require_retry_authorization and buffered_inference_only and attempt_ledger_path is not None
                and isinstance(quota_account_fingerprint, str)
                and re.fullmatch('[0-9a-f]{64}', quota_account_fingerprint)):
            raise ValueError('quota suspension requires buffered inference, durable accounting and pinned account')
        if (type(max_output_limit_regenerations) is not int or not 0 <= max_output_limit_regenerations <= 8
                or max_output_limit_regenerations and not (
                    api_protocol == 'responses' and buffered_inference_only and require_retry_authorization
                    and attempt_ledger_path is not None and max_input_tokens_total is not None
                    and max_output_tokens_total is not None)):
            raise ValueError('output regeneration requires bounded buffered Responses and durable accounting')
        if (type(allow_fresh_chat_decisions_after_unknown) is not bool
                or allow_fresh_chat_decisions_after_unknown and not (
                    api_protocol == 'chat' and not require_retry_authorization
                    and attempt_ledger_path is not None and max_input_tokens_total is not None
                    and max_output_tokens_total is not None
                    and 2 <= max_consecutive_unknown_attempts <= 100)):
            raise ValueError('fresh Chat decisions require explicit bounded durable accounting')
        self.allow_fresh_chat_decisions_after_unknown = allow_fresh_chat_decisions_after_unknown
        self.max_output_limit_regenerations = max_output_limit_regenerations
        self.output_limit_regenerations_used = 0
        self.output_limit_regeneration_pending = None
        self.output_limit_regeneration_recovered = False
        self.output_limited_input_hashes = set()
        self.quota_suspension = quota_suspension
        self.quota_account_fingerprint = quota_account_fingerprint
        self._quota_wait = None
        self.quota_resume_count = 0
        self.quota_control_failed = False
        self.quota_deadline_ms = None
        self.quota_stop_reason = None
        # Large typed Responses events may exceed the historical line cap.
        # Require an explicit finite choice, always within the total response
        # bound; exceeding either bound still preserves unknown reservations.
        if type(max_sse_line_bytes) is not int or not 1 <= max_sse_line_bytes <= 8 * 1024 * 1024:
            raise ValueError("SSE line byte cap must be an integer within 1..8388608")
        self.max_sse_line_bytes = max_sse_line_bytes
        if sse_storage_policy not in {"strict_line", "response_envelope"}:
            raise ValueError("unsupported SSE storage policy")
        if sse_storage_policy == "response_envelope" and not (
            api_protocol == "responses" and api_safe_tool_names
            and buffered_inference_only and require_retry_authorization
        ):
            raise ValueError("response envelope requires fully buffered typed Responses accounting")
        # In the fully buffered lane an event is part of the same bounded
        # response, not an independent token/output limit. Preserve complete
        # requested reasoning, arguments and text within that storage budget.
        # Legacy unbuffered/strict callers retain their configured line limit.
        self.sse_storage_policy = sse_storage_policy
        # Framing and retained transport are different resource bounds.
        # A complete response contains repeated snapshots and metadata as
        # well as model output. Do not treat their serialized sum as a token
        # budget. Keep both finite; Native still validates its own semantic
        # response-state/request bounds before any tool effects are delivered.
        self.max_buffered_response_bytes = (32 if sse_storage_policy == 'response_envelope' else 8) * 1024 * 1024
        self.effective_sse_event_bytes = (
            self.max_buffered_response_bytes
            if sse_storage_policy == "response_envelope" else max_sse_line_bytes
        )
        for value in (max_reported_output_tokens_per_request, max_reported_total_tokens_per_request):
            if value is not None and (type(value) is not int or value <= 0):
                raise ValueError("reported token limits must be positive integers")
        if max_reported_output_tokens_per_request is not None and max_reported_output_tokens_per_request < max_output_tokens:
            raise ValueError("reported output limit cannot be below the requested output limit")
        self.max_reported_output_tokens_per_request = max_reported_output_tokens_per_request
        self.max_reported_total_tokens_per_request = max_reported_total_tokens_per_request
        if reported_usage_policy not in {"strict_per_request", "aggregate_budget"}:
            raise ValueError("unsupported reported usage policy")
        if reported_usage_policy == "aggregate_budget" and (
            max_input_tokens_total is None or max_output_tokens_total is None
            or attempt_ledger_path is None or not require_retry_authorization
        ):
            raise ValueError("aggregate usage policy requires finite run budgets and durable serial accounting")
        self.reported_usage_policy = reported_usage_policy
        if discard_unrequested_encrypted_reasoning and (
            api_protocol != "responses" or not api_safe_tool_names
        ):
            raise ValueError("reasoning compaction requires typed Responses rewriting")
        self.discard_unrequested_encrypted_reasoning = discard_unrequested_encrypted_reasoning
        if request_context_markers is not None and not isinstance(request_context_markers, dict):
            raise ValueError("context markers must be a bounded mapping")
        if request_context_markers is not None and (
            len(request_context_markers) > 8 or any(
                not isinstance(key, str) or not re.fullmatch(r"[a-z][a-z0-9_]{0,63}", key)
                or not isinstance(value, str) or not 1 <= len(value) <= 256
                for key, value in request_context_markers.items()
            )
        ):
            raise ValueError("context markers must be bounded operator-defined labels")
        self.request_context_markers = dict(request_context_markers or {})
        self.trace_wire_prefix = trace_wire_prefix
        self.previous_wire_prefix = None
        if (not credential and not allow_unauthenticated_loopback) or min(
            max_requests, max_body_bytes, max_output_tokens
        ) <= 0:
            raise ValueError("credential and positive trial limits are required")
        target = urllib.parse.urlsplit(upstream)
        self.local_loopback = (
            target.scheme == 'http' and target.hostname == '127.0.0.1'
            and bool(target.port) and target.username is None and target.password is None
        )
        if allow_unauthenticated_loopback:
            if credential or not self.local_loopback:
                raise ValueError("anonymous upstream must be HTTP on 127.0.0.1")
        go_session = (self.local_loopback and api_protocol == 'chat'
                      and attempt_ledger_path is not None and isinstance(upstream_model, str)
                      and re.fullmatch(r'opencode-go/[A-Za-z0-9][A-Za-z0-9_.-]{0,95}', upstream_model)
                      and isinstance(upstream_session_id, str)
                      and re.fullmatch(r'[A-Za-z0-9_.-]{1,128}', upstream_session_id))
        if upstream_session_id is not None and not go_session:
            raise ValueError('a Go session requires a pinned local Chat route and a durable ledger')
        if upstream_cache_partition is not None and not (
                go_session and isinstance(upstream_cache_partition, str)
                and re.fullmatch(r'[0-9a-f]{32}', upstream_cache_partition)):
            raise ValueError('a test cache partition requires a pinned Go session')
        if upstream_model is not None and not (
            (allow_unauthenticated_loopback or go_session)
            and (api_protocol == 'responses' or (api_protocol == 'chat' and attempt_ledger_path is not None))
            and isinstance(upstream_model, str)
            and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.:/-]{0,127}', upstream_model)
        ):
            raise ValueError('upstream model requires an explicit bounded loopback route; Chat requires a durable ledger')
        if not 0 <= max_retryable_408_retries <= 4:
            raise ValueError("retryable HTTP 408 retries must be within 0..4")
        if type(max_retryable_stream_retries) is not int or not 0 <= max_retryable_stream_retries <= 10000:
            raise ValueError('stream retry allowance must be an integer within 0..10000')
        if type(max_stream_retries_per_request) is not int or not 0 <= max_stream_retries_per_request <= 10000:
            raise ValueError('per-request stream retry allowance must be an integer within 0..10000')
        if (type(max_consecutive_unknown_attempts) is not int
                or not 1 <= max_consecutive_unknown_attempts <= 10000):
            raise ValueError('consecutive unknown allowance must be an integer within 1..10000')
        if type(retry_headroom_requests) is not int or not 1 <= retry_headroom_requests <= 16:
            raise ValueError('retry headroom must be an integer within 1..16 requests')
        if (type(stream_retry_base_delay_seconds) is not int
                or not 0 <= stream_retry_base_delay_seconds <= 60):
            raise ValueError('stream retry cooldown must be an integer within 0..60 seconds')
        if stream_retry_base_delay_seconds and not require_retry_authorization:
            raise ValueError('stream retry cooldown requires the trusted retry authorization gate')
        if max_retryable_stream_retries and (api_protocol != 'responses' or not buffered_inference_only):
            raise ValueError('stream retries require trusted buffered Responses inference')
        if type(buffered_inference_only) is not bool:
            raise ValueError('buffered inference boundary must be a boolean')
        if max_retryable_stream_retries and retry_record_path is None:
            raise ValueError('stream retries require a fresh durable retry record path')
        if max_peak_miss_usd is not None and max_peak_miss_usd <= 0:
            raise ValueError("peak-miss USD cap must be positive")
        cached_input_price = (
            input_price_milli_usd_per_million
            if cached_input_price_milli_usd_per_million is None
            else cached_input_price_milli_usd_per_million
        )
        if min(input_price_milli_usd_per_million, cached_input_price,
               output_price_milli_usd_per_million) <= 0:
            raise ValueError("positive provider prices are required")
        if not 0 <= min_request_interval_ms <= 60_000:
            raise ValueError("request interval must be within 0..60000 ms")
        if not 30 <= upstream_timeout_secs <= 1500:
            raise ValueError("upstream idle timeout must be within 30..1500 seconds")
        if type(require_retry_authorization) is not bool:
            raise ValueError('retry authorization boundary must be boolean')
        if upstream_total_timeout_secs is not None and (
            type(upstream_total_timeout_secs) not in (int, float)
            or not math.isfinite(upstream_total_timeout_secs)
            or not .01 <= upstream_total_timeout_secs <= 1800):
            raise ValueError('upstream total timeout must be finite within .01..1800 seconds')
        if require_retry_authorization and not (
            allow_unauthenticated_loopback and api_protocol == 'responses'
            and api_safe_tool_names and buffered_inference_only
            and retry_record_path is not None and attempt_ledger_path is not None
            and upstream_total_timeout_secs is not None):
            raise ValueError('retry authorization requires buffered loopback Responses with durable records and deadline')
        self.require_retry_authorization = require_retry_authorization
        if type(normalize_magpie_tool_item_ids) is not bool or normalize_magpie_tool_item_ids and (
                model != 'zcode/GLM-5.3-Flash' or upstream_model != model):
            raise ValueError('Magpie item-id normalization requires an explicit buffered local GLM route')
        if responses_tool_item_id_policy is not None and (
                not isinstance(responses_tool_item_id_policy, str)
                or responses_tool_item_id_policy not in {'strict', 'recorded_call_id_alias'}):
            raise ValueError('unsupported Responses tool item-id policy')
        if normalize_magpie_tool_item_ids and responses_tool_item_id_policy == 'strict':
            raise ValueError('conflicting legacy and generic Responses tool item-id policies')
        self.responses_tool_item_id_policy = responses_tool_item_id_policy or (
            'recorded_call_id_alias' if normalize_magpie_tool_item_ids else 'strict')
        if self.responses_tool_item_id_policy == 'recorded_call_id_alias' and not (
                require_retry_authorization and api_protocol == 'responses'
                and urllib.parse.urlsplit(upstream).hostname in {'127.0.0.1', 'localhost', '::1'}
                and not repair_missing_tool_call_ids):
            raise ValueError('recorded call-id aliases require buffered local Responses with durable accounting')
        # The old flag is a requested compatibility spelling, not a second
        # effective policy or a model-based automatic selection rule.
        self.normalize_magpie_tool_item_ids = normalize_magpie_tool_item_ids
        self.upstream_total_timeout_secs = upstream_total_timeout_secs
        if repair_missing_tool_call_ids and not api_safe_tool_names:
            raise ValueError("tool-id repair requires the bounded API-safe SSE path")
        if api_protocol not in {"chat", "responses"}:
            raise ValueError("API protocol must be chat or responses")
        if standard_cyber_safeguards and api_protocol != "responses":
            raise ValueError("standard cyber safeguards require the Responses API")
        if single_file_edit_patch and (api_protocol != "responses" or not api_safe_tool_names):
            raise ValueError(
                "single-file edit.patch guard requires Responses API-safe tool names"
            )
        self.api_protocol = api_protocol
        self.standard_cyber_safeguards = standard_cyber_safeguards
        self.single_file_edit_patch = single_file_edit_patch
        self.upstream = upstream.rstrip("/") + (
            "/responses" if api_protocol == "responses" else "/chat/completions"
        )
        if required_service_tier is not None and _service_tier_diagnostic(required_service_tier) is None:
            raise ValueError('unsupported required service tier')
        self.required_service_tier = required_service_tier
        self.credential, self.model = credential, model
        self.upstream_model = upstream_model
        self.upstream_session_id = upstream_session_id
        self.upstream_cache_partition = upstream_cache_partition
        self._cache_prefix = (
            f"Cache measurement identifier: {upstream_cache_partition}.\n"
            if upstream_cache_partition is not None else None
        )
        self.token = "trial-" + secrets.token_urlsafe(32)
        self._budget_feedback_scope = secrets.token_hex(16)
        self.max_requests, self.max_body_bytes = max_requests, max_body_bytes
        self.operator_forward_ceiling=max_requests
        self.preforward_bindings=set()
        self.max_output_tokens = max_output_tokens
        self.max_input_tokens_total = max_input_tokens_total
        self.max_output_tokens_total = max_output_tokens_total
        self.max_peak_miss_usd = max_peak_miss_usd
        # A milli-USD per million tokens is one nano-USD per token.
        self.input_price_milli_usd_per_million = input_price_milli_usd_per_million
        self.cached_input_price_milli_usd_per_million = cached_input_price
        self.cached_input_price_is_assumed = cached_input_price_milli_usd_per_million is None
        self.output_price_milli_usd_per_million = output_price_milli_usd_per_million
        self.api_safe_tool_names = api_safe_tool_names
        self.prefer_max_completion_tokens = prefer_max_completion_tokens
        self.omit_stream_options = omit_stream_options
        self.min_request_interval_ms = min_request_interval_ms
        self.upstream_timeout_secs = upstream_timeout_secs
        self.repair_missing_tool_call_ids = repair_missing_tool_call_ids
        self.next_upstream_at = 0.0
        self.input_tokens_reserved = 0
        self.output_tokens_reserved = 0
        self.input_tokens_committed = 0
        self.cached_input_tokens_committed = 0
        self.output_tokens_committed = 0
        self.budget_unknown = False
        self.budget_exceeded = False
        self.max_retryable_408_retries = max_retryable_408_retries
        self.retryable_408_retries_used = 0
        self.retryable_408_retry_hash: bytes | None = None
        self.retryable_408_recovered = False
        self.max_retryable_stream_retries = max_retryable_stream_retries
        self.max_stream_retries_per_request = max_stream_retries_per_request
        self.max_consecutive_unknown_attempts = max_consecutive_unknown_attempts
        self.retry_headroom_requests = retry_headroom_requests
        self.stream_retry_base_delay_seconds = stream_retry_base_delay_seconds
        self.consecutive_unknown_attempts = 0
        self.retry_admission_stop_reason = None
        self.logical_request_count = 0
        self.buffered_inference_only = buffered_inference_only
        self.retryable_stream_retries_used = 0
        self.retryable_stream_retry_hash: bytes | None = None
        self.retryable_stream_chain_retries = 0
        self.retryable_stream_recovered = False
        self.retry_record_path = Path(retry_record_path) if retry_record_path is not None else None
        self.retry_record_write_failed = False
        self.retry_record_identity = None
        self.retry_record_length = 0
        if self.retry_record_path is not None:
            # The trusted host supplies a fresh private evidence path. Never
            # append a new window to a previous trial's existing journal.
            with self.retry_record_path.open('x', encoding='utf-8') as journal:
                journal.flush()
                os.fsync(journal.fileno())
                info = os.fstat(journal.fileno())
                self.retry_record_identity = (info.st_dev,info.st_ino)
        self.non_retryable_unknown = False
        self.ledger_write_failed = False
        self.ledger_closed_recorded = False
        self.attempt_ledger = None
        if attempt_ledger_path is not None:
            if ledger_identity is None or not 1 <= max_requests <= 10000:
                raise ValueError('durable ledger requires identity and bounded requests')
            self.attempt_ledger = _AttemptLedger(Path(attempt_ledger_path), ledger_identity, {
                'max_output_limit_regenerations':max_output_limit_regenerations,
                **({'allow_fresh_chat_decisions_after_unknown':True} if allow_fresh_chat_decisions_after_unknown else {}),
                **({'required_service_tier': required_service_tier} if required_service_tier is not None else {}),
                **({'logical_model': model, 'upstream_model': upstream_model}
                   if upstream_model is not None else {}),
                **({'normalize_magpie_tool_item_ids': True} if normalize_magpie_tool_item_ids else {}),
                'responses_tool_item_id_policy': self.responses_tool_item_id_policy,
                'max_requests': max_requests, 'input_cap': max_input_tokens_total,
                'output_cap': max_output_tokens_total, 'requested_output': max_output_tokens,
                'reported_output_limit': max_reported_output_tokens_per_request,
                'reported_total_limit': max_reported_total_tokens_per_request,
                'max_retryable_stream_retries': max_retryable_stream_retries,
                'max_stream_retries_per_request': max_stream_retries_per_request,
                'max_consecutive_unknown_attempts': max_consecutive_unknown_attempts,
                'retry_headroom_requests': retry_headroom_requests,
                **({'stream_retry_base_delay_seconds': stream_retry_base_delay_seconds}
                   if stream_retry_base_delay_seconds else {})})
        self.rejections: dict[str, int] = {}
        self.attempts: list[dict] = []
        self.lock = threading.Lock()
        self.idle = threading.Condition(self.lock)
        self.upstream_pacing = threading.Condition(self.lock)
        self.active_calls = 0
        self.closed = False
        relay = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def reject(self, code, reason=None, *, retry_authorized=False, retry_after_seconds=None,
                       incomplete_reason=None, output_regeneration=False, unforwarded=None):
                self.send_response(code)
                self.send_header("Content-Length", "0")
                if reason is not None:
                    self.send_header("X-Relay-Stop-Reason", reason)
                if unforwarded is not None:
                    self.send_header("X-Relay-Unforwarded", unforwarded)
                    self.send_header("Cache-Control", "no-store")
                if reason == 'usage_unknown' and incomplete_reason in _RESPONSES_INCOMPLETE_REASONS:
                    self.send_header('X-Relay-Incomplete-Reason', incomplete_reason)
                if output_regeneration:
                    self.send_header('X-Relay-Output-Limit-Recovery', 'buffered_new_decision_v1')
                if retry_authorized:
                    self.send_header('X-Relay-Retry-Authorized', 'buffered_function_inference_v1')
                    if retry_after_seconds is not None:
                        self.send_header('Retry-After', str(retry_after_seconds))
                if reason == 'quota_wait':
                    with relay.lock:
                        pause = copy.deepcopy(relay._quota_wait)
                    if pause and relay.quota_deadline_ms is not None:
                        self.send_header('X-Relay-Quota-Wait','buffered_function_quota_v1')
                        self.send_header('X-Relay-Quota-Token',pause['nonce'])
                        self.send_header('X-Relay-Quota-Deadline-Ms',str(relay.quota_deadline_ms))
                self.end_headers()

            def do_GET(self):
                if not hmac.compare_digest(self.headers.get('Authorization',''),'Bearer '+relay.token):
                    self.reject(401)
                    return
                parsed = urllib.parse.urlsplit(self.path)
                query = urllib.parse.parse_qs(parsed.query)
                if self.path == '/v1/budget-status':
                    value = relay.cumulative_budget_snapshot(
                        settle_timeout=0.16,
                        include_wire_reservation=self.headers.get('x-focus-input-reservation') == 'body-bytes-v1',
                    )
                    if value is None:
                        self.reject(503)
                        return
                    body = json.dumps(value,separators=(',',':')).encode()
                    self.send_response(200)
                    self.send_header('Content-Type','application/json')
                    self.send_header('Cache-Control','no-store')
                    self.send_header('Content-Length',str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if parsed.path != '/v1/quota-status' or set(query) != {'token'} or len(query['token']) != 1:
                    self.reject(404)
                    return
                token = query['token'][0]
                if not re.fullmatch('[0-9a-f]{64}',token):
                    self.reject(404)
                    return
                with relay.lock:
                    pause = relay._quota_wait
                    if not pause or not hmac.compare_digest(token,pause['nonce']):
                        value = None
                    else:
                        pause['client_poll_at_ms'] = int(time.time()*1000)
                        phase = ('stopped' if relay.closed or relay.ledger_write_failed or relay.quota_control_failed or relay.quota_stop_reason
                            or relay.quota_deadline_ms is None or pause['client_poll_at_ms'] >= relay.quota_deadline_ms
                            else 'ready' if pause['state'] == 'ready' and relay.retryable_stream_retry_hash is not None
                            else 'waiting' if pause['state'] == 'waiting' else 'stopped')
                        value = dict(schema='buffered_function_quota_v1',token=token,
                            deadline_ms=relay.quota_deadline_ms,phase=phase,retry_authorized=phase=='ready',
                            retry_after_seconds=pause.get('retry_after_seconds',0))
                if value is None:
                    self.reject(404)
                    return
                body = json.dumps(value,separators=(',',':')).encode()
                self.send_response(200)
                self.send_header('Content-Type','application/json')
                self.send_header('Cache-Control','no-store')
                self.send_header('Content-Length',str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                self.connection.settimeout(120)
                expected_path = ("/v1/responses" if relay.api_protocol == "responses"
                                 else "/v1/chat/completions")
                if self.path != expected_path:
                    self.reject(404)
                    return
                if not hmac.compare_digest(self.headers.get("Authorization", ""),
                                           "Bearer " + relay.token):
                    self.reject(401)
                    return
                try:
                    length = int(self.headers.get("Content-Length", "0"))
                    if not 0 < length <= relay.max_body_bytes:
                        raise ValueError()
                    body = self.rfile.read(length)
                    if len(body) != length:
                        raise ValueError()
                    incoming_body_len = len(body)
                    admission_ids = self.headers.get_all("X-Relay-Admission-Attempt") or []
                    unforwarded = None
                    if len(admission_ids)==1 and re.fullmatch(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}",admission_ids[0]):
                        unforwarded = "v1/" + admission_ids[0] + "/" + hashlib.sha256(body).hexdigest()
                    request = json.loads(body)
                    if not isinstance(request, dict) or request.get("model") != relay.model:
                        raise ValueError()
                    if relay.required_service_tier is not None and request.get('service_tier') != relay.required_service_tier:
                        raise ValueError('request service tier differs from the pinned plan')
                    if relay.upstream_model is not None:
                        # A host-pinned provider prefix is routing metadata,
                        # never a model-supplied switch or retry authority.
                        body = _rewrite_pinned_route(body, request, relay.upstream_model, relay._cache_prefix)
                        bounded_overhead = relay._input_reservation_overhead_bytes()
                        if (
                            bounded_overhead is not None
                            and len(body) + INPUT_RESERVATION_OVERHEAD_BYTES
                            > incoming_body_len + bounded_overhead
                        ):
                            raise ValueError('rewritten request exceeded bounded reservation margin')
                    if request.get("stream") is not True:
                        raise ValueError()
                    if relay.standard_cyber_safeguards:
                        access_programs = request.get("access_programs")
                        if access_programs is None:
                            access_programs = {}
                        if not isinstance(access_programs, dict):
                            raise ValueError()
                        access_programs = dict(access_programs)
                        access_programs["cyber"] = "standard"
                        request["access_programs"] = access_programs
                        body = json.dumps(
                            request, ensure_ascii=False, separators=(",", ":"),
                        ).encode()
                    if relay.api_protocol == "chat":
                        if request.get("n", 1) != 1 or "best_of" in request:
                            raise ValueError()
                        cap = request.get("max_tokens", request.get("max_completion_tokens"))
                        if "max_tokens" in request and "max_completion_tokens" in request:
                            raise ValueError()
                    else:
                        cap = request.get("max_output_tokens")
                    if type(cap) is not int or not 0 < cap <= relay.max_output_tokens:
                        raise ValueError()
                    aliases = {}
                    if relay.api_safe_tool_names:
                        body, aliases = _rewrite_request_tools(
                            request,
                            prefer_max_completion_tokens=relay.prefer_max_completion_tokens,
                            omit_stream_options=relay.omit_stream_options,
                            api_protocol=relay.api_protocol,
                            single_file_edit_patch=relay.single_file_edit_patch,
                        )
                    if len(body) > relay.max_body_bytes:
                        raise ValueError()
                except (ValueError, TypeError):
                    self.reject(400)
                    return
                body_digest = hashlib.sha256(body).digest()
                input_value = request.get('messages') if relay.api_protocol == 'chat' else request.get('input')
                input_digest = hashlib.sha256(json.dumps(input_value, sort_keys=True,
                    ensure_ascii=False,separators=(',',':')).encode()).hexdigest()
                safe_inference = (request.get('stream') is True and request.get('store') is False
                    and request.get('background', False) is False
                    and 'previous_response_id' not in request
                    and isinstance(request.get('tools', []), list)
                    and all(isinstance(tool, dict) and tool.get('type') == 'function'
                            for tool in request.get('tools', [])))
                if relay.require_retry_authorization and not safe_inference:
                    self.reject(400, 'unsafe_inference_boundary')
                    return
                safe_chat = (relay.api_protocol == 'chat' and request.get('stream') is True
                    and request.get('store') is not True and request.get('background',False) is False
                    and 'previous_response_id' not in request
                    and isinstance(request.get('messages'),list) and bool(request['messages'])
                    and isinstance(request.get('tools',[]),list)
                    and all(isinstance(tool,dict) and tool.get('type')=='function'
                            for tool in request.get('tools',[])))
                if relay.allow_fresh_chat_decisions_after_unknown and not safe_chat:
                    self.reject(400,'unsafe_fresh_chat_boundary')
                    return
                # Observe only boolean presence in final transformed wire data;
                # never persist prompt text, marker values or credentials.
                wire_markers = {key: value in body.decode("utf-8", errors="replace")
                                for key, value in relay.request_context_markers.items()}
                # A byte-sized reservation plus framing margin avoids the old
                # bytes/4 underestimate. DeepSeek does not document a strict
                # wire-bytes-to-billed-tokens upper bound, so this remains a
                # conservative admission estimate, not a billing guarantee.
                input_reservation = len(body) + INPUT_RESERVATION_OVERHEAD_BYTES
                output_reservation = relay.max_reported_output_tokens_per_request or cap
                with relay.lock:
                    # Chat clients can finish on [DONE] before the previous
                    # upstream EOF and durable accounting have landed. Park
                    # this new pure decision briefly, without a reservation,
                    # then evaluate every original admission fence under the
                    # same lock. Expiry/closure still refuses; unknown charges
                    # are retained and no upstream requests overlap.
                    if relay.allow_fresh_chat_decisions_after_unknown and safe_chat and relay.active_calls:
                        relay.idle.wait_for(
                            lambda: not relay.active_calls or relay.closed
                            or relay.ledger_write_failed or relay.retry_record_write_failed,
                            timeout=2.0,
                        )
                    input_limit_hit = (
                        relay.max_input_tokens_total is not None
                        and relay.input_tokens_committed + relay.input_tokens_reserved + input_reservation
                        > relay.max_input_tokens_total
                    )
                    output_limit_hit = (
                        relay.max_output_tokens_total is not None
                        and relay.output_tokens_committed + relay.output_tokens_reserved + output_reservation
                        > relay.max_output_tokens_total
                    )
                    cost_limit_hit = (
                        relay.max_peak_miss_usd is not None
                        and (relay.input_price_milli_usd_per_million
                             * (relay.input_tokens_committed + relay.input_tokens_reserved
                                + input_reservation)
                             + relay.output_price_milli_usd_per_million
                             * (relay.output_tokens_committed + relay.output_tokens_reserved
                                + output_reservation)) > relay.max_peak_miss_usd * 1_000_000_000
                    )
                    pending_retry = relay.retryable_408_retry_hash is not None
                    retrying_same_408 = (
                        pending_retry
                        and hmac.compare_digest(
                            relay.retryable_408_retry_hash or b"", body_digest,
                        )
                    )
                    pending_stream_retry = relay.retryable_stream_retry_hash is not None
                    retrying_same_stream = pending_stream_retry and hmac.compare_digest(
                        relay.retryable_stream_retry_hash or b'', body_digest)
                    pending_output = relay.output_limit_regeneration_pending
                    regenerating_output = (pending_output is not None and safe_inference
                        and input_digest not in relay.output_limited_input_hashes
                        and relay.output_limit_regenerations_used < relay.max_output_limit_regenerations)
                    prior_unknown = relay._fresh_chat_unknown_candidates()
                    fresh_after_unknown = (safe_chat and prior_unknown is not None
                        and all(input_digest != row.get('request_input_sha256')
                            and body_digest.hex() != row.get('request_sha256') for row in prior_unknown))
                    unknown_blocked = (
                        (relay.non_retryable_unknown and not fresh_after_unknown)
                        or input_digest in relay.output_limited_input_hashes
                        or (pending_output is not None and not regenerating_output)
                        or (pending_retry and not retrying_same_408)
                        or (pending_stream_retry and not retrying_same_stream)
                        or (relay.budget_unknown
                            and not relay.retryable_408_recovered
                            and not relay.retryable_stream_recovered
                            and not relay.output_limit_regeneration_recovered
                            and not fresh_after_unknown
                            and not regenerating_output
                            and not retrying_same_408
                            and not retrying_same_stream)
                    )
                    stop_reason = (
                        "closed" if relay.closed else
                        "ledger_write_failed" if relay.ledger_write_failed else
                        "quota_control_failed" if relay.quota_control_failed else
                        relay.quota_stop_reason if relay.quota_stop_reason else
                        "quota_wait" if relay._quota_wait and relay._quota_wait['state'] == 'waiting' else
                        (relay.retry_admission_stop_reason or "usage_unknown") if unknown_blocked else
                        "request_in_flight" if (relay.require_retry_authorization or relay.allow_fresh_chat_decisions_after_unknown) and relay.active_calls else
                        "budget_exceeded" if relay.budget_exceeded else
                        "request_limit" if len(relay.attempts) >= relay.operator_forward_ceiling else
                        "input_limit" if input_limit_hit else
                        "output_limit" if output_limit_hit else
                        "price_limit" if cost_limit_hit else None
                    )
                    if stop_reason is not None:
                        relay.rejections[stop_reason] = relay.rejections.get(stop_reason, 0) + 1
                        if unforwarded and stop_reason in {"input_limit","output_limit","request_limit","price_limit","budget_exceeded"}:
                            op=self.headers.get_all("x-relay-operation") or []
                            operation=op[0] if len(op)==1 and re.fullmatch(r"[0-9a-f-]{36}",op[0]) else None
                            if (relay.attempt_ledger is None or relay.ledger_write_failed or unforwarded in relay.preforward_bindings or
                                    len(relay.preforward_bindings)>=relay.max_requests+4):
                                unforwarded=None
                            else:
                                try:
                                    relay.attempt_ledger.append("not_forwarded",{"operation_id":operation,"binding":unforwarded,"reason":stop_reason,"forwards":len(relay.attempts)})
                                    relay.preforward_bindings.add(unforwarded)
                                except OSError:
                                    relay.ledger_write_failed=relay.budget_unknown=True
                                    unforwarded=None
                    else:
                        logical_request_index = relay.logical_request_count + (
                            not retrying_same_408 and not retrying_same_stream)
                        if retrying_same_408:
                            # Only the exact original request may consume the
                            # single retry granted for a pre-response HTTP 408.
                            relay.retryable_408_retry_hash = None
                        if retrying_same_stream:
                            relay.retryable_stream_retry_hash = None
                            if relay._quota_wait and relay._quota_wait['state'] == 'ready':
                                relay._quota_wait['state'] = 'retrying'
                            relay.retryable_stream_retries_used += 1
                            relay.retryable_stream_chain_retries += 1
                        record = {"attempt": len(relay.attempts) + 1,
                                  "admitted_at_ms": int(time.time() * 1000),
                                  "input_bytes": len(body), "output_cap": cap,
                                  "output_usage_limit": output_reservation,
                                  "output_tokens_reservation": output_reservation,
                                  "input_tokens_reservation": input_reservation,
                                  "retry_of_unknown_408": retrying_same_408,
                                  "retry_of_unknown_stream": retrying_same_stream,
                                  "logical_request_index": logical_request_index,
                                  "stream_retry_chain_index": relay.retryable_stream_chain_retries,
                                  "state": "unknown", "usage": None,
                                  "response_terminal_event": None,
                                  "response_completed": False,
                                  "request_shape": _request_shape_diagnostic(request)}
                        record['request_sha256'] = body_digest.hex()
                        record['request_input_sha256'] = input_digest
                        if relay.trace_wire_prefix:
                            relay.previous_wire_prefix,record['wire_prefix'] = _wire_prefix(relay.previous_wire_prefix,request,body)
                        if fresh_after_unknown:
                            record['fresh_decision_after_unknown'] = True
                            record['prior_unknown_attempts'] = [row['attempt'] for row in prior_unknown]
                        if regenerating_output:
                            record['regeneration_of_output_limit'] = pending_output
                            record['output_limit_recovery_index'] = relay.output_limit_regenerations_used + 1
                        if wire_markers:
                            record["context_marker_presence"] = wire_markers
                        if relay._record_ledger('admitted', record):
                            if regenerating_output:
                                relay.output_limit_regeneration_pending = None
                                relay.output_limit_regenerations_used += 1
                            relay.logical_request_count = logical_request_index
                            relay.attempts.append(record)
                            relay.input_tokens_reserved += input_reservation
                            relay.output_tokens_reserved += output_reservation
                            relay.active_calls += 1
                        else:
                            stop_reason = 'ledger_write_failed'
                            relay.rejections[stop_reason] = relay.rejections.get(stop_reason, 0) + 1
                if stop_reason is not None:
                    # A usage-unknown freeze cannot become healthy merely by
                    # retrying this same trial. Distinguish it from a
                    # provider's 429 without exposing any upstream body.
                    self.reject(423 if stop_reason in {"usage_unknown", "ledger_write_failed", "request_in_flight"}
                                or stop_reason.startswith('quota_')
                                or stop_reason.startswith('retry_') else 429,
                                stop_reason, unforwarded=unforwarded if stop_reason in
                                {"input_limit","output_limit","request_limit","price_limit","budget_exceeded"} else None)
                    return
                sent = False
                terminal_recorded = False
                deferred_error = None
                deferred_success = None
                response_received = False
                try:
                    headers = {"Content-Type": "application/json"}
                    if relay.credential:
                        headers["Authorization"] = "Bearer " + relay.credential
                    if relay.upstream_session_id is not None:
                        headers["User-Agent"] = "focus-agent-benchmark/1.0"
                        headers["x-opencode-session"] = relay.upstream_session_id
                        headers["x-magpie-session"] = relay.upstream_session_id
                    upstream = urllib.request.Request(
                        relay.upstream, data=body, headers=headers,
                    )
                    opener = urllib.request.build_opener(
                        NoRedirect(),
                        # Local OAuth traffic must stay on loopback even if the
                        # runner process has an HTTP proxy configured.
                        urllib.request.ProxyHandler({}) if relay.local_loopback
                        else urllib.request.ProxyHandler(),
                    )
                    if not relay._await_upstream_dispatch():
                        raise _RelayClosedBeforeDispatch
                    if relay.require_retry_authorization:
                        opened = _ManagedUpstreamResponse(relay.upstream, body, headers,
                            relay.upstream_timeout_secs, relay.upstream_total_timeout_secs)
                        if opened.status != 200:
                            raise urllib.error.HTTPError(relay.upstream, opened.status,
                                'upstream HTTP failure', opened.headers, opened)
                    else:
                        opened = opener.open(upstream, timeout=relay.upstream_timeout_secs)
                    with opened as response:
                        relay._observe_upstream_headers()
                        response_received = True
                        record["upstream_status_code"] = response.status
                        record["response_headers_at_ms"] = int(time.time() * 1000)
                        content_type = response.headers.get("Content-Type", "").split(";", 1)[0].strip().lower()
                        record["upstream_content_type"] = content_type if content_type in {
                            "text/event-stream", "application/json", "text/html", "text/plain"
                        } else "other_or_absent"
                        identifier = response.headers.get("x-request-id")
                        if identifier:
                            record["upstream_request_id_sha256"] = hashlib.sha256(identifier.encode()).hexdigest()
                        # Fixed-shape provenance, never arbitrary headers, bodies,
                        # addresses or credentials. Missing provenance stays unknown.
                        for header, key, pattern in (
                                ('X-Cpa-Version', 'gateway_reported_version', r'[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,4}'),
                                ('X-Cpa-Commit', 'gateway_reported_commit', r'[0-9a-f]{7,40}')):
                            value = response.headers.get(header, '')
                            if re.fullmatch(pattern, value):
                                record[key] = value
                        if not relay.require_retry_authorization:
                            self.send_response(response.status)
                            self.send_header("Content-Type", response.headers.get(
                                "Content-Type", "text/event-stream"))
                            self.end_headers()
                            sent = True
                        # SSE parsing only retains a bounded unfinished line and usage.
                        framer = _BoundedSseLines(
                            relay.effective_sse_event_bytes,
                            relay.discard_unrequested_encrypted_reasoning
                            and not _request_shape_diagnostic(request)["encrypted_reasoning_requested"],
                            record,
                        )
                        record['sse_storage_policy'] = relay.sse_storage_policy
                        record['sse_inline_threshold_bytes'] = relay.max_sse_line_bytes
                        record['sse_effective_event_limit_bytes'] = relay.effective_sse_event_bytes
                        evidence = _SseEventEvidence(record, relay.effective_sse_event_bytes, relay.api_protocol)
                        buffered_lines = [] if relay.repair_missing_tool_call_ids or relay.require_retry_authorization else None
                        response_buffer = (_ResponsesSseBuffer(record, relay.effective_sse_event_bytes,
                            relay.max_buffered_response_bytes)
                            if buffered_lines is not None and relay.api_protocol == 'responses' else None)
                        total = 0
                        forwarded_total = 0
                        terminal_received = False
                        try:
                            while chunk := response.read1(16384):
                                record["last_stream_activity_ms"] = int(time.time() * 1000)
                                total += len(chunk)
                                if response_buffer is not None and total > 2 * relay.max_buffered_response_bytes:
                                    raise ValueError("response bound exceeded")
                                if response_buffer is None and total > 8 * 1024 * 1024:
                                    raise ValueError("response bound exceeded")
                                if not relay.api_safe_tool_names:
                                    self.wfile.write(chunk)
                                    self.wfile.flush()
                                for line in framer.feed(chunk):
                                    for complete_line in evidence.feed(line):
                                        if relay.api_safe_tool_names:
                                            if buffered_lines is not None:
                                                if response_buffer is not None:
                                                    response_buffer.append(complete_line)
                                                else:
                                                    buffered_lines.append(complete_line)
                                            else:
                                                rewritten = _rewrite_sse_line(
                                                    complete_line, aliases, api_protocol=relay.api_protocol
                                                ) + b"\n"
                                                forwarded_total += len(rewritten)
                                                if forwarded_total > 8 * 1024 * 1024:
                                                    raise ValueError("rewritten response bound exceeded")
                                                self.wfile.write(rewritten)
                                                self.wfile.flush()
                                    # Both success and explicit failure close an attempt.
                                    # Do not wait for EOF after a complete error frame, or
                                    # let a later contradictory success erase that failure.
                                    if relay.api_protocol == 'responses' and record.get('response_terminal_event'):
                                        terminal_received = True
                                        break
                                if terminal_received:
                                    break
                            record["stream_end_reason"] = "terminal_event" if terminal_received else "eof"
                            record["upstream_eof_seen"] = not terminal_received
                            record["eof_pending_line_bytes"] = len(framer.pending)
                            record["eof_pending_event_bytes"] = evidence.data_bytes
                            record["eof_pending_data_lines"] = len(evidence.data)
                            if framer.pending:
                                record["eof_pending_line_diagnostic"] = _sse_line_diagnostic(
                                    bytes(framer.pending), newline_terminated=False,
                                    parse_json=len(framer.pending) <= relay.effective_sse_event_bytes,
                                )
                            if not terminal_received:
                                framer.finish()
                            evidence.finish()
                        finally:
                            record["response_bytes_seen"] = total
                            record["max_sse_line_bytes_seen"] = framer.max_line_bytes_seen
                            record["forwarded_response_bytes"] = forwarded_total
                        if buffered_lines is not None:
                            if response_buffer is not None:
                                buffered_lines = response_buffer.finish()
                            buffered_lines, count = (_repair_missing_tool_ids(buffered_lines)
                                if relay.repair_missing_tool_call_ids else (buffered_lines, 0))
                            record["repaired_tool_call_ids"] = count
                            if relay.responses_tool_item_id_policy == 'recorded_call_id_alias':
                                try:
                                    buffered_lines, count = _normalize_responses_item_ids(buffered_lines)
                                    record['normalized_response_tool_item_ids'] = count
                                    if relay.normalize_magpie_tool_item_ids:
                                        record['normalized_magpie_tool_item_ids'] = count
                                except ValueError:
                                    # Inference usage is independent of decoder
                                    # compatibility. Settle known usage below,
                                    # then refuse delivery without retry authority.
                                    record['response_tool_item_identity_conflict'] = True
                                    if relay.normalize_magpie_tool_item_ids:
                                        record['magpie_item_identity_conflict'] = True
                                    deferred_error = (502, ('magpie_response_identity_conflict'
                                        if relay.normalize_magpie_tool_item_ids else 'responses_tool_item_identity_conflict'), False)
                            output_lines = [_rewrite_sse_line(
                                                line, aliases, api_protocol=relay.api_protocol
                                            ) + b"\n"
                                            for line in buffered_lines]
                            if sum(map(len, output_lines)) > relay.max_buffered_response_bytes:
                                raise ValueError("rewritten response bound exceeded")
                            if relay.require_retry_authorization:
                                deferred_success = b''.join(output_lines)
                            else:
                                for line in output_lines:
                                    self.wfile.write(line)
                                self.wfile.flush()
                        record["response_bytes_seen"] = total
                        record["max_sse_line_bytes_seen"] = framer.max_line_bytes_seen
                        usage = record["usage"]
                        input_tokens = usage.get("prompt_tokens") if isinstance(usage, dict) else None
                        output_tokens = usage.get("completion_tokens") if isinstance(usage, dict) else None
                        if (type(input_tokens) is int and input_tokens >= 0
                                and type(output_tokens) is int and output_tokens >= 0):
                            cache_read, cache_write = cache_usage_observation(usage, input_tokens)
                            estimate_state = cache_cost_estimate_state(cache_read, cache_write)
                            # Use the full input bucket for price estimates when
                            # the response cannot establish a cache discount.
                            cached_input_tokens = cache_read["tokens"] or 0
                            with relay.lock:
                                record.update(state='completed', input_tokens=input_tokens,
                                    output_tokens=output_tokens, cached_input_tokens=cached_input_tokens,
                                    cache_read=cache_read, cache_write=cache_write,
                                    cache_cost_estimate_state=estimate_state, billing=billing_observation(usage),
                                    consecutive_unknown_attempts=0,
                                    finished_at_ms=int(time.time() * 1000))
                                # A durable settlement must precede releasing
                                # reservations or admitting a following call.
                                terminal_recorded = relay._record_ledger('finished', record)
                                if not terminal_recorded:
                                    record['state'] = 'usage_unknown'
                                    record['ledger_settlement_durable'] = False
                                    raise OSError('accounting settlement not durable')
                                relay.input_tokens_reserved -= input_reservation
                                relay.output_tokens_reserved -= output_reservation
                                relay.input_tokens_committed += input_tokens
                                relay.cached_input_tokens_committed += cached_input_tokens
                                relay.output_tokens_committed += output_tokens
                                relay.consecutive_unknown_attempts = 0
                                if record.get("retry_of_unknown_408"):
                                    relay.retryable_408_recovered = True
                                if record.get('retry_of_unknown_stream'):
                                    relay.retryable_stream_recovered = True
                                    relay.retryable_stream_chain_retries = 0
                                    if relay._quota_wait and relay._quota_wait['state'] == 'retrying':
                                        relay._quota_wait['state'] = 'settled'
                                record["reported_output_limit_exceeded"] = output_tokens > output_reservation
                                record["reported_total_limit_exceeded"] = (
                                    relay.max_reported_total_tokens_per_request is not None
                                    and input_tokens + output_tokens > relay.max_reported_total_tokens_per_request)
                                relay.budget_exceeded = (
                                    relay.budget_exceeded
                                    or (relay.reported_usage_policy == "strict_per_request" and (
                                        record["reported_output_limit_exceeded"] or record["reported_total_limit_exceeded"]))
                                    or (relay.max_input_tokens_total is not None
                                     and relay.input_tokens_committed > relay.max_input_tokens_total)
                                    or (relay.max_output_tokens_total is not None
                                        and relay.output_tokens_committed > relay.max_output_tokens_total)
                                    or (relay.max_peak_miss_usd is not None
                                        and (relay.input_price_milli_usd_per_million
                                             * relay.input_tokens_committed
                                             + relay.output_price_milli_usd_per_million
                                             * relay.output_tokens_committed)
                                        > relay.max_peak_miss_usd * 1_000_000_000)
                                )
                            record["state"] = "completed"
                            if record.get('regeneration_of_output_limit') is not None:
                                relay.output_limit_regeneration_recovered = True
                            record["input_tokens"] = input_tokens
                            record["cached_input_tokens"] = cached_input_tokens
                            record["output_tokens"] = output_tokens
                            record["estimated_cost_nano_usd"] = (
                                (input_tokens - cached_input_tokens)
                                * relay.input_price_milli_usd_per_million
                                + cached_input_tokens
                                * relay.cached_input_price_milli_usd_per_million
                                + output_tokens
                                * relay.output_price_milli_usd_per_million
                            )
                            record["estimated_cost_with_cache_writes_nano_usd"] = (
                                record["estimated_cost_nano_usd"] if estimate_state == "complete" else None
                            )
                            record["peak_miss_cost_nano_usd"] = (
                                input_tokens * relay.input_price_milli_usd_per_million
                                + output_tokens * relay.output_price_milli_usd_per_million
                            )
                        else:
                            with relay.lock:
                                relay.budget_unknown = True
                                # A recovered 408 only permits subsequent
                                # settled calls; a new usage gap freezes the
                                # trial even though the earlier retry worked.
                                relay.non_retryable_unknown = True
                            record["state"] = "usage_unknown"
                            if relay.require_retry_authorization:
                                deferred_success = None
                                deferred_error = (423, 'usage_unknown', False)
                except _RelayClosedBeforeDispatch:
                    # The current ledger retains admitted reservations without
                    # settled usage. Close must never authorize a retry.
                    with relay.lock:
                        relay.budget_unknown = True
                        relay.non_retryable_unknown = True
                        relay.consecutive_unknown_attempts += 1
                        record['state'] = 'usage_unknown'
                        record['local_error_code'] = 'closed_before_dispatch'
                        record['consecutive_unknown_attempts'] = relay.consecutive_unknown_attempts
                    deferred_error = (429, 'closed', False)
                except Exception as error:
                    # Do not serialize exception text: a provider may reflect secrets.
                    record["error_type"] = type(error).__name__
                    if relay.require_retry_authorization:
                        record['state'] = 'usage_unknown'
                    record.setdefault("stream_end_reason", "transport_exception")
                    local_code = _local_stream_error_code(error)
                    if local_code is not None:
                        record["local_error_code"] = local_code
                    record['stream_failure_boundary'] = (
                        'gateway_error_event' if record.get('response_terminal_event') in {'error', 'response.failed', 'response.incomplete'} else
                        'relay_total_deadline' if isinstance(error, _UpstreamDeadlineExceeded) else
                        'relay_socket_timeout' if isinstance(error, TimeoutError) else
                        'relay_connection_reset' if isinstance(error, ConnectionResetError) else
                        'relay_connection_closed' if isinstance(error, (ConnectionError, http.client.IncompleteRead)) else
                        'relay_http_status' if isinstance(error, urllib.error.HTTPError) else
                        'gateway_eof_without_terminal' if local_code == 'responses_terminal_missing' else
                        'relay_protocol_validation' if local_code is not None else 'other_or_unknown')
                    if local_code is not None:
                        if local_code in {"responses_terminal_missing", "responses_terminal_failed",
                                          "unterminated_sse_line", "unterminated_sse_event"}:
                            record["state"] = "usage_unknown"
                    if response_received:
                        record["response_bytes_seen"] = total
                        record["max_sse_line_bytes_seen"] = framer.max_line_bytes_seen
                    if isinstance(error, http.client.IncompleteRead):
                        partial = error.partial or b""
                        record["incomplete_read_bytes"] = len(partial)
                        record["incomplete_partial_has_usage"] = b'"usage"' in partial
                        record["incomplete_partial_has_done"] = b"data: [DONE]" in partial
                        record["usage_seen_before_incomplete_read"] = (
                            isinstance(record.get("usage"), dict)
                        )
                    retryable_408 = False
                    rate_limited = False
                    quota_reset = None
                    if isinstance(error, urllib.error.HTTPError):
                        relay._observe_upstream_headers()
                        record["upstream_status_code"] = error.code
                        wait = _bounded_retry_after_seconds(error.headers.get('Retry-After'))
                        if wait is not None:
                            record['retry_after_seconds'] = wait
                        if relay.require_retry_authorization and error.code in {400,422,429,500,502,503,504}:
                            try:
                                payload = error.read(8193)
                                if len(payload) <= 8192:
                                    value = json.loads(payload)
                                    diagnostic = _upstream_error_diagnostic(value) if isinstance(value, dict) else {}
                                    record.update(diagnostic)
                                    retry_status = error.code in {429,500,502,503,504}
                                    rate_limited = retry_status and diagnostic.get('upstream_error_code_hint') == 'rate_limit_exceeded'
                                    if retry_status and relay.quota_suspension and not sent and safe_inference:
                                        from .quota_suspension import quota_reset_from_error
                                        quota_reset = quota_reset_from_error(error.code, value)
                            except (OSError, ValueError, TypeError):
                                pass
                        if error.code == 408 and not sent:
                            error.close()
                            with relay.lock:
                                if (relay.retryable_408_retries_used
                                        < relay.max_retryable_408_retries):
                                    relay.retryable_408_retries_used += 1
                                    relay.retryable_408_retry_hash = body_digest
                                    record["retryable_upstream_408"] = True
                                    retryable_408 = True
                        error.close()
                    if relay.require_retry_authorization and isinstance(error, _UpstreamDeadlineExceeded):
                        record['local_error_code'] = 'upstream_total_deadline'
                    elif relay.require_retry_authorization and isinstance(error, (TimeoutError, ConnectionError)):
                        record['local_error_code'] = 'upstream_transport_timeout_or_disconnect'
                    with relay.lock:
                        relay.budget_unknown = True
                        relay.consecutive_unknown_attempts += 1
                        record['consecutive_unknown_attempts'] = relay.consecutive_unknown_attempts
                        quota_wait = (quota_reset is not None and not relay.non_retryable_unknown
                            and relay.quota_deadline_ms is not None and quota_reset < relay.quota_deadline_ms
                            and relay._stream_retry_stop_reason(record) is None)
                        if quota_wait:
                            record['quota_wait_candidate'] = True
                            record['quota_reset_at_ms'] = quota_reset
                        # A recoverable HTTP status cannot override an explicit
                        # permanent account/configuration rejection.
                        permanent_error = (
                            record.get('upstream_error_type_hint') in _NON_RETRYABLE_ERROR_TYPES
                            or record.get('upstream_error_code_presence') == 'recognized'
                            and record.get('upstream_error_code_hint') not in _TRANSIENT_STREAM_ERROR_CODES)
                        retryable_stream = (
                            relay.buffered_inference_only and safe_inference
                            and not retryable_408
                            and not permanent_error
                            and not relay.non_retryable_unknown
                            and (
                                (local_code in {'responses_terminal_missing', 'responses_terminal_failed'}
                                 and _retryable_stream_error(record))
                                or (not sent and isinstance(error, urllib.error.HTTPError)
                                    and error.code in {408, 500, 502, 503, 504})
                                or (relay.require_retry_authorization and (
                                    rate_limited or isinstance(error, (TimeoutError, ConnectionError, http.client.IncompleteRead))
                                    or (local_code == 'responses_terminal_missing'
                                        and record.get('last_sse_event_type') not in {'error','response.failed','response.incomplete'})))))
                        if retryable_stream:
                            if (record.get('upstream_error_code_hint') == 'server_is_overloaded'
                                    or record.get('upstream_error_message_class') == 'server_overloaded'):
                                record.setdefault('retry_after_seconds',5)
                            # Keep the run allowance, logical-request ceiling,
                            # outage breaker and next-request headroom distinct.
                            # All failed reservations are still charged here.
                            stop = relay._stream_retry_stop_reason(record)
                            record['retry_stop_reason'] = stop
                            record['retryable_unknown_stream'] = stop is None
                            record['retry_boundary'] = 'buffered_function_inference'
                            if stop is None and relay.stream_retry_base_delay_seconds:
                                # Native honors Retry-After with cancellable waits
                                # and jitter. Persist this host-selected floor
                                # before authorizing a same-body inference reissue.
                                delay = min(60, relay.stream_retry_base_delay_seconds
                                    * (1 << min(record['stream_retry_chain_index'], 6)))
                                record['retry_after_seconds'] = max(
                                    record.get('retry_after_seconds', 0), delay)
                            retryable_stream = stop is None
                            if stop is not None:
                                relay.retry_admission_stop_reason = stop
                            if relay.retry_record_path is not None:
                                try:
                                    relay._record_retry_evidence(record)
                                except OSError:
                                    relay.retry_record_write_failed = True
                                    record['retry_record_durable'] = False
                                    record['retry_stop_reason'] = 'retry_record_write_failed'
                                    relay.retry_admission_stop_reason = 'retry_record_write_failed'
                                    record['retryable_unknown_stream'] = False
                                    retryable_stream = False
                                else:
                                    record['retry_record_durable'] = True
                        if retryable_stream:
                            relay.retryable_stream_retry_hash = body_digest
                        output_regeneration = (relay.max_output_limit_regenerations > relay.output_limit_regenerations_used
                            and relay.require_retry_authorization and relay.buffered_inference_only and safe_inference
                            and not sent and not relay.non_retryable_unknown
                            and relay.consecutive_unknown_attempts < relay.max_consecutive_unknown_attempts
                            and local_code == 'responses_terminal_failed'
                            and record.get('response_terminal_event') == 'response.incomplete'
                            and record.get('response_incomplete_reason_state') == 'recognized'
                            and record.get('response_incomplete_reason') == 'max_output_tokens')
                        if output_regeneration:
                            record['output_limit_regeneration_allowed'] = True
                            record['output_limit_recovery_boundary'] = 'buffered_function_inference_v1'
                            record['forwarded_response_bytes'] = 0
                            relay.output_limit_regeneration_pending = record['attempt']
                            relay.output_limited_input_hashes.add(input_digest)
                        if not retryable_408 and not retryable_stream and not quota_wait and not output_regeneration:
                            relay.non_retryable_unknown = True
                    if not sent:
                        code = (503 if retryable_408 or retryable_stream else
                            423 if record.get("retry_of_unknown_408")
                            or isinstance(error, urllib.error.HTTPError)
                            and error.code == 408 else 502)
                        if quota_wait: code = 423
                        reason = ('quota_wait' if quota_wait else
                            'usage_unknown' if record.get('output_limit_regeneration_allowed') else
                            "retryable_upstream_408" if retryable_408 else
                            "retryable_upstream_inference" if retryable_stream else
                            (relay.retry_admission_stop_reason or "usage_unknown")
                            if relay.non_retryable_unknown else None)
                        if relay.retry_admission_stop_reason is not None:
                            code = 423
                        if relay.require_retry_authorization:
                            deferred_success = None
                            deferred_error = (code, reason, retryable_stream)
                        else:
                            self.reject(code, reason)
                finally:
                    record["finished_at_ms"] = int(time.time() * 1000)
                    with relay.idle:
                        if not terminal_recorded:
                            terminal_recorded = relay._record_ledger('finished', record)
                        relay.active_calls -= 1
                        if record.get('quota_wait_candidate') and terminal_recorded and not relay.ledger_write_failed:
                            relay._quota_wait = dict(state='waiting', attempt=record['attempt'],
                                reset_at_ms=record['quota_reset_at_ms'], finished_at_ms=record['finished_at_ms'],
                                request_sha256=record['request_sha256'],nonce=secrets.token_hex(32))
                        relay.idle.notify_all()
                if relay.require_retry_authorization or deferred_error is not None:
                    try:
                        if deferred_error is not None:
                            code, reason, authorized = deferred_error
                            authorized = authorized and terminal_recorded and not relay.ledger_write_failed
                            if relay.ledger_write_failed:
                                code, reason = 423, 'ledger_write_failed'
                            self.reject(code, reason, retry_authorized=authorized,
                                retry_after_seconds=record.get('retry_after_seconds'),
                                incomplete_reason=(record.get('response_incomplete_reason')
                                    if terminal_recorded and not relay.ledger_write_failed else None),
                                output_regeneration=bool(record.get('output_limit_regeneration_allowed')
                                    and terminal_recorded and not relay.ledger_write_failed and not relay.closed))
                        elif deferred_success is not None:
                            self.send_response(200)
                            self.send_header('Content-Type', 'text/event-stream')
                            self.send_header('Content-Length', str(len(deferred_success)))
                            self.end_headers()
                            self.wfile.write(deferred_success)
                            self.wfile.flush()
                            record['forwarded_response_bytes'] = len(deferred_success)
                    except OSError as delivery_error:
                        # Inference settlement precedes delivery. Client loss
                        # cannot erase known usage or authorize another call.
                        record['delivery_failed'] = True
                        record['delivery_error_type'] = type(delivery_error).__name__

        self.server = ThreadingHTTPServer((bind, 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def _await_upstream_dispatch(self):
        # Durable admission and proxy setup can delay a request. Anchor
        # the spacing at dispatch so that delay cannot consume the next
        # request's interval. The condition releases the lock while waiting.
        with self.upstream_pacing:
            while not self.closed and (remaining := self.next_upstream_at - time.monotonic()) > 0:
                self.upstream_pacing.wait(remaining)
            if self.closed:
                return False
            self.next_upstream_at = time.monotonic() + self.min_request_interval_ms / 1000
            return True

    def _observe_upstream_headers(self):
        if not self.min_request_interval_ms:
            return
        # Header arrival is proof the prior request has reached its peer.
        # A slow connect must not compress the next serial arrival.
        with self.upstream_pacing:
            self.next_upstream_at = max(self.next_upstream_at,
                time.monotonic() + self.min_request_interval_ms / 1000)

    @property
    def base_url(self):
        address, port = self.server.server_address
        return f"http://{address}:{port}/v1"

    def _stream_retry_stop_reason(self, record):
        """Called under admission lock after retaining this failed attempt.

        Headroom protects one or more future requests of the current request's
        reservation size, not the entire remaining decision budget. This is a
        conservative scheduling guard, never an assertion of actual billing.
        """
        if self.retryable_stream_chain_retries >= self.max_stream_retries_per_request:
            return 'retry_request_limit'
        if self.retryable_stream_retries_used >= self.max_retryable_stream_retries:
            return 'retry_run_limit'
        if self.consecutive_unknown_attempts >= self.max_consecutive_unknown_attempts:
            return 'retry_unknown_streak_limit'
        needed_attempts = 1 + self.retry_headroom_requests
        if len(self.attempts) + needed_attempts > self.max_requests:
            return 'retry_attempt_headroom'
        next_input = (self.input_tokens_committed + self.input_tokens_reserved
            + record['input_tokens_reservation'] * needed_attempts)
        next_output = (self.output_tokens_committed + self.output_tokens_reserved
            + record['output_tokens_reservation'] * needed_attempts)
        if self.max_input_tokens_total is not None and next_input > self.max_input_tokens_total:
            return 'retry_input_headroom'
        if self.max_output_tokens_total is not None and next_output > self.max_output_tokens_total:
            return 'retry_output_headroom'
        if self.max_peak_miss_usd is not None and (
                self.input_price_milli_usd_per_million * next_input
                + self.output_price_milli_usd_per_million * next_output
                > self.max_peak_miss_usd * 1_000_000_000):
            return 'retry_price_headroom'
        return None

    def _fresh_chat_unknown_candidates(self):
        """Caller holds the lock. Reservations stay charged; no replay grant."""
        if (not self.allow_fresh_chat_decisions_after_unknown or self.active_calls
                or self.closed or self.ledger_write_failed or self.retry_record_write_failed
                or self.budget_exceeded or self.consecutive_unknown_attempts >= self.max_consecutive_unknown_attempts):
            return None
        rows=[row for row in self.attempts if row['state']!='completed']
        if not rows or any(not row.get('finished_at_ms') or row.get('upstream_status_code') not in {None,200,408,429,500,502,503,504}
                or row.get('reported_output_limit_exceeded') or row.get('reported_total_limit_exceeded')
                or row.get('upstream_error_type_hint') in _NON_RETRYABLE_ERROR_TYPES
                or row.get('upstream_error_code_presence')=='recognized'
                    and row.get('upstream_error_code_hint') not in _TRANSIENT_STREAM_ERROR_CODES
                for row in rows):
            return None
        return rows

    def set_forward_ceiling(self, ceiling):
        """Local operator only. The immutable total and all spent reservations remain charged."""
        with self.idle:
            if (self.closed or self.active_calls or self.budget_unknown or self.ledger_write_failed or
                    self.attempt_ledger is None or type(ceiling) is not int or not len(self.attempts)<=ceiling<=self.max_requests):
                raise ValueError("forward window requires a settled open ledger within the original total budget")
            if self.operator_forward_ceiling==ceiling:return
            try:
                self.attempt_ledger.append("forward_window",{"previous":self.operator_forward_ceiling,"ceiling":ceiling,"settled_forwards":len(self.attempts)})
            except OSError:
                self.ledger_write_failed=self.budget_unknown=True
                raise
            self.operator_forward_ceiling=ceiling

    def _input_reservation_overhead_bytes(self):
        if (
            self.max_input_tokens_total is None
            or self.standard_cyber_safeguards
            or self.api_safe_tool_names
        ):
            return None
        if self.upstream_model is None:
            return INPUT_RESERVATION_OVERHEAD_BYTES
        # Only two string spans can grow. The incoming model might use extra
        # escapes, so charge at most the difference between minimal spellings.
        model_delta = max(
            0,
            len(json.dumps(self.upstream_model, ensure_ascii=False).encode())
            - len(json.dumps(self.model, ensure_ascii=False).encode()),
        )
        partition_delta = (
            len(json.dumps(self._cache_prefix, ensure_ascii=False)[1:-1].encode())
            if self._cache_prefix is not None
            else 0
        )
        overhead = INPUT_RESERVATION_OVERHEAD_BYTES + model_delta + partition_delta
        return overhead if overhead <= 65_536 else None

    def cumulative_budget_snapshot(self, *, settle_timeout=0, include_wire_reservation=False):
        """Read-only settled ledger view. Unknown reservations stay debited."""
        with self.idle:
            if self.active_calls and settle_timeout:
                self.idle.wait_for(lambda: self.active_calls == 0 or self.closed, timeout=min(settle_timeout, 0.16))
            if self.attempt_ledger is None or self.ledger_write_failed or self.retry_record_write_failed or self.active_calls:
                return None
            unknown = [row for row in self.attempts if row['state'] != 'completed']
            unknown_input = sum(row['input_tokens_reservation'] for row in unknown)
            unknown_output = sum(row['output_tokens_reservation'] for row in unknown)
            if unknown_input != self.input_tokens_reserved or unknown_output != self.output_tokens_reserved:
                return None
            return dict(schema='cumulative_run_budget.v1',scope=self._budget_feedback_scope,
                sequence=self.attempt_ledger.sequence,request_limit=self.max_requests,requests_used=len(self.attempts),
                input_limit=self.max_input_tokens_total,output_limit=self.max_output_tokens_total,
                input_committed=self.input_tokens_committed,output_committed=self.output_tokens_committed,
                input_reserved=self.input_tokens_reserved,output_reserved=self.output_tokens_reserved,
                unknown_input_reserved=unknown_input,unknown_output_reserved=unknown_output,
                unknown_requests=len(unknown),
                observed_input_reservation_peak=max((row['input_tokens_reservation'] for row in self.attempts),default=0),
                observed_output_reservation_peak=max((row['output_tokens_reservation'] for row in self.attempts),default=0),
                **({"forward_ceiling":self.operator_forward_ceiling} if self.operator_forward_ceiling!=self.max_requests else {}),
                **({"input_reservation_overhead_bytes": overhead}
                   if include_wire_reservation
                   and (overhead := self._input_reservation_overhead_bytes()) is not None
                   else {}),
                admission_closed=self.closed or self.budget_exceeded
                    or self.non_retryable_unknown and self._fresh_chat_unknown_candidates() is None)

    def quota_status(self):
        """Private host observation; it cannot reopen a closed relay."""
        with self.lock:
            public_wait = ({k:v for k,v in self._quota_wait.items() if k != 'nonce'} if self._quota_wait else None)
            return dict(wait=copy.deepcopy(public_wait), closed=self.closed,
                ledger_failed=self.ledger_write_failed, attempts=len(self.attempts),
                control_failed=self.quota_control_failed,
                stop_reason=self.quota_stop_reason,
                remaining_attempts=self.max_requests-len(self.attempts))

    def fence_quota_control_failure(self):
        # Control durability is distinct from supplier usage truth. Do not
        # fabricate an unknown charge; only fence future admission.
        with self.lock:
            self.quota_control_failed = True

    def stop_quota_wait(self, reason):
        if reason not in {'quota_deadline','quota_resume_cap','quota_native_unavailable',
                          'quota_retry_not_admitted','quota_account_changed'}:
            raise ValueError('unsupported quota stop reason')
        with self.lock:
            self.quota_stop_reason = reason
            if self._quota_wait is not None: self._quota_wait['state'] = 'stopped'

    def authorize_quota_retry(self, attempt, observation, *, now_ms=None):
        """Durably grant one exact-body pure-inference retry, never a new Task.

        The same Native/Runtime remains alive. All original retry ceilings,
        unknown reservations and admission limits still apply.
        """
        now_ms = int(time.time()*1000) if now_ms is None else now_ms
        with self.lock:
            pause = self._quota_wait
            if (not self.quota_suspension or self.closed or self.ledger_write_failed or self.quota_control_failed or self.quota_stop_reason
                    or self.non_retryable_unknown or self.budget_exceeded or self.active_calls
                    or not pause or pause['state'] != 'waiting' or pause['attempt'] != attempt
                    or self.quota_deadline_ms is None or now_ms >= self.quota_deadline_ms
                    or not 0 <= now_ms-pause.get('client_poll_at_ms',0) <= 30000):
                return False
            if (not isinstance(observation,dict) or observation.get('allowed') is not True
                    or observation.get('account_fingerprint') != self.quota_account_fingerprint
                    or type(observation.get('observed_at_ms')) is not int
                    or not pause['reset_at_ms'] <= observation['observed_at_ms'] <= now_ms):
                return False
            record = self.attempts[attempt-1]
            stop = self._stream_retry_stop_reason(record)
            if stop is not None:
                self.retry_admission_stop_reason = stop
                self.non_retryable_unknown = True
                pause['state'] = 'stopped'
                return False
            record.update(retryable_unknown_stream=True,retry_stop_reason=None,
                retry_boundary='buffered_function_inference',quota_retry_authorized=True)
            delay = min(60,self.stream_retry_base_delay_seconds*(1 << min(record['stream_retry_chain_index'],6)))
            record['retry_after_seconds'] = max(record.get('retry_after_seconds',0),delay)
            try:
                if self.retry_record_path.is_symlink() or not self.retry_record_path.is_file():
                    raise OSError('retry evidence missing')
                self._record_retry_evidence(record)
                record['retry_record_durable'] = True
                self.attempt_ledger.append('quota_retry_authorized',dict(attempt=attempt,
                    request_sha256=record['request_sha256'],reset_at_ms=pause['reset_at_ms'],
                    authorized_at_ms=now_ms,observed_at_ms=observation['observed_at_ms'],
                    deadline_ms=self.quota_deadline_ms,account_fingerprint=self.quota_account_fingerprint,
                    retry_after_seconds=record['retry_after_seconds']))
            except OSError:
                self.ledger_write_failed = self.non_retryable_unknown = True
                return False
            self.retryable_stream_retry_hash = bytes.fromhex(record['request_sha256'])
            pause.update(state='ready',authorized_at_ms=now_ms,retry_after_seconds=record['retry_after_seconds'])
            self.quota_resume_count += 1
            return True


    def _record_retry_evidence(self, record):
        # Only bounded metadata goes to this record. The rejected response
        # has unknown billable usage and none of its output is committed to
        # Runtime. A durable write is a prerequisite for another inference.
        keys = ('attempt', 'admitted_at_ms', 'state', 'input_bytes',
            'input_tokens_reservation', 'output_tokens_reservation',
            'upstream_status_code', 'last_sse_event_type', 'local_error_code',
            'upstream_error_code_hint', 'upstream_error_code_presence', 'upstream_error_type_hint',
            'upstream_error_message_class', 'upstream_error_param_hint',
            'upstream_error_message_sha256', 'response_id_sha256', 'response_id_conflict',
            'response_bytes_seen', 'max_sse_line_bytes_seen',
            'stream_retry_chain_index', 'retry_boundary')
        keys += ('retry_after_seconds', 'logical_request_index', 'request_sha256',
            'consecutive_unknown_attempts', 'retry_stop_reason', 'retryable_unknown_stream')
        evidence = {key: record[key] for key in keys if key in record}
        evidence['recorded_at_ms'] = int(time.time() * 1000)
        encoded = (json.dumps(evidence,separators=(',',':'))+'\n').encode()
        if len(encoded)>8192: raise OSError('retry evidence bound exceeded')
        with self.retry_record_path.open('r+b') as journal:
            info = os.fstat(journal.fileno())
            if (self.retry_record_path.is_symlink() or info.st_size!=self.retry_record_length
                    or (info.st_dev,info.st_ino)!=self.retry_record_identity):
                raise OSError('retry evidence path changed')
            journal.seek(0,os.SEEK_END)
            journal.write(encoded)
            journal.flush()
            os.fsync(journal.fileno())
        self.retry_record_length += len(encoded)

    def _record_ledger(self, kind, record):
        # Called with admission lock held. Only hashes, counters, allowlisted
        # classifications and booleans cross this persistence boundary.
        if self.attempt_ledger is None:
            return True
        admission_keys = ('attempt', 'admitted_at_ms', 'input_tokens_reservation',
            'request_input_sha256','regeneration_of_output_limit','output_limit_recovery_index',
            'fresh_decision_after_unknown','prior_unknown_attempts',
            'output_tokens_reservation', 'request_sha256', 'retry_of_unknown_408',
            'retry_of_unknown_stream', 'stream_retry_chain_index', 'logical_request_index')
        terminal_keys = ('attempt', 'finished_at_ms', 'input_tokens', 'output_tokens',
            'output_limit_regeneration_allowed','output_limit_recovery_boundary','forwarded_response_bytes',
            'normalized_terminal_alias', 'sse_event_field_type_fallbacks',
            'stream_failure_boundary', 'attempt_elapsed_ms', 'upstream_idle_at_finish_ms',
            'gateway_reported_version', 'gateway_reported_commit',
            'cached_input_tokens', 'cache_read', 'cache_write', 'cache_cost_estimate_state',
            'billing', 'reported_service_tier', 'upstream_status_code', 'response_terminal_event',
            'response_id_sha256', 'response_id_conflict',
            'response_completed', 'local_error_code', 'upstream_error_code_hint',
            'response_incomplete_reason', 'response_incomplete_reason_state', 'response_incomplete_usage_present',
            'response_incomplete_reported_usage', 'response_incomplete_usage_state',
            'normalized_response_tool_item_ids', 'response_tool_item_identity_conflict',
            'upstream_error_code_presence', 'upstream_error_type_hint', 'retry_after_seconds',
            'upstream_error_message_class', 'upstream_error_message_sha256', 'upstream_error_param_hint',
            'retryable_unknown_stream', 'retry_record_durable', 'retry_stop_reason',
            'consecutive_unknown_attempts', 'quota_wait_candidate', 'quota_reset_at_ms')
        if kind == 'finished':
            finished = record['finished_at_ms']
            record['attempt_elapsed_ms'] = max(0, finished - record['admitted_at_ms'])
            record['upstream_idle_at_finish_ms'] = max(0, finished - record.get('last_stream_activity_ms', record['admitted_at_ms']))
        data = {key: record[key] for key in (
            admission_keys if kind == 'admitted' else terminal_keys) if key in record}
        if kind == 'finished':
            data['state'] = 'completed' if record['state'] == 'completed' else 'usage_unknown'
        try:
            self.attempt_ledger.append(kind, data)
        except OSError:
            self.ledger_write_failed = True
            self.budget_unknown = True
            self.non_retryable_unknown = True
            return False
        return True

    def close(self):
        with self.upstream_pacing:
            self.closed = True
            self.upstream_pacing.notify_all()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        with self.idle:
            settled = self.idle.wait_for(lambda: self.active_calls == 0, timeout=5)
            if not settled:
                self._mark_unsettled_calls_locked()
            if self.attempt_ledger is not None and not self.ledger_closed_recorded:
                try:
                    self.attempt_ledger.append('closed', {'active_calls': self.active_calls})
                    self.ledger_closed_recorded = True
                except OSError:
                    self.ledger_write_failed = self.budget_unknown = self.non_retryable_unknown = True

    def _mark_unsettled_calls_locked(self):
        """Freeze any admitted request still in flight when the relay closes.

        Caller must hold ``self.lock``.  These requests may have reached the
        provider, so retain their reservations and prevent a receipt from
        claiming usage is settled.
        """
        if self.active_calls <= 0:
            return
        self.budget_unknown = True
        self.non_retryable_unknown = True
        for attempt in self.attempts:
            if attempt.get("state") == "unknown":
                attempt["state"] = "usage_unknown"
                attempt.setdefault("error_type", "ActiveCallAtClose")
                attempt.setdefault("local_error_code", "active_call_at_close")
                attempt["active_at_close"] = True

    def save_receipt(self, path: Path):
        """Final export: preserve the existing unresolved-call freeze contract."""
        self._write_receipt(path, finalize=True)

    def save_snapshot(self, path: Path):
        """Read-only live export; pending usage does not finalize an active call."""
        self._write_receipt(path, finalize=False)

    def _write_receipt(self, path: Path, *, finalize: bool):
        with self.lock:
            if finalize:
                self._mark_unsettled_calls_locked()
            estimated_cost_nano_usd = (
                (self.input_tokens_committed - self.cached_input_tokens_committed)
                * self.input_price_milli_usd_per_million
                + self.cached_input_tokens_committed
                * self.cached_input_price_milli_usd_per_million
                + self.output_price_milli_usd_per_million * self.output_tokens_committed
            )
            peak_miss_cost_nano_usd = (
                self.input_price_milli_usd_per_million * self.input_tokens_committed
                + self.output_price_milli_usd_per_million * self.output_tokens_committed
            )
            complete_cache_cost = bool(self.attempts) and all(
                attempt.get("state") == "completed" and attempt.get("cache_cost_estimate_state") == "complete"
                for attempt in self.attempts
            )
            receipt = {
                **({'required_service_tier': self.required_service_tier} if self.required_service_tier is not None else {}),
                **({'logical_model': self.model, 'upstream_model': self.upstream_model}
                   if self.upstream_model is not None else {}),
                "receipt_mode": "final" if finalize else "snapshot",
                "relay_closed": self.closed,
                "active_calls": self.active_calls,
                "max_requests": self.max_requests,
                "max_body_bytes": self.max_body_bytes,
                "max_sse_line_bytes": self.max_sse_line_bytes,
                "sse_storage_policy": self.sse_storage_policy,
                "effective_sse_event_bytes": self.effective_sse_event_bytes,
                "max_buffered_response_bytes": self.max_buffered_response_bytes,
                "discard_unrequested_encrypted_reasoning": self.discard_unrequested_encrypted_reasoning,
                "max_output_tokens": self.max_output_tokens,
                "max_input_tokens_total": self.max_input_tokens_total,
                "max_output_tokens_total": self.max_output_tokens_total,
                "max_reported_output_tokens_per_request": self.max_reported_output_tokens_per_request,
                "max_reported_total_tokens_per_request": self.max_reported_total_tokens_per_request,
                "reported_usage_policy": self.reported_usage_policy,
                "max_peak_miss_usd": self.max_peak_miss_usd,
                "input_price_milli_usd_per_million": self.input_price_milli_usd_per_million,
                "cached_input_price_milli_usd_per_million": self.cached_input_price_milli_usd_per_million,
                "cached_input_price_is_assumed": self.cached_input_price_is_assumed,
                "output_price_milli_usd_per_million": self.output_price_milli_usd_per_million,
                "estimated_cost_nano_usd": estimated_cost_nano_usd,
                "estimated_cost_basis": "read_input_and_output",
                "estimated_cost_with_cache_writes_nano_usd": estimated_cost_nano_usd if complete_cache_cost else None,
                "peak_miss_cost_nano_usd": peak_miss_cost_nano_usd,
                "api_safe_tool_names": self.api_safe_tool_names,
                "prefer_max_completion_tokens": self.prefer_max_completion_tokens,
                "omit_stream_options": self.omit_stream_options,
                "min_request_interval_ms": self.min_request_interval_ms,
                "upstream_timeout_secs": self.upstream_timeout_secs,
                "repair_missing_tool_call_ids": self.repair_missing_tool_call_ids,
                "normalize_magpie_tool_item_ids": self.normalize_magpie_tool_item_ids,
                "responses_tool_item_id_policy": self.responses_tool_item_id_policy,
                "api_protocol": self.api_protocol,
                "standard_cyber_safeguards": self.standard_cyber_safeguards,
                "single_file_edit_patch": self.single_file_edit_patch,
                "edit_patch_files_max_per_call": 1 if self.single_file_edit_patch else 16,
                "input_tokens_reserved": self.input_tokens_reserved,
                "output_tokens_reserved": self.output_tokens_reserved,
                "input_tokens_committed": self.input_tokens_committed,
                "cached_input_tokens_committed": self.cached_input_tokens_committed,
                "output_tokens_committed": self.output_tokens_committed,
                "budget_unknown": self.budget_unknown,
                "budget_exceeded": self.budget_exceeded,
                "max_retryable_408_retries": self.max_retryable_408_retries,
                "retryable_408_retries_used": self.retryable_408_retries_used,
                "retryable_408_retry_pending": self.retryable_408_retry_hash is not None,
                "retryable_408_recovered": self.retryable_408_recovered,
                "max_retryable_stream_retries": self.max_retryable_stream_retries,
                "max_output_limit_regenerations": self.max_output_limit_regenerations,
                "output_limit_regenerations_used": self.output_limit_regenerations_used,
                "output_limit_regeneration_pending": self.output_limit_regeneration_pending,
                "output_limit_regeneration_recovered": self.output_limit_regeneration_recovered,
                "max_stream_retries_per_request": self.max_stream_retries_per_request,
                "max_consecutive_unknown_attempts": self.max_consecutive_unknown_attempts,
                "retry_headroom_requests": self.retry_headroom_requests,
                **({'stream_retry_base_delay_seconds': self.stream_retry_base_delay_seconds}
                   if self.stream_retry_base_delay_seconds else {}),
                "consecutive_unknown_attempts": self.consecutive_unknown_attempts,
                "retry_admission_stop_reason": self.retry_admission_stop_reason,
                "logical_request_count": self.logical_request_count,
                **({'quota_suspension': True, 'quota_account_fingerprint': self.quota_account_fingerprint,
                    'quota_wait': ({k:v for k,v in self._quota_wait.items() if k != 'nonce'} if self._quota_wait else None),
                    'quota_retry_authorizations': self.quota_resume_count,
                    'quota_stop_reason': self.quota_stop_reason,
                    'quota_control_failed': self.quota_control_failed}
                   if self.quota_suspension else {}),
                "buffered_inference_only": self.buffered_inference_only,
                "require_retry_authorization": self.require_retry_authorization,
                "upstream_total_timeout_secs": self.upstream_total_timeout_secs,
                "upstream_idle_timeout_secs": self.upstream_timeout_secs,
                "retryable_stream_retries_used": self.retryable_stream_retries_used,
                "retryable_stream_retry_pending": self.retryable_stream_retry_hash is not None,
                "retryable_stream_chain_retries": self.retryable_stream_chain_retries,
                "retryable_stream_recovered": self.retryable_stream_recovered,
                "retry_record_write_failed": self.retry_record_write_failed,
                "attempt_ledger_enabled": self.attempt_ledger is not None,
                "ledger_write_failed": self.ledger_write_failed,
                "ledger_closed_recorded": self.ledger_closed_recorded,
                "ledger_last_sequence": self.attempt_ledger.sequence if self.attempt_ledger else None,
                "non_retryable_unknown": self.non_retryable_unknown,
                "active_calls_after_close": self.active_calls,
                "rejections": dict(self.rejections),
                "attempts": copy.deepcopy(self.attempts),
            }
        temporary = path.with_suffix(path.suffix + ".tmp")
        temporary.write_text(json.dumps(receipt, indent=2), encoding="utf-8")
        temporary.replace(path)
