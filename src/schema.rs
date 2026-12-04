use crate::surreal::SurrealHttp;
use anyhow::Result;

pub const SCHEMA_VERSION: &str = "uke-stage1-v1";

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

UPSERT meta:stage1 SET schema_version = 'uke-stage1-v1', updated_at = time::now();
"#;
    db.sql(sql).await?;
    Ok(())
}