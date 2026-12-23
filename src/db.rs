//! The project's database, as its `.env` describes it — `DATABASE_URL`
//! (SQLAlchemy, FastAPI, Django) or `DB_CONNECTION` / `DB_HOST` / … lines:
//! MySQL or MariaDB, PostgreSQL, or SQLite. The drivers are built in, so no client
//! program is needed. Everything that talks to the server runs on a
//! background thread.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, OnceLock};

use serde_json::{json, Value};

use crate::module::Module;
use crate::Waker;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    MySql,
    Postgres,
    Sqlite,
}

/// Where the database is, from `.env`.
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
    /// `mysql://root@127.0.0.1:3306/shop`, without the password.
    pub fn label(&self) -> String {
        match self.kind {
            Kind::Sqlite => format!("sqlite: {}", self.database),
            kind => {
                let scheme = if kind == Kind::MySql {
                    "mysql"
                } else {
                    "pgsql"
                };
                format!(
                    "{scheme}://{}@{}:{}/{}",
                    self.user, self.host, self.port, self.database
                )
            }
        }
    }
}

/// Reads `KEY=value` lines: `#` comments, `export `, quotes.
pub fn parse_env(text: &str) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..]
                .split(quote)
                .next()
                .unwrap_or_default()
                .to_string(),
            // An unquoted value ends at a ` #` comment.
            _ => value
                .split(" #")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string(),
        };
        vars.insert(key.trim().to_string(), value);
    }
    vars
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::MySql, Kind::Postgres, Kind::Sqlite];

    /// For the connection form.
    pub fn title(self) -> &'static str {
        match self {
            Kind::MySql => "MySQL / MariaDB",
            Kind::Postgres => "PostgreSQL",
            Kind::Sqlite => "SQLite",
        }
    }

    pub fn default_port(self) -> u16 {
        if self == Kind::Postgres {
            5432
        } else {
            3306
        }
    }

    /// The name in `.env` and in the saved settings.
    fn key(self) -> &'static str {
        match self {
            Kind::MySql => "mysql",
            Kind::Postgres => "pgsql",
            Kind::Sqlite => "sqlite",
        }
    }
}

/// Settings typed in the connection form win over `.env`. They are kept
/// in `.rust-ide/databases.ini`, which `.rust-ide/.gitignore` keeps out of
/// git (it holds the password).
pub fn saved_config(root: &Path) -> Option<DbConfig> {
    let text = crate::session::read_project_file(root, "databases", "databases")?;
    read_saved(&text, root)
}

fn read_saved(text: &str, root: &Path) -> Option<DbConfig> {
    let vars = parse_env(text);
    let mut env = HashMap::new();
    for (from, to) in [
        ("kind", "DB_CONNECTION"),
        ("host", "DB_HOST"),
        ("port", "DB_PORT"),
        ("database", "DB_DATABASE"),
        ("user", "DB_USERNAME"),
        ("password", "DB_PASSWORD"),
    ] {
        if let Some(value) = vars.get(from) {
            env.insert(to.to_string(), value.clone());
        }
    }
    config_from(&env, root).ok()
}

/// Keeps `config` as the project's connection (see [`saved_config`]).
pub fn save_config(root: &Path, config: &DbConfig) -> Result<(), String> {
    let path = crate::session::writable_project_file(root, "databases")?;
    std::fs::write(&path, saved_text(root, config))
        .map_err(|err| format!("{}: {err}", path.display()))
}

fn saved_text(root: &Path, config: &DbConfig) -> String {
    // Quoted, so `#` and spaces in a password survive [`parse_env`]; a
    // value with `"` in it takes the other quotes.
    let quote = |value: &str| {
        if value.contains('"') {
            format!("'{value}'")
        } else {
            format!("\"{value}\"")
        }
    };
    format!(
        "# Rust-IDE: подключение к БД проекта {}\nkind = {}\nhost = {}\nport = {}\ndatabase = {}\nuser = {}\npassword = {}\n",
        root.display(),
        config.kind.key(),
        quote(&config.host),
        config.port,
        quote(&config.database),
        quote(&config.user),
        quote(&config.password),
    )
}

/// Forgets the typed settings: `.env` is read again.
pub fn forget_config(root: &Path) {
    crate::session::remove_project_file(root, "databases", "databases");
}

/// Connects and asks the server's version: «MySQL / MariaDB 10.11.6 • 3 мс».
pub fn test_connection(config: &DbConfig) -> Result<String, String> {
    let answer = driver_request(&json!({"cmd": "version", "config": config_json(config)}))?;
    Ok(format!(
        "{} {} • {} мс",
        config.kind.title(),
        text(&answer["version"]),
        answer["millis"].as_u64().unwrap_or(0)
    ))
}

/// The database of the project in `root`, from its `.env`. `Err` says
/// why there is none.
pub fn config_for(root: &Path) -> Result<DbConfig, String> {
    let text = std::fs::read_to_string(root.join(".env"))
        .map_err(|_| "Нет файла .env в корне проекта.".to_string())?;
    config_from(&parse_env(&text), root)
}

pub fn config_from(vars: &HashMap<String, String>, root: &Path) -> Result<DbConfig, String> {
    let get = |key: &str| vars.get(key).cloned().unwrap_or_default();
    if let Some(url) = ["DATABASE_URL", "DB_URL"]
        .iter()
        .map(|key| get(key))
        .find(|url| !url.trim().is_empty())
    {
        return config_from_url(url.trim(), root);
    }
    let kind = match get("DB_CONNECTION").to_lowercase().as_str() {
        "mysql" | "mariadb" => Kind::MySql,
        "pgsql" | "postgres" | "postgresql" => Kind::Postgres,
        "sqlite" => Kind::Sqlite,
        "" => return Err("В .env нет DATABASE_URL и DB_CONNECTION.".to_string()),
        other => {
            return Err(format!(
                "DB_CONNECTION={other}: поддерживаются mysql, mariadb, pgsql, sqlite."
            ))
        }
    };
    let database = match (kind, get("DB_DATABASE")) {
        (Kind::Sqlite, name) if name.is_empty() => {
            return Err("В .env не указан файл SQLite (DB_DATABASE).".to_string())
        }
        (Kind::Sqlite, name) if Path::new(&name).is_relative() => {
            root.join(name).to_string_lossy().into_owned()
        }
        (_, name) => name,
    };
    let default_port = if kind == Kind::Postgres { 5432 } else { 3306 };
    Ok(DbConfig {
        kind,
        host: Some(get("DB_HOST"))
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| "127.0.0.1".into()),
        port: get("DB_PORT").parse().unwrap_or(default_port),
        database,
        user: get("DB_USERNAME"),
        password: get("DB_PASSWORD"),
    })
}

/// `postgresql+psycopg://app:p%40ss@db:5433/shop?sslmode=require`,
/// `mysql+pymysql://root@localhost/shop`, `sqlite:///data/app.db` (relative
/// to the project) or `sqlite:////var/app.db` (absolute).
pub fn config_from_url(url: &str, root: &Path) -> Result<DbConfig, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("DATABASE_URL не похож на адрес базы: {url}"))?;
    let base = scheme.split('+').next().unwrap_or(scheme).to_lowercase();
    let kind = match base.as_str() {
        "mysql" | "mariadb" => Kind::MySql,
        "postgres" | "postgresql" | "pgsql" => Kind::Postgres,
        "sqlite" | "sqlite3" => Kind::Sqlite,
        other => {
            return Err(format!(
                "DATABASE_URL: {other} не поддерживается (есть postgresql, mysql, sqlite)."
            ))
        }
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    if kind == Kind::Sqlite {
        // One slash ends the empty host; what follows is the file.
        let file = rest.strip_prefix('/').unwrap_or(rest);
        if file.is_empty() || file == ":memory:" {
            return Err("DATABASE_URL: SQLite в памяти не открыть из IDE.".to_string());
        }
        let file = percent_decode(file);
        let path = Path::new(&file);
        let database = if path.is_relative() {
            root.join(path).to_string_lossy().into_owned()
        } else {
            file.clone()
        };
        return Ok(DbConfig {
            kind,
            host: String::new(),
            port: 0,
            database,
            user: String::new(),
            password: String::new(),
        });
    }
    let (authority, database) = rest.split_once('/').unwrap_or((rest, ""));
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (userinfo, hostport),
        None => ("", authority),
    };
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    let default_port = if kind == Kind::Postgres { 5432 } else { 3306 };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (host, port.parse().unwrap_or(default_port))
        }
        _ => (hostport, default_port),
    };
    Ok(DbConfig {
        kind,
        host: if host.is_empty() {
            "127.0.0.1".into()
        } else {
            host.into()
        },
        port,
        database: percent_decode(database),
        user: percent_decode(user),
        password: percent_decode(password),
    })
}

/// `p%40ss` → `p@ss`. Broken escapes stay as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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
    let answer = driver_request(&json!({"cmd": "schema", "config": config_json(config)}))?;
    Ok(answer
        .as_array()
        .into_iter()
        .flatten()
        .map(|table| Table {
            name: text(&table["name"]),
            columns: table["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|column| Column {
                    name: text(&column["name"]),
                    kind: text(&column["kind"]),
                    nullable: column["nullable"].as_bool().unwrap_or(true),
                    primary: column["primary"].as_bool().unwrap_or(false),
                })
                .collect(),
        })
        .collect())
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// The drivers live in `modules/db`, loaded at the first use of a database.
/// The module keeps no state, so the threads below share one copy.
fn driver() -> Result<&'static Module, String> {
    static DRIVER: OnceLock<Result<Module, String>> = OnceLock::new();
    DRIVER
        .get_or_init(|| Module::start("db", &Value::Null, Arc::new(|| {})))
        .as_ref()
        .map_err(Clone::clone)
}

/// Asks the driver module; its `{"ok": …}` or `{"error": …}` as a result.
fn driver_request(request: &Value) -> Result<Value, String> {
    let mut answer = driver()?.request(request);
    match answer.get_mut("ok") {
        Some(ok) => Ok(ok.take()),
        None => Err(answer["error"]
            .as_str()
            .unwrap_or("Модуль БД не ответил.")
            .to_string()),
    }
}

/// The settings as the driver module reads them.
fn config_json(config: &DbConfig) -> Value {
    json!({
        "kind": config.kind.key(),
        "host": config.host,
        "port": config.port,
        "database": config.database,
        "user": config.user,
        "password": config.password,
    })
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

/// A table or column name, quoted for the database.
pub fn quote(kind: Kind, name: &str) -> String {
    match kind {
        Kind::MySql => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A value as an SQL literal: `NULL`, or text in single quotes. The
/// database turns '42' into a number where the column wants one.
pub fn literal(kind: Kind, value: Option<&str>) -> String {
    let Some(value) = value else {
        return "NULL".to_string();
    };
    let mut quoted = value.replace('\'', "''");
    if kind == Kind::MySql {
        // MySQL also reads backslash escapes inside quotes.
        quoted = quoted.replace('\\', "\\\\");
    }
    format!("'{quoted}'")
}

/// `BEGIN` in each database's words.
pub fn begin(kind: Kind) -> &'static str {
    match kind {
        Kind::MySql => "START TRANSACTION",
        _ => "BEGIN",
    }
}

/// `SELECT * FROM table LIMIT 100`, the name quoted for the database.
pub fn select_all(kind: Kind, table: &str) -> String {
    format!("SELECT * FROM {} LIMIT 100", quote(kind, table))
}

/// One page of a table: `filter` is a WHERE condition as typed (may be
/// empty), `order` a column and «descending».
pub fn page_sql(
    kind: Kind,
    table: &str,
    filter: &str,
    order: Option<(&str, bool)>,
    limit: usize,
    offset: usize,
) -> String {
    let mut sql = format!("SELECT * FROM {}", quote(kind, table));
    let filter = filter.trim().trim_end_matches(';').trim();
    if !filter.is_empty() {
        sql.push_str(&format!(" WHERE {filter}"));
    }
    if let Some((column, descending)) = order {
        sql.push_str(&format!(
            " ORDER BY {} {}",
            quote(kind, column),
            if descending { "DESC" } else { "ASC" }
        ));
    }
    sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));
    sql
}

/// Runs `sql` on a new connection. Several statements run in order; the
/// last one with rows (or the last change) is the result.
pub fn run_query(config: &DbConfig, sql: &str) -> Result<QueryResult, String> {
    let answer =
        driver_request(&json!({"cmd": "query", "config": config_json(config), "sql": sql}))?;
    Ok(QueryResult {
        columns: answer["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect(),
        rows: answer["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                row.as_array()
                    .into_iter()
                    .flatten()
                    .map(|cell| cell.as_str().map(str::to_string))
                    .collect()
            })
            .collect(),
        truncated: answer["truncated"].as_bool().unwrap_or(false),
        affected: answer["affected"].as_u64(),
        millis: u128::from(answer["millis"].as_u64().unwrap_or(0)),
    })
}

/// Runs a query on a background thread; [`Self::poll`] takes the result.
#[derive(Default)]
pub struct QueryRunner {
    receiver: Option<Receiver<Result<QueryResult, String>>>,
    pub result: Option<Result<QueryResult, String>>,
}

impl QueryRunner {
    pub fn running(&self) -> bool {
        self.receiver.is_some()
    }

    pub fn run(&mut self, config: DbConfig, sql: String, wake: Waker) {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(run_query(&config, &sql));
            wake();
        });
        self.receiver = Some(receiver);
    }

    /// `true` when a result arrived.
    pub fn poll(&mut self) -> bool {
        let Some(result) = self.receiver.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.result = Some(result);
        self.receiver = None;
        true
    }
}

/// Loads the schema on a background thread; [`Self::poll`] takes it.
pub struct SchemaLoader {
    wake: Waker,
    receiver: Option<Receiver<Result<Vec<Table>, String>>>,
    /// The connection settings, or why there are none.
    pub config: Result<DbConfig, String>,
    /// `config` was typed in the form, not read from `.env`.
    pub manual: bool,
    /// The last loaded schema, or the error.
    pub schema: Option<Result<Vec<Table>, String>>,
}

impl SchemaLoader {
    pub fn new(root: &Path, wake: Waker) -> Self {
        let saved = saved_config(root);
        Self {
            wake,
            receiver: None,
            manual: saved.is_some(),
            config: saved.map_or_else(|| config_for(root), Ok),
            schema: None,
        }
    }

    pub fn loading(&self) -> bool {
        self.receiver.is_some()
    }

    /// Reads the settings (typed ones first, then `.env`) and loads the schema.
    pub fn refresh(&mut self, root: &Path) {
        let saved = saved_config(root);
        self.manual = saved.is_some();
        self.config = saved.map_or_else(|| config_for(root), Ok);
        let Ok(config) = self.config.clone() else {
            self.schema = None;
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let _ = sender.send(load_schema(&config));
            wake();
        });
        self.receiver = Some(receiver);
    }

    pub fn poll(&mut self) {
        if let Some(result) = self.receiver.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.schema = Some(result);
            self.receiver = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        config_from, config_from_url, page_sql, parse_env, read_saved, saved_text, DbConfig, Kind,
    };

    #[test]
    fn typed_settings_round_trip() {
        let root = Path::new("/work/shop");
        let config = DbConfig {
            kind: Kind::Postgres,
            host: "db.local".into(),
            port: 6543,
            database: "shop main".into(),
            user: "app".into(),
            password: "p#ss \"w\" 1".into(),
        };
        assert_eq!(read_saved(&saved_text(root, &config), root), Some(config));
        let sqlite = DbConfig {
            kind: Kind::Sqlite,
            host: "127.0.0.1".into(),
            port: 3306,
            database: "/work/shop/database/database.sqlite".into(),
            user: String::new(),
            password: String::new(),
        };
        assert_eq!(read_saved(&saved_text(root, &sqlite), root), Some(sqlite));
        assert_eq!(read_saved("# empty\n", root), None);
    }
    use std::path::Path;

    #[test]
    fn env_values_lose_quotes_and_comments() {
        let vars = parse_env(
            "# comment\nDB_CONNECTION=mysql\nDB_PASSWORD=\"p#ss word\"\nexport DB_HOST=db # local\nDB_PORT='3307'\n",
        );
        assert_eq!(vars["DB_CONNECTION"], "mysql");
        assert_eq!(vars["DB_PASSWORD"], "p#ss word");
        assert_eq!(vars["DB_HOST"], "db");
        assert_eq!(vars["DB_PORT"], "3307");
    }

    #[test]
    fn db_lines_become_a_config() {
        let root = Path::new("/project");
        let vars = parse_env("DB_CONNECTION=pgsql\nDB_DATABASE=shop\nDB_USERNAME=app\n");
        let config = config_from(&vars, root).unwrap();
        assert_eq!(config.kind, Kind::Postgres);
        assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 5432));
        assert_eq!(config.label(), "pgsql://app@127.0.0.1:5432/shop");
        let sqlite =
            config_from(&parse_env("DB_CONNECTION=sqlite\nDB_DATABASE=app.db"), root).unwrap();
        assert_eq!(Path::new(&sqlite.database), root.join("app.db"));
        assert!(config_from(&parse_env("DB_CONNECTION=sqlite"), root).is_err());
        assert!(config_from(&parse_env("DB_HOST=x"), root).is_err());
    }

    #[test]
    fn database_url_becomes_a_config() {
        let root = Path::new("/project");
        let vars = parse_env(
            "DATABASE_URL=postgresql+psycopg://app:p%40ss@db:5433/shop?sslmode=require\nDB_CONNECTION=mysql\n",
        );
        let config = config_from(&vars, root).unwrap();
        assert_eq!(config.kind, Kind::Postgres, "the URL wins over DB_ lines");
        assert_eq!(
            (config.host.as_str(), config.port, config.database.as_str()),
            ("db", 5433, "shop")
        );
        assert_eq!(
            (config.user.as_str(), config.password.as_str()),
            ("app", "p@ss")
        );
        let mysql = config_from_url("mysql+pymysql://root@localhost/blog", root).unwrap();
        assert_eq!(
            (mysql.kind, mysql.port, mysql.password.as_str()),
            (Kind::MySql, 3306, "")
        );
        let relative = config_from_url("sqlite:///data/app.db", root).unwrap();
        assert_eq!(Path::new(&relative.database), root.join("data/app.db"));
        let absolute = config_from_url("sqlite:////var/app.db", root).unwrap();
        assert_eq!(absolute.database, "/var/app.db");
        assert!(config_from_url("sqlite://", root).is_err());
        assert!(config_from_url("mongodb://x/y", root).is_err());
        assert_eq!(super::percent_decode("a%2Fb%zz%4"), "a/b%zz%4");
    }

    #[test]
    fn a_page_has_filter_order_and_offset() {
        assert_eq!(
            page_sql(Kind::MySql, "users", "", None, 201, 0),
            "SELECT * FROM `users` LIMIT 201 OFFSET 0"
        );
        assert_eq!(
            page_sql(
                Kind::Postgres,
                "users",
                " id > 5; ",
                Some(("created_at", true)),
                201,
                400
            ),
            "SELECT * FROM \"users\" WHERE id > 5 ORDER BY \"created_at\" DESC LIMIT 201 OFFSET 400"
        );
    }

    #[test]
    fn literals_are_quoted_for_each_database() {
        assert_eq!(super::literal(Kind::MySql, None), "NULL");
        assert_eq!(
            super::literal(Kind::Postgres, Some("O'Brien")),
            "'O''Brien'"
        );
        assert_eq!(super::literal(Kind::MySql, Some(r"a\'b")), r"'a\\''b'");
        assert_eq!(super::literal(Kind::Sqlite, Some(r"a\b")), r"'a\b'");
    }

    #[test]
    fn select_all_quotes_the_table() {
        assert_eq!(
            super::select_all(Kind::MySql, "a`b"),
            "SELECT * FROM `a``b` LIMIT 100"
        );
        assert_eq!(
            super::select_all(Kind::Postgres, "a\"b"),
            "SELECT * FROM \"a\"\"b\" LIMIT 100"
        );
    }
}
