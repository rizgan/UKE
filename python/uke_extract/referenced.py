"""Profiled extraction with references to precomputed source spans."""

from __future__ import annotations

import json
import re
import time
from itertools import chain

import langextract as lx
from openai import OpenAI


# Punctuation is a display boundary. The original source remains authoritative.
_BOUNDARY = re.compile(r"(?<=[.!?؟。！？])(?=\s)|[\r\n]+")
_FIELDS = ("subject", "relation", "object", "scope", "speaker", "polarity",
           "modality", "original_date", "evidence")


def source_chunks(text: str, limit: int):
    """Yield disjoint maps from prompt IDs to original character intervals."""
    if limit <= 0:
        raise ValueError("max_char_buffer must be positive")

    chunk = {}
    chunk_start = 0
    start = 0
    next_id = 1
    for boundary in chain(_BOUNDARY.finditer(text), (None,)):
        end = boundary.start() if boundary else len(text)
        while start < end:
            stop = min(start + limit, end)
            if stop < end:
                space = max(text.rfind(" ", start, stop), text.rfind("\t", start, stop))
                if space > start:
                    stop = space + 1
            fragment = text[start:stop]
            left = start + len(fragment) - len(fragment.lstrip())
            right = start + len(fragment.rstrip())
            start = stop
            if left >= right:
                continue
            if chunk and right - chunk_start > limit:
                yield chunk
                chunk = {}
            if not chunk:
                chunk_start = left
            chunk[f"s{next_id}"] = (left, right)
            next_id += 1
        if boundary:
            start = boundary.end()
    if chunk:
        yield chunk


def referenced_statement(text: str, ranges: dict, row: object) -> lx.data.Extraction:
    if not isinstance(row, dict):
        raise ValueError("claim must be an object")
    refs = row.get("refs")
    if not isinstance(refs, list) or not refs:
        raise ValueError("refs must be a nonempty array")
    if any(not isinstance(ref, str) or ref not in ranges for ref in refs):
        raise ValueError("unknown source reference")
    numbers = [int(ref[1:]) for ref in refs]
    if numbers != list(range(numbers[0], numbers[0] + len(numbers))):
        raise ValueError("source references must be contiguous, ordered and unique")

    attrs = {key: row.get(key, "") for key in _FIELDS}
    if any(not isinstance(value, str) for value in attrs.values()):
        raise ValueError("claim attributes must be strings")
    start, end = ranges[refs[0]][0], ranges[refs[-1]][1]
    return lx.data.Extraction(
        extraction_class="statement",
        extraction_text=text[start:end],
        char_interval=lx.data.CharInterval(start, end),
        attributes=attrs,
    )


def run_referenced_extraction(text, *, rules, model_id, base_url, api_key,
                              max_char_buffer, extraction_passes):
    if not text.strip():
        raise ValueError("empty document text")
    if extraction_passes <= 0:
        raise ValueError("extraction_passes must be positive")
    extracted, rejected = [], []
    raw_count = 0
    calls = []
    start = time.perf_counter()
    with OpenAI(base_url=base_url, api_key=api_key, max_retries=0, timeout=100) as client:
        for ranges in source_chunks(text, max_char_buffer):
            passages = {ref: text[left:right] for ref, (left, right) in ranges.items()}
            messages = [
                {"role": "system", "content": rules},
                {"role": "user", "content": json.dumps(passages, ensure_ascii=False)},
            ]
            seen = set()
            for pass_index in range(extraction_passes):
                call_start = time.perf_counter()
                response = client.chat.completions.create(
                    model=model_id, messages=messages, temperature=0,
                    response_format={"type": "json_object"}, max_tokens=2048,
                )
                usage = response.usage
                calls.append({
                    "seconds": time.perf_counter() - call_start,
                    "prompt_tokens": usage.prompt_tokens if usage else None,
                    "completion_tokens": usage.completion_tokens if usage else None,
                })
                choice = response.choices[0]
                if choice.finish_reason != "stop" or not choice.message.content:
                    raise ValueError(f"incomplete extraction response: {choice.finish_reason}")
                payload = json.loads(choice.message.content)
                if not isinstance(payload, dict) or not isinstance(payload.get("claims"), list):
                    raise ValueError("expected an extraction object with a claims array")
                for row in payload["claims"]:
                    index = raw_count
                    raw_count += 1
                    try:
                        ext = referenced_statement(text, ranges, row)
                    except ValueError as exc:
                        rejected.append({"index": index, "reason": str(exc)})
                        continue
                    key = (ext.char_interval.start_pos, ext.char_interval.end_pos,
                           tuple(ext.attributes.values()))
                    if pass_index and key in seen:
                        continue
                    seen.add(key)
                    extracted.append((index, ext))

    stats = {
        "raw_extractions": raw_count,
        "duplicates": raw_count - len(extracted) - len(rejected),
        "model_calls": len(calls),
        "model_usage_missing_calls": sum(
            call["prompt_tokens"] is None or call["completion_tokens"] is None for call in calls
        ),
        "prompt_tokens": sum(call["prompt_tokens"] or 0 for call in calls),
        "completion_tokens": sum(call["completion_tokens"] or 0 for call in calls),
        "wall_seconds": time.perf_counter() - start,
        "calls": calls,
    }
    return extracted, rejected, stats

