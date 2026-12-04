"""Prompt + few-shot examples for Arabic statement extraction (synthetic only)."""

from __future__ import annotations

import hashlib
import json
import textwrap

import langextract as lx

from . import PROMPT_ID

PROMPT_DESCRIPTION = textwrap.dedent(
    """\
    Extract grounded Arabic statements (تصريحات / مواقف) from news text.

    Rules:
    - extraction_class must be "statement".
    - extraction_text MUST be an exact contiguous verbatim substring of the input
      (Arabic as written; do not paraphrase, translate, or normalize).
    - Prefer attribution frames (قال / أكدت / أعلن / صرّح / بحسب / وفقاً لـ).
    - attributes (string values only):
        speaker: attributed speaker name if present, else empty string
        polarity: one of positive | negative | neutral | mixed | unknown
        modality: one of asserted | reported | possible | necessary | unknown
        original_date: date as written in the source if present, else empty
        evidence: exact supporting clause/substring from the source (verbatim),
                  or empty if none
    - Do not invent speakers, dates, or evidence that are not in the text.
    - Skip headings, pure navigation, and URLs without a statement body.
    """
).strip()


def prompt_sha256_legacy() -> str:
    """Instruction-only digest (already stored on real Stage-3 runs)."""
    return hashlib.sha256(PROMPT_DESCRIPTION.encode("utf-8")).hexdigest()


def _examples_fingerprint() -> str:
    """Stable canonical form of few-shot examples for provenance hashing."""
    rows: list[dict[str, object]] = []
    for ex in examples():
        extractions = []
        for ext in ex.extractions or []:
            attrs = ext.attributes or {}
            extractions.append(
                {
                    "extraction_class": ext.extraction_class or "",
                    "extraction_text": ext.extraction_text or "",
                    "attributes": {str(k): "" if v is None else str(v) for k, v in sorted(attrs.items())},
                }
            )
        rows.append({"text": ex.text or "", "extractions": extractions})
    return json.dumps(rows, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def prompt_sha256() -> str:
    """Digest over instruction text + few-shot examples (current installed prompt)."""
    blob = f"{PROMPT_DESCRIPTION}\n---EXAMPLES---\n{_examples_fingerprint()}"
    return hashlib.sha256(blob.encode("utf-8")).hexdigest()


def examples() -> list[lx.data.ExampleData]:
    """Synthetic Arabic examples — not from any corpus or gold set."""
    return [
        lx.data.ExampleData(
            text=(
                "بغداد — قالت وزيرة الإعمار نورا سالم إن الحكومة وافقت على "
                "خطة لإعادة بناء الجسور المتضررة، بحسب بيان صدر يوم 12 آذار 2024."
            ),
            extractions=[
                lx.data.Extraction(
                    extraction_class="statement",
                    extraction_text=(
                        "قالت وزيرة الإعمار نورا سالم إن الحكومة وافقت على "
                        "خطة لإعادة بناء الجسور المتضررة"
                    ),
                    attributes={
                        "speaker": "نورا سالم",
                        "polarity": "positive",
                        "modality": "reported",
                        "original_date": "12 آذار 2024",
                        "evidence": (
                            "بحسب بيان صدر يوم 12 آذار 2024"
                        ),
                    },
                ),
            ],
        ),
        lx.data.ExampleData(
            text=(
                "أعلن المتحدث باسم البلدية كريم حسن أنه من الممكن تأجيل "
                "افتتاح السوق إذا استمرت أعمال الصيانة."
            ),
            extractions=[
                lx.data.Extraction(
                    extraction_class="statement",
                    extraction_text=(
                        "أعلن المتحدث باسم البلدية كريم حسن أنه من الممكن تأجيل "
                        "افتتاح السوق إذا استمرت أعمال الصيانة"
                    ),
                    attributes={
                        "speaker": "كريم حسن",
                        "polarity": "neutral",
                        "modality": "possible",
                        "original_date": "",
                        "evidence": "",
                    },
                ),
            ],
        ),
    ]


def provenance() -> dict[str, str]:
    return {
        "prompt_id": PROMPT_ID,
        "prompt_sha256": prompt_sha256(),
        # Compatible with runs that already stored the instruction-only digest.
        # Resume may keep the legacy value; never retroactively re-label candidates.
        # New runs should use prompt_sha256. Separate run_id if you need a hard cut.
        "prompt_sha256_legacy": prompt_sha256_legacy(),
    }
