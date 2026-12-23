//! Descriptions of types at run time. The compiler passes one for each `T: Reflect`.

use crate::code::Constant;
use crate::native::{Native, native};
use crate::operations::{TypeInfo, VariantInfo, type_info, type_named};
use crate::value::{Data, Shared, TypeId, Value};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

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

    fn as_struct(&self) -> Option<(&'static TypeInfo, &[Shape])> {
        match self {
            Shape::Declared(ty, args) => Some((type_info(*ty), &args[..])),
            _ => None,
        }
        .filter(|(info, _)| !info.is_enum)
    }
}

impl Shared for Shape {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "type"
    }
}

/// The first attribute of this type.
pub fn find_attribute(attributes: &'static [Attribute], ty: TypeId) -> Option<&'static Attribute> {
    attributes.iter().find(|attribute| attribute.ty == ty)
}

fn fields(shape: &Shape) -> Value {
    match shape.as_struct() {
        Some((info, args)) => fields_of(&info.variants[0], args),
        None => Value::list(Vec::new()),
    }
}

fn fields_of(variant: &VariantInfo, args: &[Shape]) -> Value {
    let field = type_named("std::reflect", "Field");
    let describe = |(index, shape): (usize, &Shape)| {
        let name = match &variant.fields {
            Some(names) => names[index].clone(),
            None => index.to_string(),
        };
        let type_name = shape.substitute(args).show();
        Value::record(field, 0, vec![Value::str(name), Value::str(type_name)])
    };
    Value::list(variant.shapes.iter().enumerate().map(describe).collect())
}

fn variants(shape: &Shape) -> Value {
    let variant = type_named("std::reflect", "Variant");
    let Shape::Declared(ty, args) = shape else { return Value::list(Vec::new()) };
    let info = type_info(*ty);
    let known = if info.is_enum { &info.variants[..] } else { &[] };
    let describe = |info: &VariantInfo| {
        Value::record(variant, 0, vec![Value::str(info.name.clone()), fields_of(info, args)])
    };
    Value::list(known.iter().map(describe).collect())
}

fn field_attribute(shape: &Shape, wanted: &Shape, name: &str) -> Option<Value> {
    let (info, _) = shape.as_struct()?;
    let variant = &info.variants[0];
    let position = variant.fields.as_ref()?.iter().position(|field| field == name)?;
    let Shape::Declared(ty, _) = wanted else { return None };
    let attribute = find_attribute(&variant.field_attributes[position], *ty)?;
    let values = attribute.fields.iter().map(Constant::value).collect();
    Some(Value::record(*ty, 0, values))
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "type_name" => native!(|a| Value::str(Shape::from_value(&a.value(0)).show())),
        "fields" => native!(|a| fields(Shape::from_value(&a.value(0)))),
        "variants" => native!(|a| variants(Shape::from_value(&a.value(0)))),
        "field_attribute" => native!(|a| {
            let (name, shape, wanted) = (a.value(0), a.value(1), a.value(2));
            let (shape, wanted) = (Shape::from_value(&shape), Shape::from_value(&wanted));
            Value::option(field_attribute(shape, wanted, name.as_str()))
        }),
        _ => return None,
    })
}
