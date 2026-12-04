use crate::surreal::SurrealHttp;
use anyhow::Result;

pub const SCHEMA_VERSION: &str = "uke-stage4-v2";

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
DEFINE INDEX IF NOT EXISTS archive_unique ON TABLE archive FIELDS corpus_id, archive_id UNIQUE;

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
DEFINE INDEX IF NOT EXISTS statement_candidate_span ON TABLE statement_candidate FIELDS run_id, corpus_id, archive_id, version_sha256, byte_start, byte_end UNIQUE;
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

UPSERT meta:stage1 SET schema_version = 'uke-stage1-v1', updated_at = time::now();
UPSERT meta:stage3 SET schema_version = 'uke-stage3-v1', updated_at = time::now();
UPSERT meta:stage4 SET schema_version = 'uke-stage4-v2', updated_at = time::now();
"#;
    db.sql(sql).await?;
    Ok(())
}