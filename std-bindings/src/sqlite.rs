use osso_binding::{Bytes, Handle, Named, data, library};
use rusqlite::OpenFlags;
use rusqlite::types::{Value as SqlValue, ValueRef};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Another process can hold the lock of the file for a moment.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

struct Connection(Mutex<rusqlite::Connection>);

impl Named for Connection {
    const NAME: &'static str = "Connection";
}

data! {
    pub enum Value { Null, Int(i64), Float(f64), Text(String), Blob(Bytes) }

    pub struct Rows { columns: Vec<String>, rows: Vec<Vec<Value>> }
}

impl From<Value> for SqlValue {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => SqlValue::Null,
            Value::Int(number) => SqlValue::Integer(number),
            Value::Float(number) => SqlValue::Real(number),
            Value::Text(text) => SqlValue::Text(text),
            Value::Blob(Bytes(bytes)) => SqlValue::Blob(bytes),
        }
    }
}

fn bind(params: Vec<Value>) -> Result<impl rusqlite::Params, String> {
    if params.iter().any(|value| matches!(value, Value::Float(number) if number.is_nan())) {
        // SQLite would store NULL without a message.
        return Err(
            "SQLite cannot hold NaN; use an `Option` with `None` for a missing number".into()
        );
    }
    Ok(rusqlite::params_from_iter(params.into_iter().map(SqlValue::from)))
}

fn text(error: rusqlite::Error) -> String {
    error.to_string()
}

impl TryFrom<ValueRef<'_>> for Value {
    type Error = String;

    fn try_from(value: ValueRef) -> Result<Self, String> {
        Ok(match value {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(number) => Value::Int(number),
            ValueRef::Real(number) => Value::Float(number),
            ValueRef::Text(text) => {
                let text = std::str::from_utf8(text);
                Value::Text(text.map_err(|_| "the text in a column is not UTF-8")?.into())
            }
            ValueRef::Blob(bytes) => Value::Blob(Bytes(bytes.into())),
        })
    }
}

fn open(path: String, write: bool, create: bool) -> rusqlite::Result<Handle<Connection>> {
    let mut flags = OpenFlags::empty();
    flags.set(OpenFlags::SQLITE_OPEN_READ_ONLY, !write);
    flags.set(OpenFlags::SQLITE_OPEN_READ_WRITE, write);
    flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
    let connection = rusqlite::Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    Ok(Handle::new(Connection(Mutex::new(connection))))
}

fn lock(connection: &Connection) -> MutexGuard<'_, rusqlite::Connection> {
    // A panic in another call leaves the connection itself in a good state.
    connection.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn execute(connection: Handle<Connection>, sql: String, params: Vec<Value>) -> Result<i64, String> {
    let connection = lock(&connection);
    let before = connection.total_changes();
    let mut statement = connection.prepare_cached(&sql).map_err(text)?;
    let changed = statement.execute(bind(params)?).map_err(text)?;
    // After a statement that changes no rows, such as `CREATE TABLE`, SQLite gives the number of the
    // statement before it.
    Ok(if connection.total_changes() == before { 0 } else { changed as i64 })
}

fn execute_all(connection: Handle<Connection>, sql: String) -> rusqlite::Result<()> {
    lock(&connection).execute_batch(&sql)
}

fn select(connection: Handle<Connection>, sql: String, params: Vec<Value>) -> Result<Rows, String> {
    let connection = lock(&connection);
    let mut statement = connection.prepare_cached(&sql).map_err(text)?;
    let columns: Vec<String> = statement.column_names().map(str::to_string).collect();
    let mut found = statement.query(bind(params)?).map_err(text)?;
    let mut rows = Vec::new();
    while let Some(row) = found.next().map_err(text)? {
        let cell = |index: usize| Value::try_from(row.get_ref(index).map_err(text)?);
        rows.push((0..columns.len()).map(cell).collect::<Result<Vec<Value>, String>>()?);
    }
    Ok(Rows { columns, rows })
}

fn last_id(connection: Handle<Connection>) -> Result<i64, String> {
    Ok(lock(&connection).last_insert_rowid())
}

library! {
    module "std::sqlite";
    data Value;
    data Rows;
    "open_file" => open,
    "run" => execute,
    "run_script" => execute_all,
    "select" => select,
    "last_id" => last_id,
}
