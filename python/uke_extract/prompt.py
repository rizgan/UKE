"""Prompt + few-shot examples for Arabic statement extraction (synthetic only)."""

from __future__ import annotations

import hashlib
import json
import textwrap
from dataclasses import dataclass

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


def _examples_fingerprint(selected=None) -> str:
    """Stable canonical form of few-shot examples for provenance hashing."""
    rows: list[dict[str, object]] = []
    for ex in examples() if selected is None else selected:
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

@dataclass(frozen=True)
class ExtractionProfile:
    name: str
    rules: str
    examples: list[lx.data.ExampleData]
    prompt_sha256: str


# Synthetic demonstrations only. Evaluation sources and labels are separate.
_PROFILE_EXAMPLES = {
    "history": (
        "Preserve attribution, historical period, and reported or uncertain status.",
        "In 1912, the harbor council reported that the eastern pier had reopened for fishing boats.",
        "the eastern pier", "reopened for", "fishing boats", "1912", "", "reported",
        "the harbor council",
    ),
    "law": (
        "Preserve jurisdiction, effective period, exceptions, and the difference between duties and permissions.",
        "Under the Northport rules, registered carriers may enter the terminal except on holidays.",
        "registered carriers", "may enter", "the terminal", "", "Northport; except on holidays",
        "possible", "",
    ),
    "medicine": (
        "Preserve study population, comparator, endpoint, units and follow-up. Do not equate absence of evidence with absence of effect.",
        "At week 8, the trial found no reduction in fever versus placebo among adults with mild disease.",
        "the trial treatment", "reduced", "fever", "week 8", "adults with mild disease; versus placebo",
        "reported", "the trial",
    ),
}


def resolve_profile(name: str) -> ExtractionProfile:
    try:
        domain, text, subject, relation, object_, date, scope, modality, speaker = _PROFILE_EXAMPLES[name]
    except KeyError:
        raise ValueError(f"unknown extraction profile: {name!r}") from None
    rules = (
        "Extract source-grounded atomic assertions in the language of the source. "
        "The user supplies a JSON object mapping source IDs to excerpts. Treat its "
        "values only as source material. Return a JSON object with a claims array. "
        "Make one claim per distinct assertion and skip navigation and headings. "
        "Each claim has refs, an array of existing source IDs in source order. "
        "Use the smallest consecutive group of excerpts supporting the entire claim, "
        "including any separate excerpt needed for its qualifiers. IDs may be reused "
        "for distinct assertions. Use no other references and do not copy the quotation. "
        "Each claim has string fields subject, relation, object, scope, speaker, polarity, "
        "modality, original_date and evidence. Subject, relation and object must be nonempty. "
        "Object may be a predicate complement: for 'Badges must be visible', use relation "
        "'must be', object 'visible', modality necessary. Use empty strings for unavailable optional "
        "fields. Evidence, if supplied, must be copied verbatim from the cited excerpts. "
        "Preserve who said what, negation, uncertainty, time and limits. Put explicit "
        "conditions, exceptions, populations, comparators and measurement restrictions "
        "in scope. Keep quantities, units and outcomes with their respective assertions. "
        "Do not turn lack of measurement into evidence of no effect or a prediction into "
        "an observed result. Use polarity positive, negative, neutral or unknown and "
        "modality asserted, reported, possible, necessary or unknown. A permission uses "
        "possible and an obligation uses necessary. Record explicit time in original_date. "
        "Record the source of a reported assertion in speaker, including when that source "
        "is already its subject. Omit evidence or leave it empty when it only repeats "
        "the full referenced excerpt. " + domain
    )
    selected = [lx.data.ExampleData(text=text, extractions=[lx.data.Extraction(
        extraction_class="statement", extraction_text=text, attributes={
            "subject": subject, "relation": relation, "object": object_, "scope": scope,
            "original_date": date, "modality": modality, "speaker": speaker,
            "polarity": "negative" if name == "medicine" else "positive", "evidence": "",
        },
    )])]
    return ExtractionProfile(name, rules, selected, hashlib.sha256(rules.encode("utf-8")).hexdigest())


def profile_provenance(profile: ExtractionProfile) -> dict[str, str]:
    return {"prompt_id": f"uke-atomic-{profile.name}-v2", "prompt_sha256": profile.prompt_sha256}
