//! `std::sqlite`: between values of the program and values of a database.

use crate::code::panic;
use crate::native::{Native, native};
use crate::number;
use crate::operations::{show_quoted_value, type_info, type_named};
use crate::reflect::Shape;
use crate::value::{Data, TypeId, Value};

/// The variants of `std::sqlite::Value`, in the order of the declaration.
#[repr(u32)]
#[derive(Clone, Copy)]
enum Kind {
    Null,
    Int,
    Float,
    Text,
    Blob,
}

fn cell(value: &Value, cells: TypeId) -> Result<Value, String> {
    let (kind, value) = match value.type_id() {
        TypeId::BOOL => (Kind::Int, Value::int(value.is_true().into())),
        TypeId::OPTION => {
            return match value.fields() {
                [value] => cell(value, cells),
                _ => Ok(Value::tag(cells, Kind::Null as u32)),
            };
        }
        TypeId::INT => (Kind::Int, value.clone()),
        TypeId::RATIO => {
            let float = number::to_float(value);
            if float.is_infinite() {
                return Err("a `num` is too large for a database".into());
            }
            (Kind::Float, Value::object(Data::Float(float)))
        }
        TypeId::FLOAT => (Kind::Float, value.clone()),
        TypeId::STR => (Kind::Text, value.clone()),
        TypeId::BYTES => (Kind::Blob, value.clone()),
        ty if ty == cells => return Ok(value.clone()),
        _ => panic(format!("a database cannot hold {}", show_quoted_value(value))),
    };
    Ok(Value::record(cells, kind as u32, vec![value]))
}

fn values_of(params: &Value) -> Result<Value, String> {
    let cells = type_named("std::sqlite", "Value");
    let is_tuple = params.type_id() == TypeId::TUPLE;
    let all = if is_tuple { params.fields() } else { std::slice::from_ref(params) };
    let values = all.iter().map(|value| cell(value, cells));
    Ok(Value::list(values.collect::<Result<_, _>>()?))
}

/// Reads a cell as a value of the type `shape`.
fn read(cell: &Value, shape: &Shape, cells: TypeId) -> Result<Value, String> {
    let kind = match cell.data() {
        Some(Data::Record { variant, .. }) => *variant,
        _ => Kind::Null as u32,
    };
    let is = |wanted: Kind| kind == wanted as u32;
    let inner = || cell.fields()[0].clone();
    Ok(match shape {
        Shape::Option(_) if is(Kind::Null) => Value::option(None),
        Shape::Option(shape) => Value::some(read(cell, shape, cells)?),
        Shape::Declared(ty, _) if *ty == cells => cell.clone(),
        Shape::Bool if is(Kind::Int) && [0, 1].map(Value::int).contains(&inner()) => {
            Value::bool(inner() == Value::int(1))
        }
        Shape::Int | Shape::Num if is(Kind::Int) => inner(),
        Shape::Float if is(Kind::Float) => inner(),
        // The digits that the database shows, so 0.1 is 1/10. An infinity has none.
        Shape::Num if is(Kind::Float) => {
            let number = number::as_float(&inner()).expect("the cell has a float");
            number::parse_num(&number.to_string()).ok_or("an infinity is not a `num`")?
        }
        Shape::Float if is(Kind::Int) => Value::object(Data::Float(number::to_float(&inner()))),
        Shape::Str if is(Kind::Text) => inner(),
        Shape::Bytes if is(Kind::Blob) => inner(),
        _ => {
            let found = ["NULL", "an integer", "a float", "text", "a blob"][kind as usize];
            return Err(format!("expected {}, found {found}", shape.show()));
        }
    })
}

/// How the columns make one value.
enum Plan {
    /// The type of the struct or tuple, and the column and type of each part.
    Parts(TypeId, Vec<(usize, Shape)>),
    Only(Shape),
}

fn plan(shape: &Shape, columns: &[Value]) -> Result<Plan, String> {
    let need = |count: usize| {
        let found = columns.len();
        if count == found {
            Ok(())
        } else {
            Err(format!("expected {count} columns, found {found}"))
        }
    };
    match shape {
        Shape::Tuple(shapes) => {
            need(shapes.len())?;
            Ok(Plan::Parts(TypeId::TUPLE, shapes.iter().cloned().enumerate().collect()))
        }
        Shape::Declared(ty, args) if !type_info(*ty).is_enum => {
            let variant = &type_info(*ty).variants[0];
            let mut parts = Vec::new();
            for (name, shape) in variant.fields.iter().flatten().zip(&variant.shapes) {
                let is_wanted = |index: &usize| columns[*index].as_str() == name;
                let mut found = (0..columns.len()).filter(is_wanted);
                let column =
                    found.next().ok_or_else(|| format!("the query has no column `{name}`"))?;
                if found.next().is_some() {
                    return Err(format!(
                        "the query has several columns `{name}`; name each column that you need"
                    ));
                }
                parts.push((column, shape.substitute(args)));
            }
            Ok(Plan::Parts(*ty, parts))
        }
        _ => need(1).map(|()| Plan::Only(shape.clone())),
    }
}

fn read_rows(rows: &Value, shape: &Shape) -> Result<Value, String> {
    let cells = type_named("std::sqlite", "Value");
    let [columns, rows] = rows.fields() else { unreachable!("`Rows` has two fields") };
    let columns = columns.as_list();
    let plan = plan(shape, columns)?;
    let read = |row: &Value, column: usize, shape: &Shape| {
        let value = read(&row.as_list()[column], shape, cells);
        value.map_err(|message| format!("column `{}`: {message}", columns[column].as_str()))
    };
    let read_row = |row: &Value| match &plan {
        Plan::Only(shape) => read(row, 0, shape),
        Plan::Parts(ty, parts) => {
            let parts = parts.iter().map(|(column, shape)| read(row, *column, shape));
            Ok(Value::record(*ty, 0, parts.collect::<Result<_, String>>()?))
        }
    };
    Ok(Value::list(rows.as_list().iter().map(read_row).collect::<Result<_, String>>()?))
}

fn or_sql_error(result: Result<Value, String>) -> Value {
    result.unwrap_or_else(|message| {
        let ty = type_named("std::sqlite", "SqlError");
        Value::err(Value::record(ty, 0, vec![Value::str(message)]))
    })
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "values_of" => native!(|a| {
            drop(a.value(1));
            or_sql_error(values_of(&a.value(0)))
        }),
        "read_rows" => {
            native!(|a| or_sql_error(read_rows(&a.value(0), Shape::from_value(&a.value(1)))))
        }
        _ => return None,
    })
}
