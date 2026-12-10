use crate::surreal::SurrealHttp;
use anyhow::Result;

pub const SCHEMA_VERSION: &str = "uke-stage6-v3";

pub async fn apply_schema(db: &SurrealHttp) -> Result<()> {
    db.ensure_namespace_database().await?;
    let sql = r#"
DEFINE TABLE IF NOT EXISTS meta SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS schema_version ON meta TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON meta TYPE datetime VALUE time::now();

DEFINE TABLE IF NOT EXISTS corpus SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON corpus TYPE string;
DEFINE FIELD IF NOT EXISTS title ON corpus TYPE option<string>;
DEFINE FIELD IF NOT EXISTS created_at ON corpus TYPE datetime;
DEFINE INDEX IF NOT EXISTS corpus_id_unique ON TABLE corpus FIELDS corpus_id UNIQUE;

DEFINE TABLE IF NOT EXISTS archive SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON archive TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON archive TYPE string;
DEFINE FIELD IF NOT EXISTS basename ON archive TYPE string;
DEFINE FIELD IF NOT EXISTS profile ON archive TYPE option<string>;
DEFINE FIELD IF NOT EXISTS external_id ON archive TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source_record ON archive TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source_object_sha256 ON archive TYPE option<string>;
DEFINE FIELD IF NOT EXISTS imported_markdown_sha256 ON archive TYPE option<string>;
DEFINE FIELD IF NOT EXISTS original_locator_json ON archive TYPE option<string>;
DEFINE INDEX IF NOT EXISTS archive_unique ON TABLE archive FIELDS corpus_id, archive_id UNIQUE;
DEFINE INDEX IF NOT EXISTS archive_external ON TABLE archive FIELDS corpus_id, external_id;
DEFINE INDEX IF NOT EXISTS archive_external_unique ON TABLE archive FIELDS corpus_id, external_id UNIQUE;

DEFINE TABLE IF NOT EXISTS doc_version SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON doc_version TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON doc_version TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON doc_version TYPE string;
DEFINE FIELD IF NOT EXISTS byte_len ON doc_version TYPE int;
DEFINE FIELD IF NOT EXISTS raw_utf8 ON doc_version TYPE string;
DEFINE FIELD IF NOT EXISTS raw_b64 ON doc_version TYPE option<string>;
DEFINE FIELD OVERWRITE raw_b64 ON doc_version TYPE option<string>;
DEFINE FIELD IF NOT EXISTS reusable ON doc_version TYPE bool VALUE true;
DEFINE FIELD IF NOT EXISTS created_at ON doc_version TYPE datetime;
DEFINE FIELD IF NOT EXISTS profile ON doc_version TYPE option<string>;
DEFINE FIELD IF NOT EXISTS external_id ON doc_version TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source_record ON doc_version TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source_object_sha256 ON doc_version TYPE option<string>;
DEFINE FIELD IF NOT EXISTS original_locator_json ON doc_version TYPE option<string>;
DEFINE INDEX IF NOT EXISTS doc_version_unique ON TABLE doc_version FIELDS corpus_id, archive_id, version_sha256 UNIQUE;

DEFINE TABLE IF NOT EXISTS doc_current SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON doc_current TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON doc_current TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON doc_current TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON doc_current TYPE datetime;
DEFINE INDEX IF NOT EXISTS doc_current_unique ON TABLE doc_current FIELDS corpus_id, archive_id UNIQUE;

DEFINE TABLE IF NOT EXISTS paragraph SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON paragraph TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON paragraph TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON paragraph TYPE string;
DEFINE FIELD IF NOT EXISTS para_index ON paragraph TYPE int;
DEFINE FIELD IF NOT EXISTS byte_start ON paragraph TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON paragraph TYPE int;
DEFINE INDEX IF NOT EXISTS paragraph_unique ON TABLE paragraph FIELDS corpus_id, archive_id, version_sha256, para_index UNIQUE;
DEFINE INDEX IF NOT EXISTS paragraph_span ON TABLE paragraph FIELDS corpus_id, archive_id, version_sha256, byte_start, byte_end;

DEFINE TABLE IF NOT EXISTS import_run SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS run_id ON import_run TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON import_run TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON import_run TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON import_run TYPE option<string>;
DEFINE FIELD IF NOT EXISTS status ON import_run TYPE string;
DEFINE FIELD IF NOT EXISTS message ON import_run TYPE option<string>;
DEFINE FIELD IF NOT EXISTS started_at ON import_run TYPE datetime;
DEFINE FIELD IF NOT EXISTS finished_at ON import_run TYPE option<datetime>;
DEFINE INDEX IF NOT EXISTS import_run_id ON TABLE import_run FIELDS run_id, archive_id;

DEFINE TABLE IF NOT EXISTS quote SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS quote_uri ON quote TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON quote TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON quote TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON quote TYPE string;
DEFINE FIELD IF NOT EXISTS byte_start ON quote TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON quote TYPE int;
DEFINE FIELD IF NOT EXISTS context_hint ON quote TYPE option<string>;
DEFINE FIELD IF NOT EXISTS created_at ON quote TYPE datetime;
DEFINE INDEX IF NOT EXISTS quote_uri_unique ON TABLE quote FIELDS quote_uri UNIQUE;

DEFINE TABLE IF NOT EXISTS extraction_run SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS run_id ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS model_id ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS model_base_url ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS prompt_id ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS prompt_sha256 ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS status ON extraction_run TYPE string;
DEFINE FIELD IF NOT EXISTS message ON extraction_run TYPE option<string>;
DEFINE FIELD IF NOT EXISTS started_at ON extraction_run TYPE datetime;
DEFINE FIELD IF NOT EXISTS finished_at ON extraction_run TYPE option<datetime>;
DEFINE INDEX IF NOT EXISTS extraction_run_unique ON TABLE extraction_run FIELDS run_id UNIQUE;

DEFINE TABLE IF NOT EXISTS extraction_doc SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS run_id ON extraction_doc TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON extraction_doc TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON extraction_doc TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON extraction_doc TYPE string;
DEFINE FIELD IF NOT EXISTS status ON extraction_doc TYPE string;
DEFINE FIELD IF NOT EXISTS candidate_count ON extraction_doc TYPE int;
DEFINE FIELD IF NOT EXISTS rejected_count ON extraction_doc TYPE int;
DEFINE FIELD IF NOT EXISTS message ON extraction_doc TYPE option<string>;
DEFINE FIELD IF NOT EXISTS started_at ON extraction_doc TYPE datetime;
DEFINE FIELD IF NOT EXISTS finished_at ON extraction_doc TYPE option<datetime>;
DEFINE INDEX IF NOT EXISTS extraction_doc_unique ON TABLE extraction_doc FIELDS run_id, corpus_id, archive_id, version_sha256 UNIQUE;

DEFINE TABLE IF NOT EXISTS statement_candidate SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS candidate_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS run_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS byte_start ON statement_candidate TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON statement_candidate TYPE int;
DEFINE FIELD IF NOT EXISTS quote_uri ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS statement_ar ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS atomic_claim ON statement_candidate TYPE option<object>;
DEFINE FIELD IF NOT EXISTS atomic_claim.profile ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS atomic_claim.subject ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS atomic_claim.relation ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS atomic_claim.object ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS atomic_claim.scope ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS evidence_ar ON statement_candidate TYPE option<string>;
DEFINE FIELD IF NOT EXISTS speaker ON statement_candidate TYPE option<string>;
DEFINE FIELD IF NOT EXISTS polarity ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS modality ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS original_date ON statement_candidate TYPE option<string>;
DEFINE FIELD IF NOT EXISTS model_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS prompt_id ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS prompt_sha256 ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS status ON statement_candidate TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON statement_candidate TYPE datetime;
DEFINE INDEX IF NOT EXISTS statement_candidate_id_unique ON TABLE statement_candidate FIELDS candidate_id UNIQUE;
DEFINE INDEX IF NOT EXISTS statement_candidate_span_lookup ON TABLE statement_candidate FIELDS run_id, corpus_id, archive_id, version_sha256, byte_start, byte_end;
DEFINE INDEX IF NOT EXISTS statement_candidate_archive ON TABLE statement_candidate FIELDS corpus_id, archive_id, status;

DEFINE TABLE IF NOT EXISTS entity SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS entity_id ON entity TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON entity TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON entity TYPE string;
DEFINE FIELD IF NOT EXISTS label ON entity TYPE option<string>;
DEFINE FIELD IF NOT EXISTS status ON entity TYPE string;
DEFINE FIELD IF NOT EXISTS merged_into ON entity TYPE option<string>;
DEFINE FIELD IF NOT EXISTS alias_key ON entity TYPE option<string>;
DEFINE FIELD IF NOT EXISTS created_at ON entity TYPE datetime;
DEFINE FIELD IF NOT EXISTS updated_at ON entity TYPE datetime;
REMOVE INDEX IF EXISTS entity_id_unique ON TABLE entity;
DEFINE INDEX IF NOT EXISTS entity_corpus_id_unique ON TABLE entity FIELDS corpus_id, entity_id UNIQUE;
DEFINE INDEX IF NOT EXISTS entity_corpus_status ON TABLE entity FIELDS corpus_id, status;
DEFINE INDEX IF NOT EXISTS entity_alias_key ON TABLE entity FIELDS corpus_id, alias_key;

DEFINE TABLE IF NOT EXISTS entity_mention SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS mention_id ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS byte_start ON entity_mention TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON entity_mention TYPE int;
DEFINE FIELD IF NOT EXISTS quote_uri ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS surface ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS entity_id ON entity_mention TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS assignment_status ON entity_mention TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON entity_mention TYPE datetime;
DEFINE FIELD IF NOT EXISTS updated_at ON entity_mention TYPE datetime;
DEFINE INDEX IF NOT EXISTS entity_mention_id_unique ON TABLE entity_mention FIELDS mention_id UNIQUE;
DEFINE INDEX IF NOT EXISTS entity_mention_span ON TABLE entity_mention FIELDS corpus_id, archive_id, version_sha256, byte_start, byte_end, kind UNIQUE;
DEFINE INDEX IF NOT EXISTS entity_mention_entity ON TABLE entity_mention FIELDS corpus_id, entity_id;
DEFINE INDEX IF NOT EXISTS entity_mention_surface ON TABLE entity_mention FIELDS corpus_id, surface;

DEFINE TABLE IF NOT EXISTS entity_decision SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS decision_id ON entity_decision TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON entity_decision TYPE string;
DEFINE FIELD IF NOT EXISTS action ON entity_decision TYPE string;
DEFINE FIELD IF NOT EXISTS mention_id ON entity_decision TYPE option<string>;
DEFINE FIELD IF NOT EXISTS from_entity_id ON entity_decision TYPE option<string>;
DEFINE FIELD IF NOT EXISTS to_entity_id ON entity_decision TYPE option<string>;
DEFINE FIELD IF NOT EXISTS note ON entity_decision TYPE option<string>;
REMOVE FIELD IF EXISTS payload ON TABLE entity_decision;
DEFINE FIELD IF NOT EXISTS payload ON entity_decision TYPE option<string>;
DEFINE FIELD IF NOT EXISTS created_at ON entity_decision TYPE datetime;
DEFINE INDEX IF NOT EXISTS entity_decision_id_unique ON TABLE entity_decision FIELDS decision_id UNIQUE;
DEFINE INDEX IF NOT EXISTS entity_decision_corpus ON TABLE entity_decision FIELDS corpus_id, created_at;

DEFINE TABLE IF NOT EXISTS embedding_span SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS corpus_id ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS para_index ON embedding_span TYPE int;
DEFINE FIELD IF NOT EXISTS byte_start ON embedding_span TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON embedding_span TYPE int;
DEFINE FIELD IF NOT EXISTS language ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS model_id ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS model_sha256 ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS dims ON embedding_span TYPE int;
DEFINE FIELD IF NOT EXISTS text_sha256 ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS snippet ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS quote_uri ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS vector_b64 ON embedding_span TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON embedding_span TYPE datetime;
DEFINE INDEX IF NOT EXISTS embedding_span_key ON TABLE embedding_span FIELDS corpus_id, archive_id, version_sha256, byte_start, byte_end, model_id, model_sha256 UNIQUE;
DEFINE INDEX IF NOT EXISTS embedding_span_model ON TABLE embedding_span FIELDS corpus_id, model_id, model_sha256;

DEFINE TABLE IF NOT EXISTS embedding_run SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS run_id ON embedding_run TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON embedding_run TYPE string;
DEFINE FIELD IF NOT EXISTS model_id ON embedding_run TYPE string;
DEFINE FIELD IF NOT EXISTS model_sha256 ON embedding_run TYPE string;
DEFINE FIELD IF NOT EXISTS status ON embedding_run TYPE string;
DEFINE FIELD IF NOT EXISTS message ON embedding_run TYPE option<string>;
DEFINE FIELD IF NOT EXISTS started_at ON embedding_run TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS finished_at ON embedding_run TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS updated_at ON embedding_run TYPE datetime;
DEFINE INDEX IF NOT EXISTS embedding_run_unique ON TABLE embedding_run FIELDS run_id UNIQUE;

DEFINE TABLE IF NOT EXISTS source_link SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS link_id ON source_link TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON source_link TYPE string;
DEFINE FIELD IF NOT EXISTS from_archive_id ON source_link TYPE string;
DEFINE FIELD IF NOT EXISTS to_archive_id ON source_link TYPE string;
DEFINE FIELD IF NOT EXISTS relation ON source_link TYPE string;
DEFINE FIELD IF NOT EXISTS quote_uri ON source_link TYPE option<string>;
DEFINE FIELD IF NOT EXISTS note ON source_link TYPE option<string>;
DEFINE FIELD IF NOT EXISTS updated_at ON source_link TYPE datetime;
DEFINE INDEX IF NOT EXISTS source_link_corpus_id_unique ON TABLE source_link FIELDS corpus_id, link_id UNIQUE;
DEFINE INDEX IF NOT EXISTS source_link_corpus ON TABLE source_link FIELDS corpus_id, from_archive_id, to_archive_id;

DEFINE TABLE IF NOT EXISTS event_fact SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS event_id ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS label ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS event_time_as_written ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS article_date_as_written ON event_fact TYPE option<string>;
DEFINE FIELD IF NOT EXISTS action_status ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS archive_id ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS version_sha256 ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS byte_start ON event_fact TYPE int;
DEFINE FIELD IF NOT EXISTS byte_end ON event_fact TYPE int;
DEFINE FIELD IF NOT EXISTS quote_uri ON event_fact TYPE string;
DEFINE FIELD IF NOT EXISTS note ON event_fact TYPE option<string>;
DEFINE FIELD IF NOT EXISTS updated_at ON event_fact TYPE datetime;
DEFINE INDEX IF NOT EXISTS event_fact_corpus_id_unique ON TABLE event_fact FIELDS corpus_id, event_id UNIQUE;
DEFINE INDEX IF NOT EXISTS event_fact_corpus ON TABLE event_fact FIELDS corpus_id, archive_id;

DEFINE TABLE IF NOT EXISTS chapter SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS chapter_id ON chapter TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON chapter TYPE string;
DEFINE FIELD IF NOT EXISTS title ON chapter TYPE string;
DEFINE FIELD IF NOT EXISTS lang ON chapter TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON chapter TYPE datetime;
DEFINE FIELD IF NOT EXISTS updated_at ON chapter TYPE datetime;
DEFINE INDEX IF NOT EXISTS chapter_id_unique ON TABLE chapter FIELDS corpus_id, chapter_id UNIQUE;

DEFINE TABLE IF NOT EXISTS chapter_sentence SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS sentence_id ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS chapter_id ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS ordinal ON chapter_sentence TYPE int;
DEFINE FIELD IF NOT EXISTS text_ru ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS review_status ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS refs_json ON chapter_sentence TYPE string;
DEFINE FIELD IF NOT EXISTS superseded_by ON chapter_sentence TYPE option<string>;
DEFINE FIELD IF NOT EXISTS created_at ON chapter_sentence TYPE datetime;
DEFINE FIELD IF NOT EXISTS updated_at ON chapter_sentence TYPE datetime;
DEFINE INDEX IF NOT EXISTS chapter_sentence_id_unique ON TABLE chapter_sentence FIELDS corpus_id, sentence_id UNIQUE;
DEFINE INDEX IF NOT EXISTS chapter_sentence_chapter ON TABLE chapter_sentence FIELDS corpus_id, chapter_id, ordinal, review_status;
DEFINE INDEX IF NOT EXISTS chapter_sentence_review ON TABLE chapter_sentence FIELDS corpus_id, review_status;

DEFINE TABLE IF NOT EXISTS coverage_question SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS question_id ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS chapter_id ON coverage_question TYPE option<string>;
DEFINE FIELD IF NOT EXISTS question_text ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS status ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS justification ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS distinction ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS evidence_refs_json ON coverage_question TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON coverage_question TYPE datetime;
DEFINE INDEX IF NOT EXISTS coverage_question_id_unique ON TABLE coverage_question FIELDS corpus_id, question_id UNIQUE;

DEFINE TABLE IF NOT EXISTS claim_status_decision SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS decision_id ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS corpus_id ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS candidate_id ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS from_status ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS to_status ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS note ON claim_status_decision TYPE option<string>;
DEFINE FIELD IF NOT EXISTS actor ON claim_status_decision TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON claim_status_decision TYPE datetime;
DEFINE INDEX IF NOT EXISTS claim_status_decision_id_unique ON TABLE claim_status_decision FIELDS decision_id UNIQUE;
DEFINE INDEX IF NOT EXISTS claim_status_decision_candidate ON TABLE claim_status_decision FIELDS corpus_id, candidate_id, created_at;

UPSERT meta:stage1 SET schema_version = 'uke-stage1-v1', updated_at = time::now();
UPSERT meta:stage3 SET schema_version = 'uke-stage3-v1', updated_at = time::now();
UPSERT meta:stage4 SET schema_version = 'uke-stage4-v2', updated_at = time::now();
UPSERT meta:stage5 SET schema_version = 'uke-stage5-v1', updated_at = time::now();
UPSERT meta:stage6 SET schema_version = 'uke-stage6-v3', updated_at = time::now();
"#;
    db.sql(sql).await?;
    Ok(())
}
/// Explicitly enable multiple atomic candidates per span on an existing database.
/// The replacement lookup index is already present after apply_schema.
pub async fn enable_atomic_candidates(db: &SurrealHttp) -> Result<()> {
    db.sql("REMOVE INDEX IF EXISTS statement_candidate_span ON TABLE statement_candidate;")
        .await?;
    require_atomic_candidate_schema(db).await
}

pub async fn require_atomic_candidate_schema(db: &SurrealHttp) -> Result<()> {
    let rows = db.sql("INFO FOR TABLE statement_candidate;").await?;
    let indexes = rows.first().and_then(|row| row.get("indexes"));
    anyhow::ensure!(
        indexes.is_some_and(
            |indexes| indexes.get("statement_candidate_span_lookup").is_some()
                && indexes.get("statement_candidate_span").is_none()
        ),
        "atomic extraction requires init-schema --enable-atomic-candidates on this database"
    );
    Ok(())
}
