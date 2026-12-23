//! Resolved types.

use crate::resolve::ItemId;
use std::sync::Arc;

/// A struct, enum or trait with its type arguments.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Named {
    pub item: ItemId,
    pub args: Arc<[Type]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    /// A struct or an enum.
    Named(Named),
    /// A value of some type that implements all these traits, in a fixed order.
    Traits(Arc<[Named]>),
    /// The empty tuple is the unit type.
    Tuple(Arc<[Type]>),
    Function {
        params: Arc<[Type]>,
        result: Arc<Type>,
    },
    /// The errors are in a fixed order and without duplicates.
    Fallible {
        value: Arc<Type>,
        errors: Arc<[Type]>,
    },
    /// A generic parameter. Those of a type come first, then those of its method.
    Param(u32),
    /// `Self` in a trait.
    SelfType,
    /// A type that inference has not found yet.
    Variable(u32),
    /// The result of an error that is already reported. It agrees with every type.
    Unknown,
}

impl Type {
    pub fn unit() -> Self {
        Type::Tuple(Arc::new([]))
    }

    /// Orders `errors` and removes duplicates, so equal unions are equal types.
    pub fn fallible(value: Type, mut errors: Vec<Type>) -> Self {
        errors.sort_by_cached_key(|error| format!("{error:?}"));
        errors.dedup();
        Type::Fallible { value: Arc::new(value), errors: errors.into() }
    }

    pub fn traits(mut traits: Vec<Named>) -> Self {
        traits.sort_by_cached_key(|named| format!("{named:?}"));
        traits.dedup();
        Type::Traits(traits.into())
    }

    /// Replaces the generic parameters by `args`, and `Self` by `self_type`.
    pub fn substitute(&self, args: &[Type], self_type: Option<&Type>) -> Type {
        let one = |ty: &Type| ty.substitute(args, self_type);
        let all = |types: &[Type]| types.iter().map(one).collect::<Vec<_>>();
        match self {
            Type::Named(named) => Type::Named(named.substitute(args, self_type)),
            Type::Traits(traits) => {
                Type::traits(traits.iter().map(|named| named.substitute(args, self_type)).collect())
            }
            Type::Tuple(items) => Type::Tuple(all(items).into()),
            Type::Function { params, result } => {
                Type::Function { params: all(params).into(), result: Arc::new(one(result)) }
            }
            Type::Fallible { value, errors } => Type::fallible(one(value), all(errors)),
            Type::Param(index) => args.get(*index as usize).unwrap_or(self).clone(),
            Type::SelfType => self_type.unwrap_or(self).clone(),
            Type::Variable(_) | Type::Unknown => self.clone(),
        }
    }
}

impl Named {
    pub fn substitute(&self, args: &[Type], self_type: Option<&Type>) -> Named {
        let new_args = self.args.iter().map(|arg| arg.substitute(args, self_type));
        Named { item: self.item, args: new_args.collect() }
    }
}
