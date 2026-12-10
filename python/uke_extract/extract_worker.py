"""Production LangExtract call against local OpenAI-compatible llama.cpp."""

from __future__ import annotations

import json
import os
import sys
from typing import Any

import langextract as lx
from langextract.factory import ModelConfig

from . import DEFAULT_BASE_URL, DEFAULT_MODEL_ID
from .grounding import attr_str, evidence_is_verbatim, ground_extraction_text
from .referenced import run_referenced_extraction
from .prompt import (
    PROMPT_DESCRIPTION, ExtractionProfile, examples, profile_provenance, provenance, resolve_profile,
)


def build_model_config(
    *,
    model_id: str,
    base_url: str,
    api_key: str,
) -> ModelConfig:
    return ModelConfig(
        model_id=model_id,
        provider="openai",
        provider_kwargs={
            "api_key": api_key,
            "base_url": base_url,
        },
    )


def run_langextract(
    text: str,
    *,
    model_id: str = DEFAULT_MODEL_ID,
    base_url: str = DEFAULT_BASE_URL,
    api_key: str = "local",
    max_char_buffer: int = 2000,
    extraction_passes: int = 1,
    temperature: float = 0.0,
) -> lx.data.AnnotatedDocument:
    """Require a real lx.extract call — no heuristic fallback."""
    if not text or not text.strip():
        raise ValueError("empty document text")

    config = build_model_config(model_id=model_id, base_url=base_url, api_key=api_key)
    # OpenAI-compatible providers: leave fence/schema flags to LangExtract defaults.
    result = lx.extract(
        text_or_documents=text,
        prompt_description=PROMPT_DESCRIPTION,
        examples=examples(),
        config=config,
        max_char_buffer=max_char_buffer,
        extraction_passes=extraction_passes,
        temperature=temperature,
        fetch_urls=False,
    )
    if not isinstance(result, lx.data.AnnotatedDocument):
        # langextract may return a list for multi-doc; we always pass one string
        if isinstance(result, list) and result:
            result = result[0]
        else:
            raise RuntimeError("lx.extract returned unexpected type")
    return result


def materialize_candidates(
    source_text: str,
    annotated: lx.data.AnnotatedDocument,
    profile: ExtractionProfile | None = None,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Ground and validate; return (accepted, rejected_with_reason)."""
    accepted: list[dict[str, Any]] = []
    rejected: list[dict[str, Any]] = []
    extractions = annotated.extractions or []

    for idx, ext in enumerate(extractions):
        base = {
            "index": idx,
            "extraction_class": getattr(ext, "extraction_class", None),
            "extraction_text": getattr(ext, "extraction_text", None),
        }
        try:
            if ext.extraction_class != "statement":
                raise ValueError(f"unsupported extraction_class={ext.extraction_class!r}")
            interval = ext.char_interval
            if interval is None and profile and ext.extraction_text:
                # A repeated extraction may lack a library alignment. Resolve only
                # a verbatim quotation with exactly one possible position.
                start = source_text.find(ext.extraction_text)
                if start >= 0 and source_text.find(ext.extraction_text, start + 1) < 0:
                    interval = lx.data.CharInterval(start_pos=start, end_pos=start + len(ext.extraction_text))
            if interval is None:
                raise ValueError("ungrounded extraction (char_interval is None)")
            span = ground_extraction_text(
                source_text,
                ext.extraction_text,
                interval.start_pos,
                interval.end_pos,
            )
            attrs = ext.attributes or {}
            evidence = attr_str(attrs, "evidence")
            if not evidence_is_verbatim(source_text, evidence):
                raise ValueError("evidence is not an exact substring of the source")

            claim = {}
            if profile:
                if evidence and evidence not in span.text:
                    raise ValueError("evidence is outside the supporting quotation")
                claim = {key: attr_str(attrs, key) for key in ("subject", "relation", "object", "scope")}
                if not all(claim[key] for key in ("subject", "relation", "object")):
                    raise ValueError("atomic assertion lacks subject, relation or object")
                claim = {"atomic_claim": {**claim, "profile": profile.name}}

            accepted.append(
                {
                    **base,
                    **claim,
                    "byte_start": span.byte_start,
                    "byte_end": span.byte_end,
                    "char_start": span.char_start,
                    "char_end": span.char_end,
                    "statement_ar": span.text,
                    "speaker": attr_str(attrs, "speaker") or None,
                    "polarity": attr_str(attrs, "polarity") or "unknown",
                    "modality": attr_str(attrs, "modality") or "unknown",
                    "original_date": attr_str(attrs, "original_date") or None,
                    "evidence_ar": evidence or None,
                    "alignment_status": (
                        ext.alignment_status.value
                        if getattr(ext, "alignment_status", None) is not None
                        else None
                    ),
                    "status": "candidate",
                }
            )
        except ValueError as e:
            rejected.append({**base, "reason": str(e)})

    return accepted, rejected


def extract_document(payload: dict[str, Any]) -> dict[str, Any]:
    text = payload.get("text") or ""
    model_id = payload.get("model_id") or DEFAULT_MODEL_ID
    base_url = payload.get("base_url") or os.environ.get(
        "UKE_LLM_BASE_URL", DEFAULT_BASE_URL
    )
    api_key = payload.get("api_key") or os.environ.get("UKE_LLM_API_KEY", "local")
    max_char_buffer = int(payload.get("max_char_buffer") or 2000)
    extraction_passes = int(payload.get("extraction_passes") or 1)

    selected = payload.get("profile")
    profile = resolve_profile(selected) if selected is not None else None
    if profile:
        indexed, rejected, stats = run_referenced_extraction(
            text, rules=profile.rules, model_id=model_id, base_url=base_url, api_key=api_key,
            max_char_buffer=max_char_buffer, extraction_passes=extraction_passes,
        )
        annotated = lx.data.AnnotatedDocument(extractions=[ext for _, ext in indexed])
        accepted, invalid = materialize_candidates(text, annotated, profile)
        for row in accepted + invalid:
            row["index"] = indexed[row["index"]][0]
        rejected = sorted(rejected + invalid, key=lambda row: row["index"])
    else:
        annotated = run_langextract(
            text, model_id=model_id, base_url=base_url, api_key=api_key,
            max_char_buffer=max_char_buffer, extraction_passes=extraction_passes,
        )
        accepted, rejected = materialize_candidates(text, annotated)
        stats = {"raw_extractions": len(annotated.extractions or [])}
    meta = profile_provenance(profile) if profile else provenance()
    return {
        "ok": True,
        "model_id": model_id,
        "base_url": base_url,
        "prompt_id": meta["prompt_id"],
        "prompt_sha256": meta["prompt_sha256"],
        "candidates": accepted,
        "rejected": rejected,
        "stats": {
            "accepted": len(accepted),
            "rejected": len(rejected),
            **stats,
        },
    }


def main(argv: list[str] | None = None) -> int:
    argv = argv if argv is not None else sys.argv[1:]
    if argv and argv[0] in {"-h", "--help"}:
        print(
            "Usage: python -m uke_extract < request.json > response.json\n"
            "Reads one JSON object from stdin with field text (+ optional model/base_url).",
            file=sys.stderr,
        )
        return 0

    payload = {}
    try:
        raw_in = sys.stdin.read()
        if not raw_in.strip():
            raise ValueError("empty stdin; expected JSON request")
        payload = json.loads(raw_in)
        out = extract_document(payload)
        json.dump(out, sys.stdout, ensure_ascii=False)
        sys.stdout.write("\n")
        return 0
    except Exception as e:  # noqa: BLE001 — boundary for CLI subprocess
        err = {
            "ok": False,
            "error": str(e),
            "error_type": type(e).__name__,
        }
        if isinstance(payload, dict) and payload.get("profile") is None:
            err.update(provenance())
        json.dump(err, sys.stdout, ensure_ascii=False)
        sys.stdout.write("\n")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
