//! Type variables and their solutions.

use crate::types::{Named, Type};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Inference {
    solutions: Vec<Option<Type>>,
    /// The variables in the order of their solutions, to undo a failed attempt.
    solved: Vec<u32>,
    /// The success types of places that can fail, for variables that go there. Such a variable can
    /// become this type, or a fallible type with it, so this is no solution.
    hints: HashMap<u32, Type>,
}

impl Inference {
    pub fn fresh(&mut self) -> Type {
        self.solutions.push(None);
        Type::Variable(self.solutions.len() as u32 - 1)
    }

    /// Follows solved variables at the top of the type only.
    pub fn shallow<'t>(&'t self, ty: &'t Type) -> &'t Type {
        let mut ty = ty;
        while let Type::Variable(index) = ty {
            match &self.solutions[*index as usize] {
                Some(solution) => ty = solution,
                None => break,
            }
        }
        ty
    }

    pub fn is_open(&self, ty: &Type) -> bool {
        matches!(self.shallow(ty), Type::Variable(_))
    }

    /// Notes what a variable without a solution probably is.
    pub fn hint(&mut self, variable: &Type, value: Type) {
        if let Type::Variable(index) = *self.shallow(variable) {
            self.hints.insert(index, value);
        }
    }

    /// The type of a plain value for a place of this type.
    pub fn plain<'t>(&'t self, ty: &'t Type) -> &'t Type {
        match self.shallow(ty) {
            Type::Fallible { value, .. } => self.shallow(value),
            Type::Variable(index) if let Some(hint) = self.hints.get(index) => self.shallow(hint),
            ty => ty,
        }
    }

    /// Replaces every solved variable.
    pub fn resolve(&self, ty: &Type) -> Type {
        let all = |types: &[Type]| types.iter().map(|ty| self.resolve(ty)).collect::<Vec<_>>();
        let named = |named: &Named| Named { item: named.item, args: all(&named.args).into() };
        match self.shallow(ty) {
            Type::Named(inner) if !inner.args.is_empty() => Type::Named(named(inner)),
            Type::Traits(traits) => Type::traits(traits.iter().map(named).collect()),
            Type::Tuple(items) => Type::Tuple(all(items).into()),
            Type::Function { params, result } => Type::Function {
                params: all(params).into(),
                result: Arc::new(self.resolve(result)),
            },
            Type::Fallible { value, errors } => Type::fallible(self.resolve(value), all(errors)),
            Type::Union(members) => Type::union(all(members)),
            other => other.clone(),
        }
    }

    /// The variable at the end of a chain of variables, if it has no other type yet or is `open`.
    pub fn variable(&self, ty: &Type, open: &[u32]) -> Option<u32> {
        let mut ty = ty;
        while let Type::Variable(index) = ty {
            match &self.solutions[*index as usize] {
                Some(solution) if !open.contains(index) => ty = solution,
                _ => return Some(*index),
            }
        }
        None
    }

    /// Adds an error to a variable that stands for all errors of a closure.
    pub fn add_error(&mut self, index: u32, error: &Type) {
        let solution = &mut self.solutions[index as usize];
        let known = solution.take().into_iter().chain([error.clone()]);
        *solution = Some(Type::union(known.collect()));
    }

    /// Makes two types equal, or changes nothing and returns false.
    pub fn unify(&mut self, left: &Type, right: &Type) -> bool {
        let start = self.solved.len();
        let equal = self.unify_inner(left, right);
        if !equal {
            for index in self.solved.drain(start..) {
                self.solutions[index as usize] = None;
            }
        }
        equal
    }

    fn unify_inner(&mut self, left: &Type, right: &Type) -> bool {
        let (left, right) = (self.shallow(left), self.shallow(right));
        if let (Type::Named(a), Type::Named(b)) = (left, right)
            && (a.item != b.item || a.args.is_empty() && b.args.is_empty())
        {
            return a.item == b.item;
        }
        match (left.clone(), right.clone()) {
            (Type::Variable(a), Type::Variable(b)) if a == b => true,
            (Type::Variable(index), other) | (other, Type::Variable(index)) => {
                if contains_variable(&self.resolve(&other), index) {
                    return false;
                }
                self.solutions[index as usize] = Some(other);
                self.solved.push(index);
                true
            }
            // After an error, a variable is unknown too, so that its later uses are no more errors.
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Named(a), Type::Named(b)) => self.unify_all(&a.args, &b.args),
            (Type::Traits(a), Type::Traits(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(a, b)| a.item == b.item && self.unify_all(&a.args, &b.args))
            }
            (Type::Tuple(a), Type::Tuple(b)) | (Type::Union(a), Type::Union(b)) => {
                self.unify_all(&a, &b)
            }
            (
                Type::Function { params: a, result: a_result },
                Type::Function { params: b, result: b_result },
            ) => self.unify_all(&a, &b) && self.unify_inner(&a_result, &b_result),
            (
                Type::Fallible { value: a, errors: a_errors },
                Type::Fallible { value: b, errors: b_errors },
            ) => {
                // A type parameter can stand for all errors of the other side.
                let union = |errors: &[Type]| Type::union(errors.to_vec());
                self.unify_inner(&a, &b) && self.unify_inner(&union(&a_errors), &union(&b_errors))
            }
            (a, b) => a == b,
        }
    }

    fn unify_all(&mut self, left: &[Type], right: &[Type]) -> bool {
        left.len() == right.len() && left.iter().zip(right).all(|(a, b)| self.unify_inner(a, b))
    }
}

pub fn contains_variable(ty: &Type, index: u32) -> bool {
    any_variable(ty, &|found| found == index)
}

pub fn any_variable(ty: &Type, accept: &impl Fn(u32) -> bool) -> bool {
    ty.any(&|ty| matches!(ty, Type::Variable(index) if accept(*index)))
}
