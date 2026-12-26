mod adapter_manifest;
mod aliases;
mod allowlist;
mod bm25;
mod candidates;
mod chapter;
mod config;
mod embed_client;
mod embed_index;
mod embed_math;
mod entities;
mod eval_offline;
mod evidence;
mod extract;
mod follow_up;
mod hash;
mod hybrid_search;
mod import_doc;
mod lexical_match;
mod lexical_preprocess;
mod manifest;
mod markdown_score;
mod mcp;
mod normalize;
mod paragraph;
mod quote;
mod rank;
mod rerank;
mod schema;
mod search;
mod statement_retrieval;
mod surreal;

#[cfg(test)]
mod mcp_e2e;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use config::Config;
use import_doc::ImportReport;
use quote::QuoteUri;
use serde_json::Value;
use std::sync::Arc;
use surreal::SurrealHttp;

#[derive(Parser)]
#[command(
    name = "uke",
    about = "UKE — corpus import, versioned quotes, lexical search"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Проверить доступность SurrealDB (/health).
    Health,
    /// Применить схему stage 1 (идемпотентно, без удаления данных).
    InitSchema {
        /// Разрешить несколько утверждений на один фрагмент в указанной базе.
        #[arg(long, requires = "database")]
        enable_atomic_candidates: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Импорт allowlist-8 из UKE_DATA_DIR (идемпотентно) или явный --manifest числовых id.
    Import {
        /// Файл манифеста: по одному числовому archive_id на строку (MD-only под UKE_DATA_DIR).
        #[arg(long)]
        manifest: Option<std::path::PathBuf>,
        /// Epoch 4.1: JSON соответствие external_id → archive_id и провенанс источника.
        #[arg(long)]
        adapter_manifest: Option<std::path::PathBuf>,
        /// Заполнить провенанс на doc_version из манифеста без повторного чтения markdown.
        #[arg(long)]
        adapter_backfill_provenance: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Создать durable quote URI с проверкой контекста по границам.
    QuoteCreate {
        #[arg(long)]
        corpus: String,
        #[arg(long)]
        archive: String,
        /// SHA256 версии; если не задан — берётся текущая версия архива.
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        byte_start: usize,
        #[arg(long)]
        byte_end: usize,
        /// Подстрока, которая должна встречаться в окне цитаты (валидация границ).
        #[arg(long)]
        context: String,
        #[arg(long, default_value = "64")]
        margin: usize,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Открыть цитату по URI, вернуть текст и проверить границы.
    QuoteOpen {
        uri: String,
        #[arg(long)]
        context: Option<String>,
        #[arg(long, default_value = "64")]
        margin: usize,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Показать последние записи import_run.
    RunLog {
        #[arg(long, default_value = "20")]
        limit: usize,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Сгенерировать .env с случайным паролем (если файла ещё нет).
    EnvInit {
        #[arg(long)]
        force: bool,
    },
    /// Дымовой тест на отдельной БД `smoke` (схема + импорт 99593 + quote).
    SmokeTest,
    /// Поиск по абзацам текущих версий: lexical (этап 2) / semantic / hybrid (этап 5).
    Search {
        /// Поисковый запрос (русский/арабский; алиасы из aliases.toml).
        query: String,
        #[arg(long, default_value = "5")]
        limit: usize,
        /// Group exact and near-identical paragraphs after ranking.
        #[arg(long)]
        collapse_reprints: bool,
        /// Disable cross-encoder reranking.
        #[arg(long = "no-rerank", action = clap::ArgAction::SetFalse)]
        rerank: bool,
        /// Reranking is already enabled by default (accepted for compatibility).
        #[arg(long = "rerank")]
        explicit_rerank: bool,
        /// Initial candidates to rescore before document expansion.
        #[arg(long, default_value_t = hybrid_search::DEFAULT_RERANK_POOL)]
        rerank_pool: usize,
        /// Фильтр archive_id (doc_current membership).
        #[arg(long, alias = "source")]
        archive: Option<String>,
        /// ar | ru | all — фильтр языка источника (по фактическому тексту абзаца).
        #[arg(long, visible_alias = "language", default_value = "all")]
        lang: String,
        /// lexical | semantic | hybrid
        #[arg(long, default_value = "hybrid")]
        mode: String,
        /// Машиночитаемый JSON на stdout.
        #[arg(long)]
        json: bool,
        /// Multi-hop: up to N supplemental queries proposed by an LLM (local first, capped cloud
        /// fallback; see python/uke_reader/next_query.py). 0 = single search.
        #[arg(long, default_value_t = 0)]
        follow_ups: usize,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 5: пакетная индексация BGE-M3 эмбеддингов (resume по fingerprint).
    Index {
        #[arg(long, alias = "source")]
        archive: Option<String>,
        /// Файл со списком archive_id (по одному в строке): индексировать только их.
        #[arg(long)]
        manifest: Option<std::path::PathBuf>,
        #[arg(long, default_value = "16")]
        batch_size: usize,
        #[arg(long)]
        run_id: Option<String>,
        /// Переиндексировать даже при совпадении text_sha256.
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Загрузить curated source_link из TOML.
    SourceLinksLoad {
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Список typed source links (cites/reprints/derives_from/independent_unknown).
    SourceLinksList {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Загрузить curated event_fact из TOML (даты как в источнике).
    EventsLoad {
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Список evidence-backed событий.
    EventsList {
        #[arg(long, alias = "source")]
        archive: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Открыть событие по id (quote + различение дат).
    EventsOpen {
        event_id: String,
        #[arg(long, default_value = "64")]
        margin: usize,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Сравнить перспективы по теме: независимые vs производные источники.
    Perspectives {
        topic: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 3: извлечение кандидатов-утверждений через LangExtract + local LLM.
    Extract {
        /// Профиль атомарного извлечения. Без флага используется исторический промпт.
        #[arg(long, value_parser = ["history", "law", "medicine"])]
        profile: Option<String>,
        /// Фильтр archive_id (по умолчанию все 8; числовой id — для расширения stage 7).
        #[arg(long, alias = "source")]
        archive: Option<String>,
        /// Манифест числовых archive_id (взаимоисключим с --archive / --all-current).
        #[arg(long)]
        manifest: Option<std::path::PathBuf>,
        /// Все документы из doc_current текущего UKE_CORPUS_ID (масштаб пилота).
        #[arg(long)]
        all_current: bool,
        /// Возобновить/продолжить конкретный run_id (идемпотентно по version+run).
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long, default_value = "")]
        database: String,
        /// Переопределение модели (по умолчанию UKE_LLM_MODEL / uke-extract).
        #[arg(long)]
        model: Option<String>,
        /// Переопределение OpenAI-compatible base URL.
        #[arg(long)]
        llm_url: Option<String>,
    },
    /// Список statement_candidate (этап 3).
    CandidatesList {
        #[arg(long, alias = "source")]
        archive: Option<String>,
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long, default_value = "candidate")]
        status: String,
        #[arg(long, default_value = "50")]
        limit: usize,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Прочитать один candidate по id.
    CandidatesRead {
        candidate_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 4: построить grounded-упоминания (speakers/aliases/gazetteer) по текущим версиям.
    MentionsBuild {
        #[arg(long, alias = "source")]
        archive: Option<String>,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Список entity_mention.
    MentionsList {
        #[arg(long, default_value = "all")]
        kind: String,
        #[arg(long, default_value = "all")]
        status: String,
        #[arg(long, alias = "source")]
        archive: Option<String>,
        #[arg(long, default_value = "50")]
        limit: usize,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Прочитать mention(ы) по id (batch через запятую).
    MentionsRead {
        /// Один id или несколько через запятую.
        mention_ids: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Открыть evidence mention (quote URI + исходное написание).
    MentionsOpen {
        mention_id: String,
        #[arg(long, default_value = "64")]
        margin: usize,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Кураторское grounded-упоминание по байтовым границам текущей версии.
    MentionsAdd {
        #[arg(long, alias = "source")]
        archive: String,
        #[arg(long)]
        byte_start: usize,
        #[arg(long)]
        byte_end: usize,
        #[arg(long, default_value = "person")]
        kind: String,
        #[arg(long)]
        entity: Option<String>,
        /// Пометить assignment как accepted.
        #[arg(long)]
        accept: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Список entity.
    EntitiesList {
        #[arg(long, default_value = "all")]
        kind: String,
        #[arg(long, default_value = "all")]
        status: String,
        #[arg(long, default_value = "50")]
        limit: usize,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Разрешение поверхности: сущности/упоминания и ambiguous при нескольких identity.
    EntitiesResolve {
        surface: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Ручная привязка mention → entity (без авто-merge по имени).
    EntitiesAssign {
        #[arg(long)]
        mention: String,
        #[arg(long)]
        entity: Option<String>,
        #[arg(long)]
        new: bool,
        #[arg(long)]
        accept: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Слить entity from → into (атомарно; обратимо через entities-undo-merge).
    EntitiesMerge {
        #[arg(long)]
        from: String,
        #[arg(long)]
        into: String,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Откатить merge по decision_id (отказ при конфликтующих правках после merge).
    EntitiesUndoMerge {
        #[arg(long)]
        decision: String,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Выделить mention в отдельную (или указанную) entity.
    EntitiesSplit {
        #[arg(long)]
        mention: String,
        #[arg(long)]
        entity: Option<String>,
        /// Создать новую entity (по умолчанию, если --entity не задан).
        #[arg(long)]
        new: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: MCP 2025-03-26 JSON-RPC server on stdio (for Pi/Codex).
    Mcp {
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: записать русское предложение главы с verified refs.
    ChapterWrite {
        #[arg(long)]
        chapter: String,
        #[arg(long, default_value = "")]
        title: String,
        #[arg(long)]
        ordinal: i64,
        #[arg(long)]
        text: String,
        #[arg(long, default_value = "source_backed")]
        kind: String,
        /// JSON array of {kind,id,role} refs.
        #[arg(long)]
        refs: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: прочитать/отрендерить главу со ссылками.
    ChapterRead {
        chapter: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: coverage supported|disputed|unanswered.
    CoverageSet {
        #[arg(long)]
        question: String,
        #[arg(long)]
        status: String,
        #[arg(long)]
        justification: String,
        #[arg(long, default_value = "none")]
        distinction: String,
        #[arg(long, default_value = "")]
        question_id: String,
        #[arg(long, default_value = "")]
        chapter: String,
        #[arg(long, default_value = "[]")]
        refs: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    CoverageList {
        #[arg(long, default_value = "")]
        chapter: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: auditable claim status edit.
    ClaimStatus {
        candidate_id: String,
        #[arg(long)]
        status: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long, default_value = "cli")]
        actor: String,
        /// Do not mark dependent draft sentences needs_review.
        #[arg(long)]
        no_mark_dependents: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 6: mark draft sentences dependent on an archive after source change.
    MarkSourceChanged {
        #[arg(long, alias = "source")]
        archive: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    ReviewQueue {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "")]
        database: String,
    },
    /// Этап 7: офлайн-оценка — вопросы и ожидаемые evidence вне индекса; top-K + quote URI + время.
    EvalRun {
        /// JSON/TOML с вопросами (expected.archive_ids / expected.quote_uris опциональны).
        #[arg(long)]
        questions: std::path::PathBuf,
        /// Куда записать revisitable JSON-отчёт.
        #[arg(long)]
        out: std::path::PathBuf,
        #[arg(long, default_value = "")]
        database: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::EnvInit { force } => cmd_env_init(force),
        Commands::Health => {
            let cfg = Config::load()?;
            cfg.ensure_credentials_present()?;
            let db = SurrealHttp::new(cfg)?;
            db.health().await?;
            println!("ok");
            Ok(())
        }
        Commands::InitSchema {
            database,
            enable_atomic_candidates,
        } => {
            anyhow::ensure!(
                !enable_atomic_candidates || !database.trim().is_empty(),
                "specify a database for the index migration"
            );
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg)?;
            schema::apply_schema(&db).await?;
            if enable_atomic_candidates {
                schema::enable_atomic_candidates(&db).await?;
            }
            println!("schema {} applied to ns/db", schema::SCHEMA_VERSION);
            Ok(())
        }
        Commands::Import {
            manifest,
            adapter_manifest,
            adapter_backfill_provenance,
            database,
        } => {
            let cfg = db_config(&database)?;
            import_doc::assert_data_dir_safe(&cfg)?;
            if adapter_backfill_provenance && adapter_manifest.is_none() {
                bail!("--adapter-backfill-provenance requires --adapter-manifest");
            }
            let db = SurrealHttp::new(cfg.clone())?;
            let ImportReport {
                run_id,
                imported,
                skipped,
                failed,
            } = if adapter_backfill_provenance {
                let adapter_path = adapter_manifest.as_ref().unwrap();
                let index = adapter_manifest::AdapterIndex::load(adapter_path)?;
                if index.corpus_id != cfg.corpus_id {
                    bail!(
                        "adapter manifest corpus_id {:?} != configured {:?}",
                        index.corpus_id,
                        cfg.corpus_id
                    );
                }
                let n = import_doc::backfill_adapter_provenance(&db, &cfg, &index).await?;
                ImportReport {
                    run_id: uuid::Uuid::new_v4().to_string(),
                    imported: 0,
                    skipped: n,
                    failed: 0,
                }
            } else if let Some(path) = manifest {
                import_doc::import_manifest(&db, &cfg, &path, adapter_manifest.as_deref()).await?
            } else {
                import_doc::import_corpus(&db, &cfg).await?
            };
            println!("run_id={run_id} imported={imported} skipped={skipped} failed={failed}");
            if failed > 0 {
                bail!("import had failures");
            }
            Ok(())
        }
        Commands::QuoteCreate {
            corpus,
            archive,
            version,
            byte_start,
            byte_end,
            context,
            margin,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let version_sha = match version {
                Some(v) => v,
                None => import_doc::resolve_current_version(&db, &corpus, &archive).await?,
            };
            let (raw, byte_len) =
                import_doc::fetch_version_raw(&db, &corpus, &archive, &version_sha).await?;
            let uri = QuoteUri {
                corpus_id: corpus.clone(),
                archive_id: archive.clone(),
                version_sha256: version_sha.clone(),
                byte_start,
                byte_end,
            };
            uri.validate_against_version(byte_len, &version_sha)?;
            paragraph::validate_utf8_quote_range(&raw, byte_start, byte_end)?;
            uri.validate_context(&raw, &context, margin)?;
            let text = paragraph::slice_utf8(&raw, byte_start, byte_end)?;
            let spans = paragraph::paragraph_spans(&raw);
            let para_text = paragraph::containing_paragraph(&spans, byte_start, byte_end)
                .map(|p| paragraph::slice_utf8(&raw, p.byte_start, p.byte_end))
                .transpose()?
                .unwrap_or_default();
            let uri_s = uri.to_string();
            let quote_rid = format!("quote:`{}`", uri.record_key());
            db.sql_var(
                &format!(
                    "UPSERT {quote_rid} SET quote_uri = $quote_uri, corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, byte_start = $byte_start, byte_end = $byte_end, context_hint = <string> encoding::base64::decode($context_hint), created_at = time::now();"
                ),
                serde_json::json!({
                    "quote_uri": uri_s,
                    "corpus_id": corpus,
                    "archive_id": archive,
                    "version_sha256": version_sha,
                    "byte_start": byte_start,
                    "byte_end": byte_end,
                    "context_hint": crate::surreal::text_var(&context),
                }),
            )
            .await?;
            println!("{uri_s}");
            println!("---");
            println!("{text}");
            if !para_text.is_empty() {
                println!("---");
                println!("paragraph:\n{para_text}");
            }
            Ok(())
        }
        Commands::QuoteOpen {
            uri,
            context,
            margin,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg)?;
            if json {
                let payload =
                    chapter::open_quote_payload(&db, &uri, context.as_deref(), margin).await?;
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            let parsed = QuoteUri::parse_in_corpus(&uri, &db.config().corpus_id)?;
            let (raw, byte_len) = import_doc::fetch_version_raw(
                &db,
                &parsed.corpus_id,
                &parsed.archive_id,
                &parsed.version_sha256,
            )
            .await?;
            parsed.validate_against_version(byte_len, &parsed.version_sha256)?;
            paragraph::validate_utf8_quote_range(&raw, parsed.byte_start, parsed.byte_end)?;
            if let Some(ctx) = &context {
                parsed.validate_context(&raw, ctx, margin)?;
            }
            let text = paragraph::slice_utf8(&raw, parsed.byte_start, parsed.byte_end)?;
            let spans = paragraph::paragraph_spans(&raw);
            let para_text =
                paragraph::containing_paragraph(&spans, parsed.byte_start, parsed.byte_end)
                    .map(|p| paragraph::slice_utf8(&raw, p.byte_start, p.byte_end))
                    .transpose()?
                    .unwrap_or_default();
            println!("{uri}");
            println!("---");
            println!("{text}");
            if !para_text.is_empty() {
                println!("---");
                println!("paragraph:\n{para_text}");
            }
            Ok(())
        }
        Commands::RunLog { limit, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let q = format!(
                "SELECT run_id, archive_id, status, version_sha256, message, started_at, finished_at FROM import_run WHERE corpus_id = $corpus_id ORDER BY started_at DESC LIMIT {limit};",
            );
            let rows = db
                .sql_var(&q, serde_json::json!({ "corpus_id": cfg.corpus_id }))
                .await?;
            print_json(&rows);
            Ok(())
        }
        Commands::SmokeTest => cmd_smoke_test().await,
        Commands::Search {
            query,
            collapse_reprints,
            rerank,
            explicit_rerank: _,
            rerank_pool,
            limit,
            archive,
            lang,
            mode,
            json,
            follow_ups,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let aliases =
                aliases::AliasIndex::load(&search::default_aliases_path()).context("aliases")?;
            let filters = search::SearchFilters {
                archive_id: archive,
                language: Some(lang),
            };
            let mode = hybrid_search::SearchMode::parse(&mode)?;
            let embed_client = if matches!(
                mode,
                hybrid_search::SearchMode::Semantic | hybrid_search::SearchMode::Hybrid
            ) {
                Some(embed_client::EmbedClient::new(
                    &cfg.embed_base_url,
                    &cfg.embed_model_id,
                    &cfg.embed_api_key,
                    cfg.embed_dims,
                )?)
            } else {
                None
            };
            if follow_ups > 0 {
                let searcher = follow_up::Searcher {
                    db: &db,
                    cfg: &cfg,
                    filters: &filters,
                    aliases: &aliases,
                    mode,
                    embed: embed_client.as_ref(),
                    rerank_pool: rerank.then_some(rerank_pool),
                    collapse: collapse_reprints,
                };
                let (resp, steps) = follow_up::search(&searcher, &query, limit, follow_ups).await?;
                if json {
                    let mut out = serde_json::to_value(&resp)?;
                    out["follow_ups"] = serde_json::json!(steps);
                    println!("{}", serde_json::to_string_pretty(&out)?);
                } else {
                    hybrid_search::emit(&resp, false);
                    for step in &steps {
                        println!("follow-up {step}");
                    }
                }
                return Ok(());
            }
            hybrid_search::search(
                &db,
                &cfg,
                &query,
                limit,
                &filters,
                &aliases,
                mode,
                embed_client.as_ref(),
                &cfg.embed_model_sha256,
                rerank.then_some(rerank_pool),
                collapse_reprints,
                json,
            )
            .await?;
            Ok(())
        }
        Commands::Index {
            archive,
            manifest,
            batch_size,
            run_id,
            force,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let client = embed_client::EmbedClient::new(
                &cfg.embed_base_url,
                &cfg.embed_model_id,
                &cfg.embed_api_key,
                cfg.embed_dims,
            )?;
            let archives = match manifest {
                Some(path) => Some(
                    std::fs::read_to_string(&path)
                        .with_context(|| format!("read {}", path.display()))?
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !l.starts_with('#'))
                        .map(str::to_string)
                        .collect(),
                ),
                None => None,
            };
            let opts = embed_index::IndexOptions {
                archive_id: archive,
                archives,
                run_id,
                batch_size,
                force,
            };
            let report =
                embed_index::index_corpus(&db, &cfg, &client, &cfg.embed_model_sha256, &opts)
                    .await?;
            println!(
                "run_id={} model={} sha={} embedded={} skipped={} failed={}",
                report.run_id,
                report.model_id,
                &report.model_sha256[..16.min(report.model_sha256.len())],
                report.embedded,
                report.skipped,
                report.failed
            );
            if report.failed > 0 {
                bail!("index had failures");
            }
            Ok(())
        }
        Commands::SourceLinksLoad { path, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let p = if path.is_empty() {
                evidence::default_source_links_path()
            } else {
                std::path::PathBuf::from(path)
            };
            let n = evidence::load_source_links_file(&db, &cfg, &p).await?;
            println!("source_links_loaded={n} path={}", p.display());
            Ok(())
        }
        Commands::SourceLinksList { json, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            evidence::list_source_links(&db, &cfg, json).await?;
            Ok(())
        }
        Commands::EventsLoad { path, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let p = if path.is_empty() {
                evidence::default_events_path()
            } else {
                std::path::PathBuf::from(path)
            };
            let n = evidence::load_events_file(&db, &cfg, &p).await?;
            println!("events_loaded={n} path={}", p.display());
            Ok(())
        }
        Commands::EventsList {
            archive,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            evidence::list_events(&db, &cfg, archive.as_deref(), json).await?;
            Ok(())
        }
        Commands::EventsOpen {
            event_id,
            margin,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            evidence::open_event(&db, &cfg, &event_id, margin).await
        }
        Commands::Perspectives {
            topic,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            evidence::compare_perspectives(&db, &cfg, &topic, json).await?;
            Ok(())
        }
        Commands::Extract {
            profile,
            archive,
            manifest,
            all_current,
            run_id,
            database,
            model,
            llm_url,
        } => {
            let scope_flags = usize::from(archive.is_some())
                + usize::from(manifest.is_some())
                + usize::from(all_current);
            if scope_flags > 1 {
                bail!("extract: use only one of --archive, --manifest, --all-current");
            }
            let cfg = db_config(&database)?;
            let python = extract::default_python();
            extract::ensure_python_package(&python)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let archive_ids = if let Some(path) = manifest {
                Some(crate::manifest::load_manifest(&path)?)
            } else {
                None
            };
            let opts = extract::ExtractOptions {
                archive_id: archive,
                archive_ids,
                all_current,
                run_id,
                model_id: model.unwrap_or_else(|| cfg.llm_model_id.clone()),
                base_url: llm_url.unwrap_or_else(|| cfg.llm_base_url.clone()),
                api_key: cfg.llm_api_key.clone(),
                python,
                max_char_buffer: 2000,
                profile,
            };
            let report = extract::extract_corpus(&db, &cfg, &opts).await?;
            println!(
                "run_id={} processed={} skipped={} failed={} candidates={}",
                report.run_id, report.processed, report.skipped, report.failed, report.candidates
            );
            if report.failed > 0 {
                bail!("extract had failures");
            }
            Ok(())
        }
        Commands::CandidatesList {
            archive,
            run_id,
            status,
            limit,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            candidates::list_candidates(
                &db,
                &cfg,
                archive.as_deref(),
                run_id.as_deref(),
                &status,
                limit,
                json,
            )
            .await
        }
        Commands::CandidatesRead {
            candidate_id,
            json,
            database,
        } => {
            candidates::require_candidate_id(&candidate_id).await?;
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            candidates::read_candidate(&db, &cfg, &candidate_id, json).await
        }
        Commands::MentionsBuild { archive, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let aliases =
                aliases::AliasIndex::load(&search::default_aliases_path()).context("aliases")?;
            let gazetteer = entities::Gazetteer::load(&entities::default_gazetteer_path())
                .context("gazetteer")?;
            let report =
                entities::build_mentions(&db, &cfg, &aliases, &gazetteer, archive.as_deref())
                    .await?;
            println!(
                "archives={} mentions_upserted={} preserved={} entities_touched={}",
                report.archives,
                report.mentions_upserted,
                report.preserved_assignments,
                report.entities_upserted
            );
            Ok(())
        }
        Commands::MentionsList {
            kind,
            status,
            archive,
            limit,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            entities::list_mentions(
                &db,
                &cfg,
                Some(&kind),
                Some(&status),
                archive.as_deref(),
                limit,
                json,
            )
            .await
        }
        Commands::MentionsRead {
            mention_ids,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let ids: Vec<String> = mention_ids
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            entities::read_mentions(&db, &cfg, &ids, json).await
        }
        Commands::MentionsOpen {
            mention_id,
            margin,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            entities::open_mention(&db, &cfg, &mention_id, margin).await
        }
        Commands::MentionsAdd {
            archive,
            byte_start,
            byte_end,
            kind,
            entity,
            accept,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let mid = entities::add_curator_mention(
                &db,
                &cfg,
                &archive,
                byte_start,
                byte_end,
                &kind,
                entity.as_deref(),
                accept,
            )
            .await?;
            println!("{mid}");
            Ok(())
        }
        Commands::EntitiesList {
            kind,
            status,
            limit,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            entities::list_entities(&db, &cfg, Some(&kind), Some(&status), limit, json).await
        }
        Commands::EntitiesResolve {
            surface,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            entities::resolve_surface(&db, &cfg, &surface, json).await
        }
        Commands::EntitiesAssign {
            mention,
            entity,
            new,
            accept,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let eid = entities::assign_mention(&db, &cfg, &mention, entity.as_deref(), new, accept)
                .await?;
            println!("assigned {mention} -> {eid}");
            Ok(())
        }
        Commands::EntitiesMerge {
            from,
            into,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let _ = entities::merge_entities(&db, &cfg, &from, &into).await?;
            Ok(())
        }
        Commands::EntitiesUndoMerge { decision, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            entities::undo_merge(&db, &cfg, &decision).await
        }
        Commands::EntitiesSplit {
            mention,
            entity,
            new,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let use_new = new || entity.is_none();
            let eid =
                entities::split_mention(&db, &cfg, &mention, use_new, entity.as_deref()).await?;
            println!("split {mention} -> {eid}");
            Ok(())
        }
        Commands::Mcp { database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let aliases =
                aliases::AliasIndex::load(&search::default_aliases_path()).context("aliases")?;
            let state = mcp::McpState {
                db: Arc::new(db),
                cfg,
                aliases,
            };
            mcp::run_stdio(state).await
        }
        Commands::ChapterWrite {
            chapter,
            title,
            ordinal,
            text,
            kind,
            refs,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let refs_v: Value = serde_json::from_str(&refs).context("--refs must be JSON array")?;
            let parsed = chapter::parse_refs_arg(&refs_v)?;
            let title = if title.is_empty() {
                chapter.as_str()
            } else {
                title.as_str()
            };
            let out =
                chapter::upsert_sentence(&db, &cfg, &chapter, title, ordinal, &text, &kind, parsed)
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "sentence_id={}",
                    out.get("sentence_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                );
            }
            Ok(())
        }
        Commands::ChapterRead {
            chapter,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let rendered = chapter::render_chapter(&db, &cfg, &chapter).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rendered)?);
            } else {
                println!("# {}", rendered.title);
                for s in rendered.sentences {
                    let flag = if s.review_status == "needs_review" {
                        " [needs_review]"
                    } else {
                        ""
                    };
                    println!("{}. {}{}", s.ordinal, s.text_ru, flag);
                    for link in s.links {
                        println!("   - [{}] {} ({})", link.role, link.href, link.kind);
                    }
                }
            }
            Ok(())
        }
        Commands::CoverageSet {
            question,
            status,
            justification,
            distinction,
            question_id,
            chapter,
            refs,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let refs_v: Value = serde_json::from_str(&refs).context("--refs must be JSON array")?;
            let parsed = chapter::parse_refs_arg(&refs_v)?;
            let out = chapter::upsert_coverage(
                &db,
                &cfg,
                if question_id.is_empty() {
                    None
                } else {
                    Some(question_id.as_str())
                },
                if chapter.is_empty() {
                    None
                } else {
                    Some(chapter.as_str())
                },
                &question,
                &status,
                &justification,
                &distinction,
                parsed,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "question_id={} status={}",
                    out.get("question_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    out.get("status").and_then(|v| v.as_str()).unwrap_or("")
                );
            }
            Ok(())
        }
        Commands::CoverageList {
            chapter,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let items = chapter::list_coverage(
                &db,
                &cfg,
                if chapter.is_empty() {
                    None
                } else {
                    Some(chapter.as_str())
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if items.is_empty() {
                println!("(no coverage)");
            } else {
                for row in items {
                    println!(
                        "{}\t{}\t{}",
                        row.get("question_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?"),
                        row.get("status").and_then(|v| v.as_str()).unwrap_or("?"),
                        row.get("question_text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                    );
                }
            }
            Ok(())
        }
        Commands::ClaimStatus {
            candidate_id,
            status,
            note,
            actor,
            no_mark_dependents,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let out = chapter::set_claim_status(
                &db,
                &cfg,
                &candidate_id,
                &status,
                if note.is_empty() {
                    None
                } else {
                    Some(note.as_str())
                },
                &actor,
                !no_mark_dependents,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", serde_json::to_string(&out)?);
            }
            Ok(())
        }
        Commands::MarkSourceChanged {
            archive,
            json,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            schema::apply_schema(&db).await?;
            let out = chapter::mark_source_changed(&db, &cfg, &archive).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", serde_json::to_string(&out)?);
            }
            Ok(())
        }
        Commands::ReviewQueue { json, database } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let items = chapter::list_review_queue(&db, &cfg).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if items.is_empty() {
                println!("(empty)");
            } else {
                for row in items {
                    println!(
                        "{}\t{}\t{}",
                        row.get("sentence_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?"),
                        row.get("chapter_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?"),
                        row.get("text_ru").and_then(|v| v.as_str()).unwrap_or("")
                    );
                }
            }
            Ok(())
        }
        Commands::EvalRun {
            questions,
            out,
            database,
        } => {
            let cfg = db_config(&database)?;
            let db = SurrealHttp::new(cfg.clone())?;
            let aliases =
                aliases::AliasIndex::load(&search::default_aliases_path()).context("aliases")?;
            let set = eval_offline::load_eval_set(&questions)?;
            let report = eval_offline::run_eval(&db, &cfg, &set, &aliases).await?;
            eval_offline::write_report(&out, &report)?;
            println!(
                "run_id={} corpus={} questions={} mean_ms={:.1} out={}",
                report.run_id,
                report.corpus_id,
                report.summary.questions,
                report.summary.mean_elapsed_ms,
                out.display()
            );
            if let Some(r) = report.summary.archive_hit_rate {
                println!("archive_hit_rate={r:.3}");
            }
            if let Some(r) = report.summary.uri_hit_rate {
                println!("uri_hit_rate={r:.3}");
            }
            Ok(())
        }
    }
}

fn db_config(database: &str) -> Result<Config> {
    let cfg = Config::load()?;
    cfg.ensure_credentials_present()?;
    if database.is_empty() {
        Ok(cfg)
    } else {
        Ok(cfg.with_db(database))
    }
}

fn cmd_env_init(force: bool) -> Result<()> {
    let path = std::path::Path::new(".env");
    if path.exists() && !force {
        println!(".env already exists; use --force to overwrite");
        return Ok(());
    }
    let pass = generate_password(32);
    let content = format!(
        r#"SURREAL_USER=root
SURREAL_PASS={pass}

UKE_SURREAL_URL=http://127.0.0.1:28741
UKE_SURREAL_NS=uke
UKE_SURREAL_DB=pilot
UKE_SURREAL_USER=root
UKE_SURREAL_PASS={pass}
UKE_CORPUS_ID=sinjar-pilot-8

UKE_LLM_BASE_URL=http://127.0.0.1:28742/v1
UKE_LLM_MODEL=uke-extract
UKE_LLM_API_KEY=local

UKE_EMBED_BASE_URL=http://127.0.0.1:28743/v1
UKE_EMBED_MODEL=bge-m3
UKE_EMBED_MODEL_SHA256=daec91ffb5dd0c27411bd71f29932917c49cf529a641d0168496c3a501e3062c
UKE_EMBED_API_KEY=local
UKE_EMBED_DIMS=1024
"#
    );
    std::fs::write(path, content)?;
    println!("wrote .env with generated password");
    Ok(())
}

fn generate_password(len: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mut x = seed as u64;
    let alphabet = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            let idx = (x >> 33) as usize % alphabet.len();
            alphabet[idx] as char
        })
        .collect()
}

async fn cmd_smoke_test() -> Result<()> {
    let cfg = Config::load()?.with_db("smoke");
    cfg.ensure_credentials_present()?;
    let db = SurrealHttp::new(cfg.clone())?;
    db.health()
        .await
        .context("start surrealdb: docker compose up -d")?;
    schema::apply_schema(&db).await?;
    import_doc::assert_data_dir_safe(&cfg)?;
    let run = import_doc::import_corpus(&db, &cfg).await?;
    if run.failed > 0 {
        bail!("smoke import failed");
    }
    let corpus = &cfg.corpus_id;
    let archive = "99593";
    let ver = import_doc::resolve_current_version(&db, corpus, archive).await?;
    let (raw, _) = import_doc::fetch_version_raw(&db, corpus, archive, &ver).await?;
    let context = "خطة لبناء 100 منزل في سنجار";
    let needle = context.as_bytes();
    let idx = raw
        .windows(needle.len())
        .position(|w| w == needle)
        .context("Arabic anchor in 99593")?;
    let byte_start = idx;
    let byte_end = idx + needle.len();
    paragraph::validate_utf8_quote_range(&raw, byte_start, byte_end)?;
    let uri = QuoteUri {
        corpus_id: corpus.clone(),
        archive_id: archive.to_string(),
        version_sha256: ver,
        byte_start,
        byte_end,
    };
    uri.validate_context(&raw, context, 64)?;
    let selection = paragraph::slice_utf8(&raw, byte_start, byte_end)?;
    assert_eq!(selection, context);
    let aliases = aliases::AliasIndex::load(&search::default_aliases_path()).context("aliases")?;
    let gazetteer =
        entities::Gazetteer::load(&entities::default_gazetteer_path()).context("gazetteer")?;
    let ent = entities::build_mentions(&db, &cfg, &aliases, &gazetteer, Some(archive)).await?;
    println!(
        "smoke ok: imported={} skipped={} quote_bytes={} mentions={}",
        run.imported,
        run.skipped,
        uri.byte_end - uri.byte_start,
        ent.mentions_upserted + ent.preserved_assignments
    );
    Ok(())
}

fn print_json(rows: &[Value]) {
    println!("{}", serde_json::to_string_pretty(rows).unwrap_or_default());
}

#[test]
fn search_cli_defaults_and_overrides() {
    for (flags, expected_mode, enabled, pool) in [
        (vec![], "hybrid", true, 200),
        (vec!["--no-rerank"], "hybrid", false, 200),
        (
            vec!["--mode", "lexical", "--no-rerank"],
            "lexical",
            false,
            200,
        ),
        (
            vec!["--rerank", "--rerank-pool", "300"],
            "hybrid",
            true,
            300,
        ),
    ] {
        let cli = Cli::try_parse_from(["uke", "search", "query"].into_iter().chain(flags)).unwrap();
        let Commands::Search {
            mode,
            rerank,
            rerank_pool,
            ..
        } = cli.command
        else {
            panic!("expected search")
        };
        assert_eq!(
            (mode.as_str(), rerank, rerank_pool),
            (expected_mode, enabled, pool)
        );
    }
}
