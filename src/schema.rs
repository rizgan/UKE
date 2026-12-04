use crate::surreal::SurrealHttp;
use anyhow::Result;

pub const SCHEMA_VERSION: &str = "uke-stage3-v1";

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

UPSERT meta:stage1 SET schema_version = 'uke-stage1-v1', updated_at = time::now();
UPSERT meta:stage3 SET schema_version = 'uke-stage3-v1', updated_at = time::now();
"#;
    db.sql(sql).await?;
    Ok(())
}