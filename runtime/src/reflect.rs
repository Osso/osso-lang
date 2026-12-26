//! Descriptions of types at run time. The compiler passes one for each `T: Reflect`.

use crate::code::{Constant, check_stack, panic};
use crate::native::{Native, native, pair};
use crate::operations::{VariantInfo, show, type_info, type_named};
use crate::ordered::Ordered;
use crate::value::{Data, Shared, TypeId, Value};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Shape {
    Bool,
    Int,
    Num,
    Float,
    Str,
    Bytes,
    Option(Box<Shape>),
    List(Box<Shape>),
    Map(Box<(Shape, Shape)>),
    Set(Box<Shape>),
    Tuple(Vec<Shape>),
    Declared(TypeId, Vec<Shape>),
    /// A parameter of the type that has this shape as a field.
    Param(u32),
    /// A type without `Reflect`, such as a function.
    Opaque,
}

/// The data that a program attaches to a type, a variant or a field.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Attribute {
    pub ty: TypeId,
    pub fields: Vec<Constant>,
}

impl Shape {
    /// Replaces the parameters. The result has none, because `args` have none.
    pub fn substitute(&self, args: &[Shape]) -> Shape {
        let inner = |shape: &Shape| Box::new(shape.substitute(args));
        match self {
            Shape::Param(index) => args[*index as usize].clone(),
            Shape::Option(item) => Shape::Option(inner(item)),
            Shape::List(item) => Shape::List(inner(item)),
            Shape::Set(item) => Shape::Set(inner(item)),
            Shape::Map(entry) => {
                Shape::Map(Box::new((entry.0.substitute(args), entry.1.substitute(args))))
            }
            Shape::Tuple(items) => {
                Shape::Tuple(items.iter().map(|item| item.substitute(args)).collect())
            }
            Shape::Declared(ty, own) => {
                Shape::Declared(*ty, own.iter().map(|arg| arg.substitute(args)).collect())
            }
            _ => self.clone(),
        }
    }

    /// The type as the source writes it.
    pub fn show(&self) -> String {
        let list = |shapes: &[Shape]| shapes.iter().map(Shape::show).collect::<Vec<_>>().join(", ");
        match self {
            Shape::Bool => "bool".into(),
            Shape::Int => "int".into(),
            Shape::Num => "num".into(),
            Shape::Float => "float".into(),
            Shape::Str => "str".into(),
            Shape::Bytes => "bytes".into(),
            Shape::Option(item) => format!("Option<{}>", item.show()),
            Shape::List(item) => format!("List<{}>", item.show()),
            Shape::Set(item) => format!("Set<{}>", item.show()),
            Shape::Map(entry) => format!("Map<{}, {}>", entry.0.show(), entry.1.show()),
            Shape::Tuple(items) if items.len() == 1 => format!("({},)", list(items)),
            Shape::Tuple(items) => format!("({})", list(items)),
            Shape::Declared(ty, args) if args.is_empty() => type_info(*ty).name.clone(),
            Shape::Declared(ty, args) => format!("{}<{}>", type_info(*ty).name, list(args)),
            Shape::Param(_) | Shape::Opaque => "a type without `Reflect`".into(),
        }
    }

    /// The hidden argument that the compiler passes for `T: Reflect`.
    pub fn from_value(value: &Value) -> &Shape {
        match value.data() {
            Some(Data::Shared(shared)) => shared.as_any().downcast_ref(),
            _ => None,
        }
        .expect("the compiler passes a shape here")
    }

    pub fn into_value(self) -> Value {
        Value::object(Data::Shared(Arc::new(self)))
    }
}

impl Shared for Shape {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "type"
    }

    fn type_id(&self) -> TypeId {
        TypeId::FUNCTION
    }
}

/// The first attribute of this type.
pub fn find_attribute(attributes: &'static [Attribute], ty: TypeId) -> Option<&'static Attribute> {
    attributes.iter().find(|attribute| attribute.ty == ty)
}

/// The variants of `Type` and of `Data` in `std::reflect`.
#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Int,
    Num,
    Float,
    Str,
    Bytes,
    Option,
    List,
    Set,
    Map,
    Tuple,
    Struct,
    Enum,
}

const KINDS: [Kind; 13] = [
    Kind::Bool,
    Kind::Int,
    Kind::Num,
    Kind::Float,
    Kind::Str,
    Kind::Bytes,
    Kind::Option,
    Kind::List,
    Kind::Set,
    Kind::Map,
    Kind::Tuple,
    Kind::Struct,
    Kind::Enum,
];

/// The variant and the fields of a value of an enum.
fn parts(value: &Value) -> (usize, &[Value]) {
    match (value.as_tag(), value.data()) {
        (Some((_, variant)), _) => (variant as usize, &[]),
        (_, Some(Data::Record { variant, fields, .. })) => (*variant as usize, fields),
        _ => unreachable!("the type checker allows only an enum here"),
    }
}

/// Makes values of `Type`.
struct Types {
    data: TypeId,
    ty: TypeId,
    declared: [TypeId; 2],
}

impl Types {
    fn find() -> &'static Self {
        static TYPES: LazyLock<Types> = LazyLock::new(Types::search);
        &TYPES
    }

    fn search() -> Self {
        let find = |name| type_named("std::reflect", name);
        Self { data: find("Data"), ty: find("Type"), declared: [find("Struct"), find("Enum")] }
    }

    fn list(&self, shapes: &[Shape]) -> Value {
        Value::list(shapes.iter().map(|shape| self.value(shape)).collect())
    }

    fn value(&self, shape: &Shape) -> Value {
        let (kind, fields) = match shape {
            Shape::Bool => (Kind::Bool, vec![]),
            Shape::Int => (Kind::Int, vec![]),
            Shape::Num => (Kind::Num, vec![]),
            Shape::Float => (Kind::Float, vec![]),
            Shape::Str => (Kind::Str, vec![]),
            Shape::Bytes => (Kind::Bytes, vec![]),
            Shape::Option(item) => (Kind::Option, vec![self.value(item)]),
            Shape::List(item) => (Kind::List, vec![self.value(item)]),
            Shape::Set(item) => (Kind::Set, vec![self.value(item)]),
            Shape::Map(entry) => (Kind::Map, vec![self.value(&entry.0), self.value(&entry.1)]),
            Shape::Tuple(items) => (Kind::Tuple, vec![self.list(items)]),
            Shape::Declared(id, args) => {
                let info = type_info(*id);
                let name = Value::str(info.name.clone());
                let declared = vec![name, self.list(args), Value::int(id.0.into())];
                let ty = self.declared[usize::from(info.is_enum)];
                let kind = if info.is_enum { Kind::Enum } else { Kind::Struct };
                (kind, vec![Value::record(ty, 0, declared)])
            }
            Shape::Param(_) | Shape::Opaque => {
                unreachable!("the type checker allows only types with `Reflect` here")
            }
        };
        Value::record(self.ty, kind as u32, fields)
    }
}

/// The opposite of `Types::value`.
fn shape_of(ty: &Value) -> Shape {
    let (variant, fields) = parts(ty);
    let item = |index: usize| Box::new(shape_of(&fields[index]));
    match KINDS[variant] {
        Kind::Bool => Shape::Bool,
        Kind::Int => Shape::Int,
        Kind::Num => Shape::Num,
        Kind::Float => Shape::Float,
        Kind::Str => Shape::Str,
        Kind::Bytes => Shape::Bytes,
        Kind::Option => Shape::Option(item(0)),
        Kind::List => Shape::List(item(0)),
        Kind::Set => Shape::Set(item(0)),
        Kind::Map => Shape::Map(Box::new((shape_of(&fields[0]), shape_of(&fields[1])))),
        Kind::Tuple => Shape::Tuple(shapes_of(&fields[0])),
        Kind::Struct | Kind::Enum => {
            let [_, args, id] = fields[0].fields() else { unreachable!("it has three fields") };
            Shape::Declared(type_id(id), shapes_of(args))
        }
    }
}

fn shapes_of(types: &Value) -> Vec<Shape> {
    types.as_list().iter().map(shape_of).collect()
}

fn number_of(value: &Value) -> u32 {
    value.as_small().and_then(|number| number.try_into().ok()).expect("`std::reflect` wrote it")
}

fn type_id(value: &Value) -> TypeId {
    TypeId(number_of(value))
}

thread_local! {
    /// The values of attributes, by the address of the attribute.
    static ATTRIBUTES: RefCell<HashMap<*const Attribute, Value>> = RefCell::default();
    /// The fields of the variants of types without arguments. A codec asks for them for each value.
    static FIELDS: RefCell<HashMap<(Value, Value), Value>> = RefCell::default();
}

/// Frees what this thread keeps. `run` calls it, because when the thread itself ends, the stores that
/// `free` needs can be gone.
pub(crate) fn clear_known() {
    ATTRIBUTES.take();
    FIELDS.take();
}

fn fields(id: &Value, variant: &Value, args: &[Shape]) -> Value {
    if !args.is_empty() {
        return describe_fields(id, variant, args);
    }
    let key = (id.clone(), variant.clone());
    FIELDS.with_borrow_mut(|known| {
        known.entry(key).or_insert_with(|| describe_fields(id, variant, args)).clone()
    })
}

fn describe_fields(id: &Value, variant: &Value, args: &[Shape]) -> Value {
    let info = &type_info(type_id(id)).variants[number_of(variant) as usize];
    let (field, types) = (type_named("std::reflect", "Field"), Types::find());
    let describe = |(index, shape): (usize, &Shape)| {
        let name = info.fields.as_ref().map_or(index.to_string(), |names| names[index].clone());
        let ty = types.value(&shape.substitute(args));
        let position = Value::int(index as i64);
        let fields = vec![Value::str(name), ty, id.clone(), variant.clone(), position];
        Value::record(field, 0, fields)
    };
    Value::list(info.shapes.iter().enumerate().map(describe).collect())
}

fn attribute(info: &'static VariantInfo, field: &Value, wanted: &Shape) -> Option<Value> {
    let attributes = match field.fields() {
        // The fields of a tuple variant have no attributes.
        [index] => info.field_attributes.get(number_of(index) as usize)?,
        _ => &info.attributes,
    };
    let Shape::Declared(ty, _) = wanted else { return None };
    let attribute = find_attribute(attributes, *ty)?;
    let value = || Value::record(*ty, 0, attribute.fields.iter().map(Constant::value).collect());
    ATTRIBUTES.with_borrow_mut(|known| Some(known.entry(attribute).or_insert_with(value).clone()))
}

/// The value of `Data` for a value of this type.
fn take_apart(value: &Value, shape: &Shape, data: TypeId) -> Value {
    check_stack();
    let part = |value: &Value, shape: &Shape| take_apart(value, shape, data);
    let all = |values: &[Value], shapes: &[Shape], args: &[Shape]| {
        let parts = values.iter().zip(shapes);
        Value::list(parts.map(|(value, shape)| part(value, &shape.substitute(args))).collect())
    };
    let items = |values: &mut dyn Iterator<Item = &Value>, shape: &Shape| {
        Value::list(values.map(|value| part(value, shape)).collect())
    };
    let (kind, fields) = match (shape, value.data()) {
        (Shape::Bool, _) => (Kind::Bool, vec![value.clone()]),
        (Shape::Int, _) => (Kind::Int, vec![value.clone()]),
        (Shape::Num, _) => (Kind::Num, vec![value.clone()]),
        (Shape::Float, _) => (Kind::Float, vec![value.clone()]),
        (Shape::Str, _) => (Kind::Str, vec![value.clone()]),
        (Shape::Bytes, _) => (Kind::Bytes, vec![value.clone()]),
        (Shape::Option(shape), _) => {
            let item = value.fields().first().map(|item| part(item, shape));
            (Kind::Option, vec![Value::option(item)])
        }
        (Shape::List(shape), Some(Data::List(values))) => {
            (Kind::List, vec![items(&mut values.iter(), shape)])
        }
        (Shape::Set(shape), Some(Data::Set(values))) => {
            (Kind::Set, vec![items(&mut values.keys(), shape)])
        }
        (Shape::Map(shapes), Some(Data::Map(entries))) => {
            let entry =
                |(key, value): (&Value, &Value)| pair(part(key, &shapes.0), part(value, &shapes.1));
            (Kind::Map, vec![Value::list(entries.iter().map(entry).collect())])
        }
        (Shape::Tuple(shapes), _) => (Kind::Tuple, vec![all(value.fields(), shapes, &[])]),
        (Shape::Declared(ty, args), _) => {
            let info = type_info(*ty);
            let (variant, fields) = parts(value);
            let fields = all(fields, &info.variants[variant].shapes, args);
            if info.is_enum {
                (Kind::Enum, vec![Value::int(variant as i64), fields])
            } else {
                (Kind::Struct, vec![fields])
            }
        }
        _ => unreachable!("the type checker allows only a value of this type here"),
    };
    Value::record(data, kind as u32, fields)
}

/// The value of this type with the parts in a value of `Data`.
fn build(data: &Value, shape: &Shape) -> Value {
    check_stack();
    let wrong = || -> ! {
        panic(format!("`reflect::build` cannot make `{}` from {}", shape.show(), show(data)))
    };
    let all = |values: &Value, shapes: &[Shape], args: &[Shape]| -> Vec<Value> {
        let values = values.as_list();
        if values.len() != shapes.len() {
            wrong();
        }
        let parts = values.iter().zip(shapes);
        parts.map(|(value, shape)| build(value, &shape.substitute(args))).collect()
    };
    let (variant, fields) = parts(data);
    match (KINDS[variant], shape) {
        (Kind::Bool, Shape::Bool)
        | (Kind::Int, Shape::Int)
        | (Kind::Num, Shape::Num)
        | (Kind::Float, Shape::Float)
        | (Kind::Str, Shape::Str)
        | (Kind::Bytes, Shape::Bytes) => fields[0].clone(),
        (Kind::Option, Shape::Option(shape)) => {
            Value::option(fields[0].fields().first().map(|item| build(item, shape)))
        }
        (Kind::List, Shape::List(shape)) => {
            Value::list(fields[0].as_list().iter().map(|item| build(item, shape)).collect())
        }
        (Kind::Set, Shape::Set(shape)) => {
            let mut items = Ordered::default();
            for item in fields[0].as_list() {
                items.insert(build(item, shape), ());
            }
            Value::set(items)
        }
        (Kind::Map, Shape::Map(shapes)) => {
            let mut entries = Ordered::default();
            for entry in fields[0].as_list() {
                let [key, value] = entry.fields() else { unreachable!("an entry is a pair") };
                entries.insert(build(key, &shapes.0), build(value, &shapes.1));
            }
            Value::map(entries)
        }
        (Kind::Tuple, Shape::Tuple(shapes)) => {
            Value::record(TypeId::TUPLE, 0, all(&fields[0], shapes, &[]))
        }
        (Kind::Struct, Shape::Declared(ty, args)) if !type_info(*ty).is_enum => {
            let shapes = &type_info(*ty).variants[0].shapes;
            Value::record(*ty, 0, all(&fields[0], shapes, args))
        }
        (Kind::Enum, Shape::Declared(ty, args)) if type_info(*ty).is_enum => {
            let index = fields[0].as_small().and_then(|index| usize::try_from(index).ok());
            let known = index.and_then(|index| Some((index, type_info(*ty).variants.get(index)?)));
            let Some((index, info)) = known else { wrong() };
            Value::record(*ty, index as u32, all(&fields[1], &info.shapes, args))
        }
        _ => wrong(),
    }
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "type_of" => native!(|a| Types::find().value(Shape::from_value(&a.value(0)))),
        "fields" => native!(|a| fields(&a.value(0), &a.value(1), &shapes_of(&a.value(2)))),
        "variant_names" => native!(|a| {
            let info = type_info(type_id(&a.value(0)));
            let names = info.variants.iter().map(|variant| Value::str(variant.name.clone()));
            Value::list(names.collect())
        }),
        "attribute" => native!(|a| {
            let info = type_info(type_id(&a.value(0)));
            let variant = &info.variants[number_of(&a.value(1)) as usize];
            Value::option(attribute(variant, &a.value(2), Shape::from_value(&a.value(3))))
        }),
        "take_apart" => native!(|a| {
            take_apart(&a.value(0), Shape::from_value(&a.value(1)), Types::find().data)
        }),
        "build" => native!(|a| build(&a.value(0), Shape::from_value(&a.value(1)))),
        _ => return None,
    })
}
