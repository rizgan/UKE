//! Stage 6 e2e against a disposable Surreal DB (requires .env + running Surreal).

use crate::aliases::AliasIndex;
use crate::chapter::{self, EvidenceRef, RefKind};
use crate::config::Config;
use crate::import_doc;
use crate::mcp::{self, McpState};
use crate::quote::QuoteUri;
use crate::schema;
use crate::search;
use crate::surreal::SurrealHttp;
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;

async fn setup_state() -> Result<(McpState, crate::surreal::ScratchDb)> {
    let db_name = format!("stage6_e2e_{}", uuid::Uuid::new_v4().simple());
    let cfg = Config::load()?.with_db(&db_name);
    cfg.ensure_credentials_present()?;
    let db = SurrealHttp::new(cfg.clone())?;
    let scratch = crate::surreal::ScratchDb(db.clone());
    schema::apply_schema(&db).await?;
    import_doc::smoke_import_single(&db, &cfg, "99593", &cfg.data_dir).await?;
    let aliases = AliasIndex::load(&search::default_aliases_path())?;
    let state = McpState {
        db: Arc::new(db),
        cfg,
        aliases,
    };
    Ok((state, scratch))
}

#[tokio::test]
async fn e2e_mcp_search_chapter_coverage_and_invalid_args() -> Result<()> {
    let (state, _scratch) = match setup_state().await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("skip e2e (surreal/.env): {e}");
            return Ok(());
        }
    };

    // Invalid protocol already covered in unit tests; invalid tool args:
    let bad = mcp::handle_message(
        &state,
        json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"chapter_upsert_sentence","arguments":{
                "chapter_id":"ch1","ordinal":0,"text_ru":"x","refs":[]
            }}
        }),
    )
    .await
    .unwrap();
    assert_eq!(bad["result"]["isError"], true);

    let search = mcp::handle_message(
        &state,
        json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"search_corpus","arguments":{"query":"سنجار","limit":3,"mode":"lexical","rerank":false}}
        }),
    )
    .await
    .unwrap();
    assert_eq!(search["result"]["isError"], false);
    let structured = &search["result"]["structuredContent"];
    assert!(structured["hits"].as_array().is_some());

    // Build a verified quote from the imported doc.
    let sha = import_doc::resolve_current_version(&state.db, &state.cfg.corpus_id, "99593").await?;
    let (raw, _) =
        import_doc::fetch_version_raw(&state.db, &state.cfg.corpus_id, "99593", &sha).await?;
    // Pick a short ASCII-safe window inside the file if present; else first 32 UTF-8 bytes floored.
    let start = 0usize;
    let end = raw.len().clamp(1, 80);
    // Snap to char boundary roughly by validating via QuoteUri helpers in open later.
    let mut byte_end = end;
    while byte_end > start && std::str::from_utf8(&raw[..byte_end]).is_err() {
        byte_end -= 1;
    }
    let uri = QuoteUri {
        corpus_id: state.cfg.corpus_id.clone(),
        archive_id: "99593".into(),
        version_sha256: sha.clone(),
        byte_start: start,
        byte_end,
    };
    let uri_s = uri.to_string();

    let open = mcp::handle_message(
        &state,
        json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"open_quote","arguments":{"quote_uri": uri_s}}
        }),
    )
    .await
    .unwrap();
    assert_eq!(open["result"]["isError"], false);

    let refs = vec![EvidenceRef {
        kind: RefKind::Quote,
        id: uri_s.clone(),
        role: "supports".into(),
    }];
    let wrote = chapter::upsert_sentence(
        &state.db,
        &state.cfg,
        "ch-sinjar",
        "Силовые линии Синджара",
        0,
        "В корпусе зафиксирован исходный фрагмент по Синджару.",
        "source_backed",
        refs.clone(),
    )
    .await?;
    assert!(wrote.get("sentence_id").is_some());

    // Unrelated archive must not mark this sentence.
    let unrelated = chapter::mark_source_changed(&state.db, &state.cfg, "62253").await?;
    let marked = unrelated["marked_review"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        marked.is_empty(),
        "unrelated archive must not mark review: {unrelated}"
    );

    // Current-version match: no stale refs → no mark.
    let still_current = chapter::mark_source_changed(&state.db, &state.cfg, "99593").await?;
    let marked = still_current["marked_review"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        marked.is_empty(),
        "matching current version must not mark: {still_current}"
    );

    // Change current version (new bytes) → automatic stale invalidation via import.
    let mut bumped = raw.clone();
    bumped.extend_from_slice(b"\n");
    import_doc::import_raw_document(
        &state.db,
        &state.cfg,
        "99593",
        state.cfg.data_dir.join("99593.md"),
        bumped,
    )
    .await?;

    let rendered = chapter::render_chapter(&state.db, &state.cfg, "ch-sinjar").await?;
    assert_eq!(rendered.sentences.len(), 1);
    assert_eq!(rendered.sentences[0].review_status, "needs_review");
    assert_eq!(rendered.sentences[0].links[0].href, uri_s);

    // Manual correction supersedes but keeps historical; cite the new current version.
    let sha2 =
        import_doc::resolve_current_version(&state.db, &state.cfg.corpus_id, "99593").await?;
    let (raw2, _) =
        import_doc::fetch_version_raw(&state.db, &state.cfg.corpus_id, "99593", &sha2).await?;
    let mut byte_end2 = raw2.len().clamp(1, 80);
    while byte_end2 > 0 && std::str::from_utf8(&raw2[..byte_end2]).is_err() {
        byte_end2 -= 1;
    }
    let uri2 = QuoteUri {
        corpus_id: state.cfg.corpus_id.clone(),
        archive_id: "99593".into(),
        version_sha256: sha2.clone(),
        byte_start: 0,
        byte_end: byte_end2,
    }
    .to_string();
    let refs2 = vec![EvidenceRef {
        kind: RefKind::Quote,
        id: uri2.clone(),
        role: "supports".into(),
    }];
    let wrote2 = chapter::upsert_sentence(
        &state.db,
        &state.cfg,
        "ch-sinjar",
        "Силовые линии Синджара",
        0,
        "Уточнённая формулировка после проверки источника.",
        "source_backed",
        refs2,
    )
    .await?;
    assert_eq!(wrote2["superseded"].as_array().unwrap().len(), 1);
    let rendered2 = chapter::render_chapter(&state.db, &state.cfg, "ch-sinjar").await?;
    assert_eq!(rendered2.sentences.len(), 1);
    assert_eq!(rendered2.sentences[0].review_status, "current");
    assert_eq!(rendered2.sentences[0].links[0].href, uri2);

    let cov = chapter::upsert_coverage(
        &state.db,
        &state.cfg,
        Some("q-housing"),
        Some("ch-sinjar"),
        "Что известно о плане жилья в Синджаре?",
        "unanswered",
        "В e2e-базе нет curated event_fact; шаблоны evidence пусты намеренно.",
        "evidence_gap",
        vec![],
    )
    .await?;
    assert_eq!(cov["status"], "unanswered");

    let list = mcp::handle_message(
        &state,
        json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"coverage_list","arguments":{"chapter_id":"ch-sinjar"}}
        }),
    )
    .await
    .unwrap();
    assert_eq!(list["result"]["isError"], false);

    // Perspectives tool should return structured cluster (events may be empty).
    let persp = mcp::handle_message(
        &state,
        json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"compare_perspectives","arguments":{"topic":"housing"}}
        }),
    )
    .await
    .unwrap();
    assert_eq!(persp["result"]["isError"], false);

    Ok(())
}

#[tokio::test]
async fn e2e_pilot_claims_bundle_count() -> Result<()> {
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("skip pilot e2e: {e}");
            return Ok(());
        }
    };
    let db = SurrealHttp::new(cfg.clone())?;
    let claims = match chapter::list_candidate_rows(&db, &cfg, None, Some("all"), 100).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("skip pilot e2e list: {e}");
            return Ok(());
        }
    };
    if claims.is_empty() {
        eprintln!("skip pilot e2e: no claims imported");
        return Ok(());
    }
    assert_eq!(
        claims.len(),
        43,
        "pilot corpus should expose 43 claims with original evidence"
    );
    let id = claims[0]
        .get("candidate_id")
        .and_then(|v| v.as_str())
        .unwrap();
    let bundle = chapter::claim_bundle(&db, &cfg, id, 64).await?;
    assert_eq!(bundle["belongs_to_corpus"], true);
    assert_eq!(bundle["link_verified"], true);
    Ok(())
}
