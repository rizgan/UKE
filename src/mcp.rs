//! MCP 2025-03-26 JSON-RPC stdio server for external agents (Pi/Codex).
//! No arbitrary agent-supplied SQL or shell execution.

use crate::aliases::AliasIndex;
use crate::chapter::{self, EvidenceRef};
use crate::config::Config;
use crate::embed_client::EmbedClient;
use crate::evidence;
use crate::hybrid_search::{self, SearchMode, DEFAULT_RERANK_POOL};
use crate::search::SearchFilters;
use crate::surreal::SurrealHttp;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;

#[path = "multihop.rs"]
mod multihop;

#[path = "reader_context.rs"]
mod reader_context;

pub const PROTOCOL_VERSION: &str = "2025-03-26";
pub const SERVER_NAME: &str = "uke";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct McpState {
    pub db: Arc<SurrealHttp>,
    pub cfg: Config,
    pub aliases: AliasIndex,
}

const MAX_RERANK_POOL: u64 = 300;

pub fn tool_defs() -> Value {
    json!([
        {
            "name": "search_corpus",
            "description": "Search the allowlisted corpus (lexical|semantic|hybrid). Returns reader_context (selected passages for answering, up to 1600 tokens) and ranked hits with exact quote_uri, byte spans, context, and optional fusion ranks. Does not invent citations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query (AR/RU)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 5},
                    "mode": {"type": "string", "enum": ["lexical", "semantic", "hybrid"], "default": "hybrid", "description": "multi_hop defaults to and requires lexical."},
                    "collapse_reprints": {"type": "boolean", "default": false, "description": "Group exact and near-identical paragraphs after ranking. Return other citations in reprints."},
                    "rerank": {"type": "boolean", "default": true, "description": "Rescore hits in any mode before selecting reader passages. Adds rerank_score to hits. Unavailable for multi_hop."},
                    "rerank_pool": {"type": "integer", "minimum": 1, "maximum": MAX_RERANK_POOL, "default": DEFAULT_RERANK_POOL, "description": "Initial candidates before document expansion. Also caps returned hits when reranking."},
                    "language": {"type": "string", "enum": ["all", "ar", "ru"], "default": "all"},
                    "task": {"type": "string", "enum": ["search", "multi_hop", "verify"], "default": "search", "description": "Choose multi_hop only for explicit multi-hop question answering; verify uses single retrieval."},
                    "reader_anchor_count": {"type": "integer", "enum": [3, 6], "default": 6, "description": "Maximum initial ranked passages used to build reader_context."},
                    "follow_ups": {"type": "integer", "minimum": 0, "maximum": 3, "default": 0, "description": "Multi-hop by supplemental queries: up to N LLM-proposed queries for missing links, searched with the same mode and reranking; hit lists are interleaved. Returns follow_ups steps. Not combinable with task multi_hop."},
                    "archive_id": {"type": "string", "description": "Optional archive filter."}
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "open_quote",
            "description": "Open an exact source span by quote_uri. Optionally validate a context substring within margin. Returns text and containing paragraph.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "quote_uri": {"type": "string"},
                    "context": {"type": "string"},
                    "margin": {"type": "integer", "minimum": 0, "default": 64}
                },
                "required": ["quote_uri"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_claims",
            "description": "List statement claims/candidates that belong to the configured corpus (pilot has 43 claims with original evidence).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "archive_id": {"type": "string"},
                    "status": {"type": "string", "default": "all"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 50}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_claim_bundle",
            "description": "Load one claim/candidate with provenance plus verified quote text from the corpus. Fails if the candidate is not in this corpus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "candidate_id": {"type": "string"},
                    "margin": {"type": "integer", "minimum": 0, "default": 64}
                },
                "required": ["candidate_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "set_claim_status",
            "description": "Auditable claim status edit (candidate|accepted|rejected|disputed). Writes claim_status_decision. Optionally marks dependent draft sentences needs_review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "candidate_id": {"type": "string"},
                    "status": {"type": "string", "enum": ["candidate", "accepted", "rejected", "disputed"]},
                    "note": {"type": "string"},
                    "actor": {"type": "string", "default": "mcp"},
                    "mark_dependents": {"type": "boolean", "default": true}
                },
                "required": ["candidate_id", "status"],
                "additionalProperties": false
            }
        },
        {
            "name": "compare_perspectives",
            "description": "Compare sources/positions for a topic using curated events and typed source links. Distinguishes independent, unknown, and derivative archives; does not invent independence.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "topic": {"type": "string"}
                },
                "required": ["topic"],
                "additionalProperties": false
            }
        },
        {
            "name": "chapter_upsert_sentence",
            "description": "Record a Russian chapter sentence/paragraph with multiple exact quote/claim/event refs. Verifies every link against the corpus. Manual correction supersedes the prior sentence at the same ordinal while preserving historical citation/draft rows.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chapter_id": {"type": "string"},
                    "title": {"type": "string", "default": ""},
                    "ordinal": {"type": "integer", "minimum": 0},
                    "text_ru": {"type": "string"},
                    "kind": {
                        "type": "string",
                        "enum": ["source_backed", "analyst_interpretation", "conflict_note"],
                        "default": "source_backed"
                    },
                    "refs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["quote", "claim", "event"]},
                                "id": {"type": "string"},
                                "role": {"type": "string"}
                            },
                            "required": ["kind", "id", "role"]
                        }
                    }
                },
                "required": ["chapter_id", "ordinal", "text_ru", "refs"],
                "additionalProperties": false
            }
        },
        {
            "name": "chapter_render",
            "description": "Render a chapter with current/needs_review sentences and machine-readable citation links. Historical superseded sentences are omitted from the render but remain stored.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chapter_id": {"type": "string"}
                },
                "required": ["chapter_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "coverage_upsert",
            "description": "Track question coverage as supported|disputed|unanswered with justification, linked evidence, and distinction (analyst_interpretation|source_conflict|evidence_gap|none). Does not promise external model review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "question_id": {"type": "string"},
                    "chapter_id": {"type": "string"},
                    "question_text": {"type": "string"},
                    "status": {"type": "string", "enum": ["supported", "disputed", "unanswered"]},
                    "justification": {"type": "string"},
                    "distinction": {
                        "type": "string",
                        "enum": ["none", "analyst_interpretation", "source_conflict", "evidence_gap"],
                        "default": "none"
                    },
                    "evidence_refs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["quote", "claim", "event"]},
                                "id": {"type": "string"},
                                "role": {"type": "string"}
                            },
                            "required": ["kind", "id", "role"]
                        }
                    }
                },
                "required": ["question_text", "status", "justification"],
                "additionalProperties": false
            }
        },
        {
            "name": "coverage_list",
            "description": "List coverage records with statuses, justifications, distinctions, and evidence refs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chapter_id": {"type": "string"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "mark_source_changed",
            "description": "After a current-source change for an archive, mark precisely dependent draft sentences needs_review. Unrelated sentences are unaffected; historical rows stay preserved.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "archive_id": {"type": "string"}
                },
                "required": ["archive_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_review_queue",
            "description": "List draft sentences marked needs_review after claim edits or source changes.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }
    ])
}

fn ok_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err_result(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut err = json!({"code": code, "message": message});
    if let Some(d) = data {
        err.as_object_mut().unwrap().insert("data".into(), d);
    }
    json!({"jsonrpc": "2.0", "id": id, "error": err})
}

fn tool_result(payload: Value, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())}],
        "structuredContent": payload,
        "isError": is_error
    })
}

fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .with_context(|| format!("missing or empty string argument: {key}"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

fn reader_anchor_count(args: &Value) -> Result<usize> {
    match args.get("reader_anchor_count") {
        None => Ok(6),
        Some(value) => match value.as_u64() {
            Some(3) => Ok(3),
            Some(6) => Ok(6),
            _ => anyhow::bail!("reader_anchor_count must be an integer equal to 3 or 6"),
        },
    }
}

fn opt_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key)
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(default)
}

fn opt_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn parse_refs(args: &Value, key: &str) -> Result<Vec<EvidenceRef>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => chapter::parse_refs_arg(v),
    }
}

pub async fn handle_message(state: &McpState, msg: Value) -> Option<Value> {
    let jsonrpc = msg.get("jsonrpc").and_then(|v| v.as_str());
    if jsonrpc != Some("2.0") {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        return Some(err_result(
            &id,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
            None,
        ));
    }

    let method = match msg.get("method").and_then(|v| v.as_str()) {
        Some(m) => m,
        None => {
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            return Some(err_result(
                &id,
                -32600,
                "Invalid Request: method required",
                None,
            ));
        }
    };

    if method.starts_with("notifications/") {
        return None;
    }

    let id = msg.get("id").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let params = msg.get("params").cloned().unwrap_or(json!({}));
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // Negotiate: accept 2025-03-26; otherwise still advertise our version.
            let negotiated = if requested == PROTOCOL_VERSION || requested.is_empty() {
                PROTOCOL_VERSION
            } else if requested.starts_with("2024-") || requested.starts_with("2025-") {
                // Prefer our supported version when client offers another dated MCP version.
                PROTOCOL_VERSION
            } else {
                PROTOCOL_VERSION
            };
            Some(ok_result(
                &id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": {"listChanged": false}
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": SERVER_VERSION
                    },
                    "instructions": "UKE corpus MCP. Launch from repo root: `uke mcp` or `python -m uke_mcp`. Tools search/open claims and write Russian chapter drafts with verified quote links. No external model review is performed."
                }),
            ))
        }
        "ping" => Some(ok_result(&id, json!({}))),
        "tools/list" => Some(ok_result(&id, json!({ "tools": tool_defs() }))),
        "tools/call" => {
            let params = msg.get("params").cloned().unwrap_or(json!({}));
            let name = match params.get("name").and_then(|v| v.as_str()) {
                Some(n) => n,
                None => {
                    return Some(err_result(
                        &id,
                        -32602,
                        "Invalid params: tools/call requires name",
                        None,
                    ));
                }
            };
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if !args.is_object() && !args.is_null() {
                return Some(err_result(
                    &id,
                    -32602,
                    "Invalid params: arguments must be an object",
                    None,
                ));
            }
            match call_tool(state, name, &args).await {
                Ok(payload) => Some(ok_result(&id, tool_result(payload, false))),
                Err(e) => Some(ok_result(
                    &id,
                    tool_result(json!({"error": format!("{e:#}"), "tool": name}), true),
                )),
            }
        }
        _ => Some(err_result(
            &id,
            -32601,
            &format!("Method not found: {method}"),
            None,
        )),
    }
}

fn multi_hop_task(args: &Value) -> Result<bool> {
    match args.get("task").map(Value::as_str) {
        None | Some(Some("search" | "verify")) => Ok(false),
        Some(Some("multi_hop")) => Ok(true),
        _ => anyhow::bail!("task must be search, multi_hop, or verify"),
    }
}

fn follow_up_rounds(args: &Value) -> Result<usize> {
    match args.get("follow_ups") {
        None => Ok(0),
        Some(value) => value
            .as_u64()
            .filter(|n| *n <= crate::follow_up::MAX_FOLLOW_UPS as u64)
            .map(|n| n as usize)
            .with_context(|| {
                format!(
                    "follow_ups must be an integer from 0 to {}",
                    crate::follow_up::MAX_FOLLOW_UPS
                )
            }),
    }
}

fn search_mode(args: &Value, multi_hop: bool) -> Result<SearchMode> {
    SearchMode::parse(opt_str(args, "mode").unwrap_or(if multi_hop { "lexical" } else { "hybrid" }))
}

fn rerank_pool(args: &Value, multi_hop: bool) -> Result<Option<usize>> {
    let enabled = match args.get("rerank") {
        None => !multi_hop,
        Some(value) => value.as_bool().context("rerank must be a boolean")?,
    };
    anyhow::ensure!(
        !enabled || !multi_hop,
        "rerank is unavailable for multi_hop"
    );
    let pool = match args.get("rerank_pool") {
        None => DEFAULT_RERANK_POOL as u64,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=MAX_RERANK_POOL).contains(n))
            .with_context(|| {
                format!("rerank_pool must be an integer from 1 to {MAX_RERANK_POOL}")
            })?,
    };
    Ok(enabled.then_some(pool as usize))
}

async fn followup_search(
    state: &McpState,
    question: &str,
    filters: &SearchFilters,
    lang: &str,
    limit: usize,
    collapse: bool,
    payload: &mut Value,
) {
    if std::env::var_os("UKE_FOLLOWUP_PYTHON").is_none() {
        payload["retrieval"] = json!({"status": "disabled"});
        return;
    }
    let first = &payload["reader_context"];
    let mut routing = multihop::worker(
        "generate",
        json!({"question": question, "first": first["passages"]}),
        47,
    )
    .await
    .unwrap_or_else(|_| json!({"status": "generator_unavailable"}));
    if routing["status"] == "query" {
        let cfg = &state.cfg;
        let db = state.db.as_ref();
        let selection = async {
            let query = routing["query"]
                .as_str()
                .context("missing follow-up query")?;
            let resp = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                let resp = hybrid_search::search_quiet(
                    db,
                    cfg,
                    query,
                    limit,
                    filters,
                    &state.aliases,
                    SearchMode::Lexical,
                    None,
                    &cfg.embed_model_sha256,
                    None,
                    collapse,
                )
                .await?;
                reader_context::build(db, &cfg.corpus_id, query, &resp.hits, lang, 6).await
            })
            .await??;
            let selected = multihop::worker(
                "pack",
                json!({
                    "question": question, "query": query,
                    "first": first["passages"], "second": resp["passages"],
                }),
                10,
            )
            .await?;
            multihop::install_selection(first, &resp, selected)
        }
        .await;
        routing["status"] = json!(match selection {
            Ok(Some(context)) => {
                payload["reader_context"] = context;
                "joint"
            }
            Ok(None) => "reservation_no_op",
            Err(_) => "supplemental_error",
        });
    }
    payload["retrieval"] = routing;
}

async fn call_tool(state: &McpState, name: &str, args: &Value) -> Result<Value> {
    let db = state.db.as_ref();
    let cfg = &state.cfg;
    match name {
        "search_corpus" => {
            let query = require_str(args, "query")?;
            let multi_hop = multi_hop_task(args)?;
            let pool = rerank_pool(args, multi_hop)?;
            let collapse = match args.get("collapse_reprints") {
                None => false,
                Some(value) => value
                    .as_bool()
                    .context("collapse_reprints must be a boolean")?,
            };
            let anchor_count = reader_anchor_count(args)?;
            let limit = opt_usize(args, "limit", if multi_hop { 20 } else { 5 }).clamp(1, 50);
            let mode = search_mode(args, multi_hop)?;
            if multi_hop && (!matches!(mode, SearchMode::Lexical) || anchor_count != 6) {
                anyhow::bail!("multi_hop requires lexical mode and six reader anchors");
            }
            let follow_ups = follow_up_rounds(args)?;
            if multi_hop && follow_ups > 0 {
                anyhow::bail!("follow_ups is unavailable for task multi_hop");
            }
            let lang = opt_str(args, "language").unwrap_or("all");
            let archive = opt_str(args, "archive_id");
            let filters = SearchFilters {
                archive_id: archive.map(|s| s.to_string()),
                language: Some(lang.to_string()),
            };
            let embed_client;
            let embed_ref = if matches!(mode, SearchMode::Semantic | SearchMode::Hybrid) {
                embed_client = EmbedClient::new(
                    &cfg.embed_base_url,
                    &cfg.embed_model_id,
                    &cfg.embed_api_key,
                    cfg.embed_dims,
                )?;
                Some(&embed_client)
            } else {
                None
            };
            let mut steps = None;
            let resp = if follow_ups > 0 {
                let searcher = crate::follow_up::Searcher {
                    db,
                    cfg,
                    filters: &filters,
                    aliases: &state.aliases,
                    mode,
                    embed: embed_ref,
                    rerank_pool: pool,
                    collapse,
                };
                let (resp, s) =
                    crate::follow_up::search(&searcher, query, limit, follow_ups).await?;
                steps = Some(s);
                resp
            } else {
                hybrid_search::search_quiet(
                    db,
                    cfg,
                    query,
                    limit,
                    &filters,
                    &state.aliases,
                    mode,
                    embed_ref,
                    &cfg.embed_model_sha256,
                    pool,
                    collapse,
                )
                .await?
            };
            let context =
                reader_context::build(db, &cfg.corpus_id, query, &resp.hits, lang, anchor_count)
                    .await;
            let context = match (context, &steps) {
                (Ok(context), _) => context,
                // Follow-up rounds degrade instead of failing: keep the hits already found.
                (Err(e), Some(_)) => json!({"passages": [], "error": format!("{e:#}")}),
                (Err(e), None) => return Err(e),
            };
            let mut payload = serde_json::to_value(resp)?;
            payload["reader_context"] = context;
            if let Some(steps) = steps {
                payload["follow_ups"] = json!(steps);
            }
            if multi_hop {
                followup_search(state, query, &filters, lang, limit, collapse, &mut payload).await;
            }
            Ok(payload)
        }
        "open_quote" => {
            let uri = require_str(args, "quote_uri")?;
            let context = opt_str(args, "context");
            let margin = opt_usize(args, "margin", 64);
            chapter::open_quote_payload(db, uri, context, margin).await
        }
        "list_claims" => {
            let archive = opt_str(args, "archive_id");
            let status = opt_str(args, "status").unwrap_or("all");
            let limit = opt_usize(args, "limit", 50).clamp(1, 500);
            let items = chapter::list_candidate_rows(db, cfg, archive, Some(status), limit).await?;
            Ok(json!({
                "corpus_id": cfg.corpus_id,
                "count": items.len(),
                "claims": items
            }))
        }
        "get_claim_bundle" => {
            let id = require_str(args, "candidate_id")?;
            let margin = opt_usize(args, "margin", 64);
            chapter::claim_bundle(db, cfg, id, margin).await
        }
        "set_claim_status" => {
            let id = require_str(args, "candidate_id")?;
            let status = require_str(args, "status")?;
            let note = opt_str(args, "note");
            let actor = opt_str(args, "actor").unwrap_or("mcp");
            let mark = opt_bool(args, "mark_dependents", true);
            chapter::set_claim_status(db, cfg, id, status, note, actor, mark).await
        }
        "compare_perspectives" => {
            let topic = require_str(args, "topic")?;
            let cluster = evidence::compare_perspectives_value(db, cfg, topic).await?;
            Ok(serde_json::to_value(cluster)?)
        }
        "chapter_upsert_sentence" => {
            let chapter_id = require_str(args, "chapter_id")?;
            let title = opt_str(args, "title").unwrap_or(chapter_id);
            let ordinal = args
                .get("ordinal")
                .and_then(|v| v.as_i64())
                .context("ordinal required (integer)")?;
            let text_ru = require_str(args, "text_ru")?;
            let kind = opt_str(args, "kind").unwrap_or("source_backed");
            let refs = parse_refs(args, "refs")?;
            if refs.is_empty() {
                bail!("refs must contain at least one verified quote/claim/event reference");
            }
            chapter::upsert_sentence(db, cfg, chapter_id, title, ordinal, text_ru, kind, refs).await
        }
        "chapter_render" => {
            let chapter_id = require_str(args, "chapter_id")?;
            let rendered = chapter::render_chapter(db, cfg, chapter_id).await?;
            Ok(serde_json::to_value(rendered)?)
        }
        "coverage_upsert" => {
            let qtext = require_str(args, "question_text")?;
            let status = require_str(args, "status")?;
            let justification = require_str(args, "justification")?;
            let distinction = opt_str(args, "distinction").unwrap_or("none");
            let qid = opt_str(args, "question_id");
            let ch = opt_str(args, "chapter_id");
            let refs = parse_refs(args, "evidence_refs")?;
            chapter::upsert_coverage(
                db,
                cfg,
                qid,
                ch,
                qtext,
                status,
                justification,
                distinction,
                refs,
            )
            .await
        }
        "coverage_list" => {
            let ch = opt_str(args, "chapter_id");
            let items = chapter::list_coverage(db, cfg, ch).await?;
            Ok(json!({"coverage": items}))
        }
        "mark_source_changed" => {
            let archive_id = require_str(args, "archive_id")?;
            chapter::mark_source_changed(db, cfg, archive_id).await
        }
        "list_review_queue" => {
            let items = chapter::list_review_queue(db, cfg).await?;
            Ok(json!({"review_queue": items}))
        }
        other => bail!("Unknown tool: {other}"),
    }
}

/// How JSON-RPC responses are written on stdout.
/// Default for newline-delimited requests is a single JSON object + `\n`.
/// Legacy Content-Length requests get Content-Length responses mirrored back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseFraming {
    Newline,
    ContentLength,
}

fn encode_response(resp: &Value, framing: ResponseFraming) -> Result<Vec<u8>> {
    let body = serde_json::to_string(resp)?;
    match framing {
        ResponseFraming::Newline => {
            let mut out = body.into_bytes();
            out.push(b'\n');
            Ok(out)
        }
        ResponseFraming::ContentLength => {
            Ok(format!("Content-Length: {}\r\n\r\n{}", body.len(), body).into_bytes())
        }
    }
}

/// Stdio MCP loop: one JSON-RPC object per line (or Content-Length framed).
/// Responses match the request framing; newline is the default for Pi/standard clients.
pub async fn run_stdio(state: McpState) -> Result<()> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut stdout = std::io::stdout();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Optional Content-Length framing: if line looks like a header, read headers + body.
        let (msg, framing) = if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            let mut content_length = None;
            let first = trimmed;
            if let Some(rest) = first.split_once(':') {
                content_length = rest.1.trim().parse::<usize>().ok();
            }
            // Consume remaining headers until blank line.
            loop {
                line.clear();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    return Ok(());
                }
                if line.trim().is_empty() {
                    break;
                }
                if line.to_ascii_lowercase().starts_with("content-length:") {
                    if let Some(rest) = line.split_once(':') {
                        content_length = rest.1.trim().parse::<usize>().ok();
                    }
                }
            }
            let len = content_length.context("Content-Length header missing")?;
            let mut buf = vec![0u8; len];
            use std::io::Read;
            reader.read_exact(&mut buf)?;
            (
                serde_json::from_slice::<Value>(&buf).context("parse MCP body JSON")?,
                ResponseFraming::ContentLength,
            )
        } else {
            match serde_json::from_str::<Value>(trimmed) {
                Ok(v) => (v, ResponseFraming::Newline),
                Err(e) => {
                    let resp = err_result(&Value::Null, -32700, &format!("Parse error: {e}"), None);
                    write_response(&mut stdout, &resp, ResponseFraming::Newline)?;
                    continue;
                }
            }
        };

        if let Some(resp) = handle_message(&state, msg).await {
            write_response(&mut stdout, &resp, framing)?;
        }
    }
    Ok(())
}

fn write_response(
    stdout: &mut std::io::Stdout,
    resp: &Value,
    framing: ResponseFraming,
) -> Result<()> {
    let bytes = encode_response(resp, framing)?;
    stdout.write_all(&bytes)?;
    stdout.flush()?;
    Ok(())
}

/// Process a single JSON-RPC line (used by tests and simple clients).
#[allow(dead_code)]
pub async fn handle_line(state: &McpState, line: &str) -> Option<Value> {
    let msg: Value = serde_json::from_str(line).ok()?;
    handle_message(state, msg).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_rerank_schema_and_defaults() {
        let tools = tool_defs();
        let search = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "search_corpus")
            .unwrap();
        let props = &search["inputSchema"]["properties"];
        assert_eq!(props["collapse_reprints"]["type"], "boolean");
        assert_eq!(props["collapse_reprints"]["default"], false);
        assert_eq!(props["rerank"]["type"], "boolean");
        assert_eq!(props["mode"]["default"], "hybrid");
        assert_eq!(props["rerank"]["default"], true);
        let pool = &props["rerank_pool"];
        assert_eq!(pool["type"], "integer");
        assert_eq!(pool["minimum"], 1);
        assert_eq!(pool["maximum"], 300);
        assert_eq!(pool["default"], 200);
        for args in [
            json!({}),
            json!({"task":"search"}),
            json!({"task":"verify"}),
        ] {
            let multi = multi_hop_task(&args).unwrap();
            assert_eq!(search_mode(&args, multi).unwrap(), SearchMode::Hybrid);
            assert_eq!(rerank_pool(&args, multi).unwrap(), Some(200));
        }
        let args = json!({"task":"multi_hop"});
        let multi = multi_hop_task(&args).unwrap();
        assert_eq!(search_mode(&args, multi).unwrap(), SearchMode::Lexical);
        assert_eq!(rerank_pool(&args, multi).unwrap(), None);
        assert_eq!(
            rerank_pool(&json!({"rerank_pool":10}), false).unwrap(),
            Some(10)
        );
        assert_eq!(
            rerank_pool(&json!({"rerank":false,"rerank_pool": 10}), false).unwrap(),
            None
        );
        assert_eq!(
            rerank_pool(&json!({"rerank": true}), false).unwrap(),
            Some(200)
        );
        for n in [1, 200, 300] {
            assert_eq!(
                rerank_pool(&json!({"rerank": true, "rerank_pool": n}), false).unwrap(),
                Some(n)
            );
        }
    }

    #[tokio::test]
    async fn invalid_rerank_arguments_are_tool_errors() {
        let state = dummy_state();
        for (mut args, message) in [
            (json!({"rerank_pool": 0}), "rerank_pool"),
            (json!({"rerank": true, "rerank_pool": 301}), "rerank_pool"),
            (json!({"rerank_pool": 1.5}), "rerank_pool"),
            (json!({"collapse_reprints": "true"}), "boolean"),
            (json!({"rerank": "true"}), "boolean"),
            (json!({"rerank": true, "task": "multi_hop"}), "multi_hop"),
        ] {
            args["query"] = json!("test");
            let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"search_corpus","arguments":args}});
            let resp = handle_message(&state, req).await.unwrap();
            assert_eq!(resp["result"]["isError"], true);
            assert!(resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(message));
        }
    }

    #[test]
    fn follow_ups_are_bounded_integers() {
        assert_eq!(follow_up_rounds(&json!({})).unwrap(), 0);
        assert_eq!(follow_up_rounds(&json!({"follow_ups": 2})).unwrap(), 2);
        for bad in [json!(4), json!(-1), json!("2"), json!(1.5)] {
            assert!(follow_up_rounds(&json!({ "follow_ups": bad })).is_err());
        }
    }

    #[test]
    fn only_explicit_multi_hop_selects_followup() {
        assert!(!multi_hop_task(&json!({})).unwrap());
        for task in ["search", "verify"] {
            assert!(!multi_hop_task(&json!({"task": task})).unwrap());
        }
        assert!(multi_hop_task(&json!({"task": "multi_hop"})).unwrap());
        for bad in [json!("answer"), json!(null), json!(true)] {
            assert!(multi_hop_task(&json!({"task": bad})).is_err());
        }
    }

    #[test]
    fn reader_anchor_count_accepts_only_three_or_six() {
        for (args, expected) in [
            (serde_json::json!({}), 6),
            (serde_json::json!({"reader_anchor_count": 3}), 3),
            (serde_json::json!({"reader_anchor_count": 6}), 6),
        ] {
            assert_eq!(super::reader_anchor_count(&args).unwrap(), expected);
        }
        for invalid in [
            serde_json::json!(0),
            serde_json::json!(4),
            serde_json::json!(-1),
            serde_json::json!(3.0),
            serde_json::json!("3"),
            serde_json::Value::Null,
        ] {
            assert!(super::reader_anchor_count(
                &serde_json::json!({"reader_anchor_count": invalid})
            )
            .is_err());
        }
    }

    use super::*;

    fn dummy_state() -> McpState {
        // Protocol tests do not touch DB for initialize/list/unknown.
        // Build a placeholder Config; tools that need DB are tested in e2e.
        let cfg = Config {
            surreal_url: "http://127.0.0.1:28741".into(),
            surreal_ns: "uke".into(),
            surreal_db: "mcp-protocol".into(),
            surreal_user: "root".into(),
            surreal_pass: "test".into(),
            corpus_id: "sinjar-pilot-8".into(),
            data_dir: "tmp".into(),
            llm_base_url: "http://127.0.0.1:28742/v1".into(),
            llm_model_id: "uke-extract".into(),
            llm_api_key: "local".into(),
            embed_base_url: "http://127.0.0.1:28743/v1".into(),
            embed_model_id: "bge-m3".into(),
            embed_model_sha256: "x".into(),
            embed_api_key: "local".into(),
            embed_dims: 1024,
        };
        let db = SurrealHttp::new(cfg.clone()).expect("db client");
        McpState {
            db: Arc::new(db),
            cfg,
            aliases: AliasIndex::default(),
        }
    }

    #[tokio::test]
    async fn initialize_negotiates_2025_03_26() {
        let state = dummy_state();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}
            }
        });
        let resp = handle_message(&state, req).await.expect("response");
        assert_eq!(resp["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(resp["result"]["serverInfo"]["name"], "uke");
        assert!(resp["result"]["capabilities"]["tools"].is_object());
    }

    #[tokio::test]
    async fn initialized_notification_has_no_response() {
        let state = dummy_state();
        let req = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        assert!(handle_message(&state, req).await.is_none());
    }

    #[tokio::test]
    async fn tools_list_includes_stage6_tools() {
        let state = dummy_state();
        let req = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
        let resp = handle_message(&state, req).await.unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()))
            .collect();
        assert!(names.contains(&"search_corpus"));
        assert!(names.contains(&"open_quote"));
        assert!(names.contains(&"get_claim_bundle"));
        assert!(names.contains(&"compare_perspectives"));
        assert!(names.contains(&"chapter_upsert_sentence"));
        assert!(names.contains(&"coverage_upsert"));
        assert!(names.contains(&"mark_source_changed"));
        for t in tools {
            assert!(t.get("description").and_then(|v| v.as_str()).unwrap().len() > 20);
            assert!(t.get("inputSchema").is_some());
        }
    }

    #[tokio::test]
    async fn invalid_jsonrpc_version_errors() {
        let state = dummy_state();
        let req = json!({"jsonrpc":"1.0","id":3,"method":"ping"});
        let resp = handle_message(&state, req).await.unwrap();
        assert_eq!(resp["error"]["code"], -32600);
    }

    #[tokio::test]
    async fn unknown_method_errors() {
        let state = dummy_state();
        let req = json!({"jsonrpc":"2.0","id":4,"method":"resources/list"});
        let resp = handle_message(&state, req).await.unwrap();
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn tools_call_missing_name_errors() {
        let state = dummy_state();
        let req = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{}});
        let resp = handle_message(&state, req).await.unwrap();
        assert_eq!(resp["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn tools_call_unknown_tool_is_tool_error() {
        let state = dummy_state();
        let req = json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"drop_tables","arguments":{}}
        });
        let resp = handle_message(&state, req).await.unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Unknown tool") || text.contains("error"));
    }

    #[tokio::test]
    async fn tools_call_invalid_args_for_open_quote() {
        let state = dummy_state();
        let req = json!({
            "jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":"open_quote","arguments":{"quote_uri":""}}
        });
        let resp = handle_message(&state, req).await.unwrap();
        assert_eq!(resp["result"]["isError"], true);
    }

    #[test]
    fn newline_framing_is_single_json_line() {
        let resp = json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}});
        let bytes = encode_response(&resp, ResponseFraming::Newline).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            !text.contains("Content-Length"),
            "newline clients must not see Content-Length headers"
        );
        assert!(text.ends_with('\n'));
        let line = text.trim_end_matches('\n');
        let parsed: Value = serde_json::from_str(line).expect("line must be valid JSON");
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"]["ok"], true);
    }

    #[test]
    fn content_length_framing_mirrors_legacy_clients() {
        let resp = json!({"jsonrpc":"2.0","id":2,"result":{}});
        let bytes = encode_response(&resp, ResponseFraming::ContentLength).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("Content-Length: "));
        assert!(text.contains("\r\n\r\n"));
        let body = text.split("\r\n\r\n").nth(1).unwrap();
        let parsed: Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["id"], 2);
    }
}
