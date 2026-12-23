//! Database drivers for the editor (MySQL/MariaDB, PostgreSQL, SQLite),
//! loaded on first use so the program stays small. The editor keeps the
//! settings and the panels; this module connects, reads the schema and
//! runs queries. Each request opens its own connection and keeps nothing,
//! so requests may come from several threads at once.
//!
//! Requests (`mod_request`), each with `"config"`:
//! `{"kind":"mysql|pgsql|sqlite","host","port","database","user","password"}`
//! - `{"cmd":"schema","config":…}` → `{"ok":[{"name","columns":[{"name","kind","nullable","primary"}]}]}`
//! - `{"cmd":"query","config":…,"sql":"…"}` → `{"ok":{"columns","rows","truncated","affected","millis"}}`
//! - `{"cmd":"version","config":…}` → `{"ok":{"version":"10.11.6-MariaDB","millis":3}}`
//!
//! A failure is `{"error":"…"}` with a message for the user.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use plugin_api::module::{WakeFn, ABI_VERSION};
use serde_json::{json, Value};

/// How long a connection may take before the panel says it failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    MySql,
    Postgres,
    Sqlite,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbConfig {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    /// Database name, or the file of an SQLite database.
    pub database: String,
    pub user: String,
    pub password: String,
}

impl DbConfig {
    fn from_json(value: &Value) -> Result<Self, String> {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
        let kind = match value["kind"].as_str().unwrap_or_default() {
            "mysql" => Kind::MySql,
            "pgsql" => Kind::Postgres,
            "sqlite" => Kind::Sqlite,
            other => return Err(format!("Неизвестный тип базы: {other}")),
        };
        Ok(Self {
            kind,
            host: text("host"),
            port: value["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .unwrap_or(0),
            database: text("database"),
            user: text("user"),
            password: text("password"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// As the database writes it: `bigint unsigned`, `varchar(255)`.
    pub kind: String,
    pub nullable: bool,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
}

/// Tables and their columns, ordered by name and by column position.
pub fn load_schema(config: &DbConfig) -> Result<Vec<Table>, String> {
    let rows = match config.kind {
        Kind::MySql => mysql_columns(config),
        Kind::Postgres => postgres_columns(config),
        Kind::Sqlite => sqlite_columns(config),
    }?;
    let mut tables: Vec<Table> = Vec::new();
    for (table, column) in rows {
        match tables.last_mut() {
            Some(last) if last.name == table => last.columns.push(column),
            _ => tables.push(Table {
                name: table,
                columns: vec![column],
            }),
        }
    }
    Ok(tables)
}

fn mysql_columns(config: &DbConfig) -> Result<Vec<(String, Column)>, String> {
    use mysql::prelude::Queryable;
    let mut conn = mysql_conn(config)?;
    let rows: Vec<(String, String, String, String, String)> = conn
        .query(
            "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY \
             FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() \
             ORDER BY TABLE_NAME, ORDINAL_POSITION",
        )
        .map_err(|err| mysql_error(config, err))?;
    Ok(rows
        .into_iter()
        .map(|(table, name, kind, nullable, key)| {
            (
                table,
                Column {
                    name,
                    kind,
                    nullable: nullable == "YES",
                    primary: key == "PRI",
                },
            )
        })
        .collect())
}

fn mysql_conn(config: &DbConfig) -> Result<mysql::Conn, String> {
    let opts = mysql::OptsBuilder::new()
        .ip_or_hostname(Some(config.host.clone()))
        .tcp_port(config.port)
        .user(Some(config.user.clone()))
        .pass(Some(config.password.clone()))
        .db_name(Some(config.database.clone()))
        .tcp_connect_timeout(Some(CONNECT_TIMEOUT));
    mysql::Conn::new(opts).map_err(|err| mysql_error(config, err))
}

/// The server's own message, or where the connection failed.
fn mysql_error(config: &DbConfig, err: mysql::Error) -> String {
    match err {
        mysql::Error::MySqlError(err) => format!("MySQL {}: {}", err.code, err.message),
        mysql::Error::DriverError(mysql::DriverError::CouldNotConnect(..)) => format!(
            "MySQL: нет связи с {}:{}. Сервер запущен?",
            config.host, config.port
        ),
        mysql::Error::IoError(err) => format!(
            "MySQL: нет связи с {}:{} ({err}). Сервер запущен?",
            config.host, config.port
        ),
        other => format!("MySQL: {other}"),
    }
}

fn postgres_client(config: &DbConfig) -> Result<postgres::Client, String> {
    let mut pg = postgres::Config::new();
    pg.host(&config.host)
        .port(config.port)
        .user(&config.user)
        .password(&config.password)
        .dbname(&config.database)
        .connect_timeout(CONNECT_TIMEOUT)
        // SSL when the server offers it, plain when it does not — as psql
        // and DBeaver connect by default.
        .ssl_mode(postgres::config::SslMode::Prefer);
    pg.connect(pg_tls())
        .map_err(|err| postgres_connect_error(config, &err))
}

/// rustls that encrypts but takes any certificate: `sslmode=prefer` and
/// `require` check none either (a local server's is self-signed).
fn pg_tls() -> tokio_postgres_rustls::MakeRustlsConnect {
    // ring, as the MySQL driver uses; aws-lc would need CMake and NASM to
    // build on Windows. Post-quantum key exchange does not matter here.
    #[allow(deprecated)]
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2 and 1.3")
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    tokio_postgres_rustls::MakeRustlsConnect::new(tls)
}

#[derive(Debug)]
struct AnyCertificate(std::sync::Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Why the connection failed, in words: the driver's own text is only
/// «error connecting to server», the cause is inside it.
fn postgres_connect_error(config: &DbConfig, err: &postgres::Error) -> String {
    let at = format!("{}:{}", config.host, config.port);
    if let Some(db) = err.as_db_error() {
        return match db.code().code() {
            "28P01" => format!(
                "PostgreSQL: неверный пароль для пользователя «{}».",
                config.user
            ),
            "3D000" => format!(
                "PostgreSQL: базы «{}» на сервере {at} нет.",
                config.database
            ),
            "28000" => format!(
                "PostgreSQL: сервер не пускает (pg_hba.conf): {}",
                db.message()
            ),
            code => format!("PostgreSQL: {} ({code})", db.message()),
        };
    }
    // The innermost cause: an I/O error, a TLS failure, a name lookup.
    let mut cause: &dyn std::error::Error = err;
    while let Some(next) = cause.source() {
        cause = next;
    }
    if let Some(io) = cause.downcast_ref::<std::io::Error>() {
        use std::io::ErrorKind;
        match io.kind() {
            ErrorKind::ConnectionRefused => {
                return format!(
                    "PostgreSQL: {at} отказал в подключении. Сервер запущен, порт верный?"
                )
            }
            ErrorKind::TimedOut => {
                return format!(
                    "PostgreSQL: {at} не ответил за {} с. Адрес верный, не мешает брандмауэр?",
                    CONNECT_TIMEOUT.as_secs()
                )
            }
            _ => {}
        }
    }
    let text = cause.to_string();
    let lower = text.to_lowercase();
    if lower.contains("lookup")
        || lower.contains("no such host")
        || lower.contains("not known")
        || lower.contains("resolve")
    {
        return format!(
            "PostgreSQL: хост «{}» не найден. Если это имя сервиса Docker (pgsql, db), укажите 127.0.0.1.",
            config.host
        );
    }
    if text == err.to_string() {
        format!("PostgreSQL: {text}")
    } else {
        format!("PostgreSQL: {err}: {text}")
    }
}

fn postgres_columns(config: &DbConfig) -> Result<Vec<(String, Column)>, String> {
    let mut client = postgres_client(config)?;
    let rows = client
        .query(
            "SELECT c.table_name::text, c.column_name::text, c.data_type::text, \
                    c.is_nullable::text, \
                    EXISTS (SELECT 1 FROM information_schema.table_constraints t \
                            JOIN information_schema.key_column_usage k \
                              ON k.constraint_name = t.constraint_name \
                             AND k.table_schema = t.table_schema \
                            WHERE t.constraint_type = 'PRIMARY KEY' \
                              AND t.table_schema = c.table_schema \
                              AND t.table_name = c.table_name \
                              AND k.column_name = c.column_name) \
             FROM information_schema.columns c \
             WHERE c.table_schema = current_schema() \
             ORDER BY c.table_name, c.ordinal_position",
            &[],
        )
        .map_err(|err| format!("PostgreSQL: {err}"))?;
    Ok(rows
        .iter()
        .map(|row| {
            let nullable: String = row.get(3);
            (
                row.get(0),
                Column {
                    name: row.get(1),
                    kind: row.get(2),
                    nullable: nullable == "YES",
                    primary: row.get(4),
                },
            )
        })
        .collect())
}

fn sqlite_columns(config: &DbConfig) -> Result<Vec<(String, Column)>, String> {
    let path = PathBuf::from(&config.database);
    if !path.is_file() {
        return Err(format!("Нет файла базы SQLite: {}", path.display()));
    }
    let conn = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| format!("SQLite: {err}"))?;
    let sqlite = |err: rusqlite::Error| format!("SQLite: {err}");
    let mut names = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(sqlite)?;
    let tables: Vec<String> = names
        .query_map([], |row| row.get(0))
        .map_err(sqlite)?
        .collect::<Result<_, _>>()
        .map_err(sqlite)?;
    let mut out = Vec::new();
    for table in tables {
        let mut info = conn
            .prepare(&format!(
                "PRAGMA table_info(\"{}\")",
                table.replace('"', "\"\"")
            ))
            .map_err(sqlite)?;
        let columns = info
            .query_map([], |row| {
                Ok(Column {
                    name: row.get(1)?,
                    kind: row.get::<_, String>(2)?.to_lowercase(),
                    nullable: row.get::<_, i64>(3)? == 0,
                    primary: row.get::<_, i64>(5)? > 0,
                })
            })
            .map_err(sqlite)?;
        for column in columns {
            out.push((table.clone(), column.map_err(sqlite)?));
        }
    }
    Ok(out)
}

/// Rows shown at most; the rest of a big result is not fetched.
pub const ROW_LIMIT: usize = 1000;

/// What a query returned: a table of text values (`None` is NULL), or
/// the number of rows a change touched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// More rows than [`ROW_LIMIT`] came back.
    pub truncated: bool,
    /// For INSERT, UPDATE, DELETE and the like.
    pub affected: Option<u64>,
    pub millis: u128,
}

/// Runs `sql` on a new connection. Several statements run in order; the
/// last one with rows (or the last change) is the result.
pub fn run_query(config: &DbConfig, sql: &str) -> Result<QueryResult, String> {
    let started = std::time::Instant::now();
    let mut result = match config.kind {
        Kind::MySql => mysql_query(config, sql),
        Kind::Postgres => postgres_query(config, sql),
        Kind::Sqlite => sqlite_query(config, sql),
    }?;
    result.millis = started.elapsed().as_millis();
    Ok(result)
}

/// Keeps `current` as the result unless it is a plain change and an
/// earlier statement already returned rows.
fn keep(last: &mut QueryResult, current: QueryResult) {
    if !current.columns.is_empty() || last.columns.is_empty() {
        *last = current;
    }
}

fn mysql_query(config: &DbConfig, sql: &str) -> Result<QueryResult, String> {
    use mysql::prelude::Queryable;
    let mut conn = mysql_conn(config)?;
    let mut sets = conn
        .query_iter(sql)
        .map_err(|err| mysql_error(config, err))?;
    let mut last = QueryResult::default();
    while let Some(set) = sets.iter() {
        let columns: Vec<String> = set
            .columns()
            .as_ref()
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect();
        let affected = set.affected_rows();
        let mut current = QueryResult {
            columns,
            ..QueryResult::default()
        };
        for row in set {
            let row = row.map_err(|err| mysql_error(config, err))?;
            if current.rows.len() == ROW_LIMIT {
                current.truncated = true;
                continue;
            }
            current
                .rows
                .push(row.unwrap().into_iter().map(mysql_text).collect());
        }
        if current.columns.is_empty() {
            current.affected = Some(affected);
        }
        keep(&mut last, current);
    }
    Ok(last)
}

fn mysql_text(value: mysql::Value) -> Option<String> {
    use mysql::Value;
    Some(match value {
        Value::NULL => return None,
        Value::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Value::Int(n) => n.to_string(),
        Value::UInt(n) => n.to_string(),
        Value::Float(n) => n.to_string(),
        Value::Double(n) => n.to_string(),
        Value::Date(y, mo, d, h, mi, s, us) => {
            let mut text = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}");
            if us > 0 {
                text.push_str(&format!(".{us:06}"));
            }
            text
        }
        Value::Time(negative, days, h, mi, s, _) => {
            let sign = if negative { "-" } else { "" };
            format!("{sign}{:02}:{mi:02}:{s:02}", days * 24 + u32::from(h))
        }
    })
}

fn postgres_query(config: &DbConfig, sql: &str) -> Result<QueryResult, String> {
    let mut client = postgres_client(config)?;
    let messages = client
        .simple_query(sql)
        .map_err(|err| format!("PostgreSQL: {}", postgres_message(&err)))?;
    let mut last = QueryResult::default();
    let mut current = QueryResult::default();
    for message in messages {
        match message {
            postgres::SimpleQueryMessage::RowDescription(columns) => {
                current.columns = columns.iter().map(|c| c.name().to_string()).collect();
            }
            postgres::SimpleQueryMessage::Row(row) => {
                if current.columns.is_empty() {
                    current.columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                }
                if current.rows.len() == ROW_LIMIT {
                    current.truncated = true;
                    continue;
                }
                current.rows.push(
                    (0..row.len())
                        .map(|index| row.get(index).map(str::to_string))
                        .collect(),
                );
            }
            postgres::SimpleQueryMessage::CommandComplete(count) => {
                let mut done = std::mem::take(&mut current);
                if done.columns.is_empty() {
                    done.affected = Some(count);
                }
                keep(&mut last, done);
            }
            _ => {}
        }
    }
    Ok(last)
}

/// The server's message without the driver's wording around it.
fn postgres_message(err: &postgres::Error) -> String {
    match err.as_db_error() {
        Some(db) => format!("{} ({})", db.message(), db.code().code()),
        None => err.to_string(),
    }
}

fn sqlite_query(config: &DbConfig, sql: &str) -> Result<QueryResult, String> {
    let sqlite = |err: rusqlite::Error| format!("SQLite: {err}");
    let conn = rusqlite::Connection::open(&config.database).map_err(sqlite)?;
    let mut last = QueryResult::default();
    let mut rest = sql.trim();
    while !rest.is_empty() {
        let (first, tail) = split_statement(rest);
        rest = tail;
        if first.trim().is_empty() {
            continue;
        }
        let mut statement = conn.prepare(first).map_err(sqlite)?;
        let columns: Vec<String> = statement.column_names().map(str::to_string).collect();
        let mut current = QueryResult {
            columns: columns.clone(),
            ..QueryResult::default()
        };
        if columns.is_empty() {
            statement.raw_execute().map_err(sqlite)?;
            current.affected = Some(conn.changes());
        } else {
            let mut rows = statement.raw_query();
            while let Some(row) = rows.next().map_err(sqlite)? {
                if current.rows.len() == ROW_LIMIT {
                    current.truncated = true;
                    break;
                }
                let values = (0..columns.len())
                    .map(|index| row.get_ref(index).map(sqlite_text))
                    .collect::<Result<_, _>>()
                    .map_err(sqlite)?;
                current.rows.push(values);
            }
        }
        keep(&mut last, current);
    }
    Ok(last)
}

/// The first statement of `sql` and what follows its `;`; semicolons in
/// quotes do not count.
fn split_statement(sql: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    for (at, ch) in sql.char_indices() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None if matches!(ch, '\'' | '"' | '`') => quote = Some(ch),
            None if ch == ';' => return (&sql[..at], sql[at + 1..].trim()),
            None => {}
        }
    }
    (sql, "")
}

fn sqlite_text(value: rusqlite::types::ValueRef<'_>) -> Option<String> {
    use rusqlite::types::ValueRef;
    Some(match value {
        ValueRef::Null => return None,
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(n) => n.to_string(),
        ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
        ValueRef::Blob(blob) => format!("<blob, {} байт>", blob.len()),
    })
}

/// The server's version, as text.
fn version(config: &DbConfig) -> Result<(String, u128), String> {
    let sql = match config.kind {
        Kind::MySql => "SELECT VERSION()",
        Kind::Postgres => "SHOW server_version",
        Kind::Sqlite => {
            // Opening a missing file would create an empty database.
            if !Path::new(&config.database).is_file() {
                return Err(format!("Файл базы не найден: {}", config.database));
            }
            "SELECT sqlite_version()"
        }
    };
    let result = run_query(config, sql)?;
    let version = result
        .rows
        .first()
        .and_then(|row| row.first().cloned().flatten())
        .unwrap_or_default();
    Ok((version, result.millis))
}

fn answer(request: &Value) -> Value {
    let config = match DbConfig::from_json(&request["config"]) {
        Ok(config) => config,
        Err(error) => return json!({"error": error}),
    };
    let result = match request["cmd"].as_str().unwrap_or_default() {
        "schema" => load_schema(&config).map(|tables| {
            Value::Array(
                tables
                    .iter()
                    .map(|table| {
                        json!({
                            "name": table.name,
                            "columns": table.columns.iter().map(|column| json!({
                                "name": column.name,
                                "kind": column.kind,
                                "nullable": column.nullable,
                                "primary": column.primary,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            )
        }),
        "query" => run_query(&config, request["sql"].as_str().unwrap_or_default()).map(|result| {
            json!({
                "columns": result.columns,
                "rows": result.rows,
                "truncated": result.truncated,
                "affected": result.affected,
                "millis": result.millis as u64,
            })
        }),
        "version" => version(&config)
            .map(|(version, millis)| json!({"version": version, "millis": millis as u64})),
        other => Err(format!("Неизвестный запрос к модулю БД: {other}")),
    };
    match result {
        Ok(ok) => json!({"ok": ok}),
        Err(error) => json!({"error": error}),
    }
}

// ---- C interface -----------------------------------------------------------

/// The module keeps nothing; the handle only has to be non-null.
struct Driver;

#[no_mangle]
pub extern "C" fn mod_abi_version() -> u32 {
    ABI_VERSION
}

/// # Safety
/// Pointers as in `plugin_api::module`; none of them is kept.
#[no_mangle]
pub unsafe extern "C" fn mod_start(
    _config: *const c_char,
    _wake: WakeFn,
    _data: *mut c_void,
    _error: *mut *mut c_char,
) -> *mut c_void {
    Box::into_raw(Box::new(Driver)).cast()
}

/// # Safety
/// No commands; nothing is read.
#[no_mangle]
pub unsafe extern "C" fn mod_command(_handle: *mut c_void, _json: *const c_char) {}

/// # Safety
/// `json` is NUL-terminated. Safe to call from several threads at once.
#[no_mangle]
pub unsafe extern "C" fn mod_request(handle: *mut c_void, json: *const c_char) -> *mut c_char {
    if handle.is_null() || json.is_null() {
        return std::ptr::null_mut();
    }
    let request =
        serde_json::from_slice::<Value>(CStr::from_ptr(json).to_bytes()).unwrap_or(Value::Null);
    CString::new(answer(&request).to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
/// The module has no events.
#[no_mangle]
pub unsafe extern "C" fn mod_poll(_handle: *mut c_void) -> *mut c_char {
    std::ptr::null_mut()
}

/// # Safety
/// `text` is null or came from this module.
#[no_mangle]
pub unsafe extern "C" fn mod_free(text: *mut c_char) {
    if !text.is_null() {
        drop(CString::from_raw(text));
    }
}

/// # Safety
/// `handle` comes from `mod_start` and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn mod_stop(handle: *mut c_void) {
    if !handle.is_null() {
        drop(Box::from_raw(handle as *mut Driver));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real servers, when `IDE_TEST_MYSQL` / `IDE_TEST_PGSQL` hold
    /// `host:port:database:user:password`.
    #[test]
    fn live_servers_when_configured() {
        for (var, kind) in [
            ("IDE_TEST_MYSQL", Kind::MySql),
            ("IDE_TEST_PGSQL", Kind::Postgres),
        ] {
            let Ok(spec) = std::env::var(var) else {
                continue;
            };
            let parts: Vec<&str> = spec.split(':').collect();
            let config = DbConfig {
                kind,
                host: parts[0].into(),
                port: parts[1].parse().unwrap(),
                database: parts[2].into(),
                user: parts[3].into(),
                password: parts[4].into(),
            };
            let tables = load_schema(&config).unwrap();
            assert!(!tables.is_empty(), "{var}");
            assert!(tables.iter().all(|table| !table.columns.is_empty()));
            assert!(tables
                .iter()
                .any(|table| table.columns.iter().any(|c| c.primary)));
            eprintln!(
                "{var}: {:?}",
                tables.iter().map(|t| &t.name).collect::<Vec<_>>()
            );
            let first = &tables[0].name;
            let quoted = if kind == Kind::MySql {
                format!("`{first}`")
            } else {
                format!("\"{first}\"")
            };
            let rows =
                super::run_query(&config, &format!("SELECT * FROM {quoted} LIMIT 100")).unwrap();
            assert!(!rows.columns.is_empty());
            let change = super::run_query(&config, "CREATE TEMPORARY TABLE t_ide (x int)").unwrap();
            assert!(change.columns.is_empty());
            let err = super::run_query(&config, "SELEKT 1").unwrap_err();
            eprintln!("{var} error: {err}");
        }
    }

    #[test]
    fn sqlite_schema_lists_tables_and_columns() {
        let file = std::env::temp_dir().join(format!("ide-db-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email VARCHAR(255) NOT NULL, name TEXT);
             CREATE TABLE posts (id INTEGER PRIMARY KEY, user_id INTEGER);",
        )
        .unwrap();
        drop(conn);
        let config = DbConfig {
            kind: Kind::Sqlite,
            host: String::new(),
            port: 0,
            database: file.to_string_lossy().into_owned(),
            user: String::new(),
            password: String::new(),
        };
        let tables = load_schema(&config).unwrap();
        let names: Vec<&str> = tables.iter().map(|table| table.name.as_str()).collect();
        assert_eq!(names, ["posts", "users"]);
        let users = &tables[1];
        assert_eq!(users.columns.len(), 3);
        assert!(users.columns[0].primary);
        assert_eq!(users.columns[1].kind, "varchar(255)");
        assert!(!users.columns[1].nullable);
        assert!(users.columns[2].nullable);
        let done = super::run_query(
            &config,
            "INSERT INTO users (email, name) VALUES ('a@b', 'A'), ('c@d', NULL); SELECT id, name FROM users",
        )
        .unwrap();
        assert_eq!(done.columns, ["id", "name"]);
        assert_eq!(
            done.rows,
            [
                vec![Some("1".into()), Some("A".into())],
                vec![Some("2".into()), None]
            ]
        );
        let changed = super::run_query(&config, "UPDATE users SET name = 'x'").unwrap();
        assert_eq!(changed.affected, Some(2));
        assert!(super::run_query(&config, "SELEKT").is_err());
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn requests_answer_in_json() {
        let missing = answer(
            &json!({"cmd": "version", "config": {"kind": "sqlite", "database": "/nowhere/x.sqlite"}}),
        );
        assert!(missing["error"].as_str().unwrap().contains("не найден"));
        let bad = answer(&json!({"cmd": "schema", "config": {"kind": "oracle"}}));
        assert!(bad["error"].as_str().unwrap().contains("oracle"));
        let file = std::env::temp_dir().join(format!("ide-db-json-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&file);
        rusqlite::Connection::open(&file).unwrap().execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t (v) VALUES ('a'), (NULL);").unwrap();
        let config = json!({"kind": "sqlite", "database": file.to_string_lossy()});
        let schema = answer(&json!({"cmd": "schema", "config": config}));
        assert_eq!(schema["ok"][0]["name"], "t");
        assert_eq!(schema["ok"][0]["columns"][0]["primary"], true);
        let rows = answer(
            &json!({"cmd": "query", "config": config, "sql": "SELECT v FROM t ORDER BY id"}),
        );
        assert_eq!(rows["ok"]["rows"], json!([["a"], [null]]));
        let version = answer(&json!({"cmd": "version", "config": config}));
        assert!(version["ok"]["version"].as_str().unwrap().starts_with('3'));
        let _ = std::fs::remove_file(&file);
    }

    /// SSL when the server asks for it, and a plain reason for each usual
    /// failure. Needs `IDE_TEST_PGSQL=host:port:db:user:password`.
    #[test]
    fn postgres_failures_say_why() {
        let Ok(spec) = std::env::var("IDE_TEST_PGSQL") else {
            return;
        };
        let parts: Vec<&str> = spec.split(':').collect();
        let config = |host: &str, port: u16, database: &str, password: &str| DbConfig {
            kind: Kind::Postgres,
            host: host.to_string(),
            port,
            database: database.to_string(),
            user: parts[3].to_string(),
            password: password.to_string(),
        };
        let port: u16 = parts[1].parse().unwrap();
        let good = config(parts[0], port, parts[2], parts[4]);
        postgres_client(&good).expect("connects, with SSL if the server wants it");
        let localhost = config("localhost", port, parts[2], parts[4]);
        postgres_client(&localhost).expect("localhost works too");
        let err = |config: DbConfig| postgres_client(&config).err().unwrap();
        let refused = err(config(parts[0], 1, parts[2], parts[4]));
        assert!(refused.contains("отказал"), "{refused}");
        let password = err(config(parts[0], port, parts[2], "wrong"));
        assert!(password.contains("неверный пароль"), "{password}");
        let database = err(config(parts[0], port, "nope", parts[4]));
        assert!(database.contains("базы «nope»"), "{database}");
        let host = err(config("pgsql", port, parts[2], parts[4]));
        assert!(host.contains("не найден"), "{host}");
    }
}
