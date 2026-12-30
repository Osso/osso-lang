//! Resolved types.

use crate::resolve::ItemId;
use std::sync::Arc;

/// A struct, enum or trait with its type arguments.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Named {
    pub item: ItemId,
    pub args: Arc<[Type]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// One of several error values, as `Err(e)` binds it. It has at least two members.
    Union(Arc<[Type]>),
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

    pub fn fallible(value: Type, errors: Vec<Type>) -> Self {
        Type::Fallible { value: Arc::new(value), errors: union_members(errors).into() }
    }

    /// The type of an error value from this union: the only member, or a `Union`.
    pub fn union(errors: Vec<Type>) -> Self {
        let mut members = union_members(errors);
        if members.len() == 1 { members.remove(0) } else { Type::Union(members.into()) }
    }

    pub fn traits(mut traits: Vec<Named>) -> Self {
        traits.sort_unstable();
        traits.dedup();
        Type::Traits(traits.into())
    }

    /// Whether this type or a type in it is accepted.
    pub fn any(&self, accept: &impl Fn(&Type) -> bool) -> bool {
        self.visit_until(&mut |ty| accept(ty))
    }

    /// Visits this type and its parts in order. Stop when `visit` returns true.
    pub fn visit_until(&self, visit: &mut impl FnMut(&Type) -> bool) -> bool {
        if visit(self) {
            return true;
        }
        let mut part = |ty: &Type| ty.visit_until(visit);
        match self {
            Type::Named(named) => named.args.iter().any(part),
            Type::Traits(traits) => traits.iter().any(|named| named.args.iter().any(&mut part)),
            Type::Tuple(items) | Type::Union(items) => items.iter().any(part),
            Type::Function { params, result } => params.iter().any(&mut part) || part(result),
            Type::Fallible { value, errors } => part(value) || errors.iter().any(part),
            Type::Param(_) | Type::SelfType | Type::Variable(_) | Type::Unknown => false,
        }
    }

    /// Replaces the generic parameters by `args`, and `Self` by `self_type`.
    pub fn substitute(&self, args: &[Type], self_type: Option<&Type>) -> Type {
        if args.is_empty() && self_type.is_none() {
            return self.clone();
        }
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
            Type::Union(members) => Type::union(all(members)),
            Type::Param(index) => args.get(*index as usize).unwrap_or(self).clone(),
            Type::SelfType => self_type.unwrap_or(self).clone(),
            Type::Variable(_) | Type::Unknown => self.clone(),
        }
    }
}

/// Flattens and orders the members and removes duplicates, so equal unions are equal types.
pub(crate) fn union_members(mut members: Vec<Type>) -> Vec<Type> {
    let mut index = 0;
    while index < members.len() {
        if let Type::Union(inner) = &members[index] {
            let inner = inner.clone();
            members.swap_remove(index);
            members.extend(inner.iter().cloned());
        } else {
            index += 1;
        }
    }
    members.sort_unstable();
    members.dedup();
    members
}

impl Named {
    /// The values of the `count` parameters for which this type is `other`. Each parameter is an
    /// argument of this type.
    pub fn arguments_for(&self, other: &Named, count: usize) -> Option<Vec<Type>> {
        let argument = |index| {
            let place = self.args.iter().position(|arg| *arg == Type::Param(index as u32))?;
            other.args.get(place).cloned()
        };
        let args: Vec<_> = (0..count).map(argument).collect::<Option<_>>()?;
        (self.substitute(&args, None) == *other).then_some(args)
    }

    pub fn substitute(&self, args: &[Type], self_type: Option<&Type>) -> Named {
        if self.args.is_empty() {
            return self.clone();
        }
        let new_args = self.args.iter().map(|arg| arg.substitute(args, self_type));
        Named { item: self.item, args: new_args.collect() }
    }
}
