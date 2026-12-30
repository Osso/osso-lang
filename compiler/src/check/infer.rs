//! Type variables and their solutions.

use crate::types::{Named, Type, union_members};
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
        let solution = self.shallow(ty);
        // A solved variable often points to a complete type shared by many expressions.
        if matches!(ty, Type::Variable(_)) && !any_variable(solution, &|_| true) {
            return solution.clone();
        }
        let all = |types: &[Type]| types.iter().map(|ty| self.resolve(ty)).collect::<Vec<_>>();
        let named = |named: &Named| Named { item: named.item, args: all(&named.args).into() };
        match solution {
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
                self.solve(index, other)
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
            (Type::Tuple(a), Type::Tuple(b)) => self.unify_all(&a, &b),
            (Type::Union(a), Type::Union(b)) => self.unify_errors(&a, &b),
            (Type::Union(members), single) | (single, Type::Union(members)) => {
                self.unify_errors(&members, &[single])
            }
            (
                Type::Function { params: a, result: a_result },
                Type::Function { params: b, result: b_result },
            ) => self.unify_all(&a, &b) && self.unify_inner(&a_result, &b_result),
            (
                Type::Fallible { value: a, errors: a_errors },
                Type::Fallible { value: b, errors: b_errors },
            ) => self.unify_inner(&a, &b) && self.unify_errors(&a_errors, &b_errors),
            (a, b) => a == b,
        }
    }

    /// Follow solutions only where the type mentions a variable. No resolved copy is needed.
    fn occurs(&self, index: u32, ty: &Type) -> bool {
        let ty = self.shallow(ty);
        match ty {
            Type::Variable(found) => *found == index,
            _ => any_variable(ty, &|other| self.occurs(index, &Type::Variable(other))),
        }
    }

    fn solve(&mut self, index: u32, ty: Type) -> bool {
        if self.occurs(index, &ty) {
            return false;
        }
        self.solutions[index as usize] = Some(ty);
        self.solved.push(index);
        true
    }

    pub fn members(&self, errors: &[Type]) -> Vec<Type> {
        union_members(errors.iter().map(|ty| self.resolve(ty)).collect())
    }

    /// In `A | E`, match `A` by type first. `E` stands for the remaining errors,
    /// not the member at the same position in the other union.
    fn unify_errors(&mut self, left: &[Type], right: &[Type]) -> bool {
        let (left, right) = (self.members(left), self.members(right));
        if let [one] = left.as_slice()
            && self.is_open(one)
        {
            return self.unify_inner(one, &Type::union(right));
        }
        if let [one] = right.as_slice()
            && self.is_open(one)
        {
            return self.unify_inner(&Type::union(left), one);
        }
        let open = |types: &[Type]| types.iter().filter(|ty| self.is_open(ty)).count();
        let (mut fixed, mut rest) = match (open(&left), open(&right)) {
            (1, 0) => (left, right),
            (0, 1) => (right, left),
            // An unordered set cannot say which of two parameters gets which error.
            (2.., 0) | (0, 2..) => return false,
            _ => return self.unify_all(&left, &right),
        };
        let at = fixed.iter().position(|ty| self.is_open(ty)).unwrap();
        let variable = fixed.swap_remove(at);
        for error in fixed {
            let Some(index) = rest.iter().position(|ty| self.unify(&error, ty)) else {
                return false;
            };
            rest.swap_remove(index);
        }
        self.unify_inner(&variable, &Type::union(rest))
    }

    fn unify_all(&mut self, left: &[Type], right: &[Type]) -> bool {
        left.len() == right.len() && left.iter().zip(right).all(|(a, b)| self.unify_inner(a, b))
    }
}

pub fn any_variable(ty: &Type, accept: &impl Fn(u32) -> bool) -> bool {
    ty.any(&|ty| matches!(ty, Type::Variable(index) if accept(*index)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_cycle_rejects_the_solution_and_leaves_the_variable_open() {
        let mut inference = Inference::default();
        let a = inference.fresh();
        let b = inference.fresh();
        let c = inference.fresh();
        let pair = |ty: &Type| Type::Tuple([Type::unit(), ty.clone()].into());
        assert!(inference.unify(&a, &pair(&b)));
        assert!(inference.unify(&b, &c));
        assert!(!inference.unify(&c, &pair(&a)));
        assert!(inference.unify(&c, &Type::unit()));
        assert_eq!(inference.resolve(&a), pair(&Type::unit()));
    }
}
