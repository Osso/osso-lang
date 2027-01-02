//! Loops whose number of rounds is not known. One arbitrary round stands for all of them: each
//! local that a round changes gets any value that meets the facts that every round keeps.

use super::closures::Sequence;
use super::solver::{Answer, Query};
use super::*;

/// What decides whether there is another round.
#[derive(Clone, Copy)]
pub(super) enum Header<'a, 'r> {
    While(Option<&'a Condition>),
    For { pattern: &'a Pattern, rounds: &'r Rounds },
}

/// The rounds of a `for` loop that goes up by one.
#[derive(Clone)]
pub(super) struct Rounds {
    pub start: Term,
    pub end: Term,
    /// What the index reads. Without it, the index is the item.
    pub source: Option<Sequence>,
}

/// A whole number that a fact can be about.
#[derive(Clone, Copy, PartialEq)]
enum Measure {
    /// Zero, or a number that the loop itself uses.
    Number(i64),
    Index,
    Value(LocalId),
    Length(LocalId),
    ValueBefore(LocalId),
    LengthBefore(LocalId),
    /// The value before the loop, and one more for each round.
    ValueGrown(LocalId),
    LengthGrown(LocalId),
}

#[derive(Clone, Copy)]
struct Fact {
    left: Measure,
    order: &'static str,
    right: Measure,
}

/// The values that give a meaning to the measures at one point.
struct Point<'s, 'a> {
    frame: Frame<'a>,
    before: &'s State,
    locals: &'s HashMap<LocalId, Term>,
    /// The start and the current index of a `for` loop.
    index: Option<(&'s str, &'s str)>,
}

impl<'a> Prover<'a> {
    /// The states after any number of rounds. It assumes that a `while` or `loop` ends.
    pub(super) fn any_rounds(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        body: &'a Expr,
        state: State,
    ) -> Step<Flows<Term>> {
        self.generalizes = true;
        self.assumes_end |= matches!(header, Header::While(_));
        // A state with too few facts can panic where the program cannot. Look for panics only
        // when the facts are complete.
        let outer = std::mem::replace(&mut self.assumes, true);
        let most = if header.reads_bytes() { [0, 255] } else { [0, 0] };
        let numbers = std::mem::replace(&mut self.seen_numbers, BTreeSet::from(most));
        let found = self.lasting_facts(frame, header, body, &state);
        self.seen_numbers.extend(numbers);
        self.assumes = outer;
        let (changed, facts) = found?;
        let (entry, index) = self.arbitrary_state(frame, header, &state, &changed, &facts)?;
        self.one_round(frame, header, body, &entry, index.as_deref(), &mut Vec::new())
    }

    /// The locals that the loop changes, and the facts that each round without a panic keeps.
    fn lasting_facts(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        body: &'a Expr,
        state: &State,
    ) -> Step<(Vec<LocalId>, Vec<Fact>)> {
        let mut changed = Vec::new();
        let mut facts = Vec::new();
        // Each turn finds another changed local or drops a fact.
        loop {
            self.list_step()?;
            let (entry, index) = self.arbitrary_state(frame, header, state, &changed, &facts)?;
            let mut ends = Vec::new();
            self.one_round(frame, header, body, &entry, index.as_deref(), &mut ends)?;
            let found = changed_locals(&entry, &ends, &changed);
            if !found.is_empty() {
                changed.extend(found);
                facts = self.facts_before(frame, header, state, &changed)?;
                continue;
            }
            let count = facts.len();
            let next = index.map(|index| format!("(+ {index} 1)"));
            for end in &ends {
                let index = header.start().zip(next.as_deref());
                let point = Point { frame, before: state, locals: &end.locals, index };
                facts = self.kept_facts(&end.path, facts, &point)?;
            }
            if facts.len() == count {
                return Ok((changed, facts));
            }
        }
    }

    /// A state at the start of any round, or after the last one.
    fn arbitrary_state(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        before: &State,
        changed: &[LocalId],
        facts: &[Fact],
    ) -> Step<(State, Option<Term>)> {
        let mut state = before.clone();
        for &id in changed {
            let value = self.symbol(&self.local_type(frame, id))?;
            state.locals.insert(id, value);
        }
        let mut index = None;
        if let Header::For { rounds: Rounds { start, end, .. }, .. } = header {
            let at = self.unused_name();
            self.tell(&format!("(declare-const {at} Int)"))?;
            state
                .path
                .push(format!("(and (<= {start} {at}) (or (= {at} {start}) (<= {at} {end})))"));
            index = Some(at);
        }
        let index_at = header.start().zip(index.as_deref());
        let point = Point { frame, before, locals: &state.locals, index: index_at };
        let known = self.fact_terms(facts, &point)?;
        state.path.extend(known);
        Ok((state, index))
    }

    /// Returns the ways out of the loop. `ends` gets the states that start another round.
    fn one_round(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        body: &'a Expr,
        entry: &State,
        index: Option<&str>,
        ends: &mut Vec<State>,
    ) -> Step<Flows<Term>> {
        let unit = self.data(&Type::unit(), 0, &[])?;
        let mut visit = |this: &mut Self, state: State, holds: bool| {
            if this.refuted_soon(&state)? {
                return Ok(Vec::new());
            }
            if !holds {
                return Ok(vec![(state, Exit::Value(unit.clone()))]);
            }
            let paths = this.eval(frame, body, state)?;
            let paths = this.loop_paths(paths, &unit)?;
            Ok(closures::loop_exits(paths, ends))
        };
        let (pattern, rounds) = match header {
            Header::While(Some(guard)) => {
                return self.hold(frame, guard, entry.clone(), &mut visit);
            }
            Header::While(None) => return visit(self, entry.clone(), true),
            Header::For { pattern, rounds } => (pattern, rounds),
        };
        let index = index.expect("a `for` loop has an index");
        let mut last = entry.clone();
        last.path.push(format!("(>= {index} {})", rounds.end));
        let mut exits = visit(self, last, false)?;
        let mut round = entry.clone();
        round.path.push(format!("(< {index} {})", rounds.end));
        if !self.refuted_soon(&round)? {
            let item = match &rounds.source {
                Some(source) => self.sequence_item(source, index, &mut round)?,
                None => index.to_owned(),
            };
            self.bind(frame, pattern, &item, &mut round)?;
            exits.extend(visit(self, round, true)?);
        }
        Ok(exits)
    }

    /// The facts that hold before the first round.
    fn facts_before(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        state: &State,
        changed: &[LocalId],
    ) -> Step<Vec<Fact>> {
        let numbers: Vec<_> = self.seen_numbers.iter().copied().take(MAX_NUMBERS).collect();
        let mut measures = Vec::new();
        for &id in state.locals.keys() {
            match self.kind(&self.local_type(frame, id)) {
                Ok(Kind::Int) => measures.push(Measure::Value(id)),
                Ok(Kind::List(_) | Kind::Bytes | Kind::Str) => measures.push(Measure::Length(id)),
                _ => {}
            }
        }
        measures.sort_unstable_by_key(Measure::order);
        let mut facts = Vec::new();
        for &left in &measures {
            let (id, before, grown) = match left {
                Measure::Value(id) => (id, Measure::ValueBefore(id), Measure::ValueGrown(id)),
                Measure::Length(id) => (id, Measure::LengthBefore(id), Measure::LengthGrown(id)),
                _ => unreachable!("only locals are measured"),
            };
            if !changed.contains(&id) {
                continue;
            }
            let mut others = vec![before];
            others.extend(numbers.iter().copied().map(Measure::Number));
            if header.start().is_some() {
                others.extend([grown, Measure::Index]);
            }
            others.extend(measures.iter().filter(|other| **other != left));
            let orders = ["<=", ">=", "<"];
            let compare = |right| orders.map(|order| Fact { left, order, right });
            facts.extend(others.into_iter().flat_map(compare));
        }
        facts.truncate(MAX_FACTS);
        let index = header.start().map(|start| (start, start));
        let point = Point { frame, before: state, locals: &state.locals, index };
        self.kept_facts(&state.path, facts, &point)
    }

    /// The facts that the solver proves at this point. One question often decides all of them.
    /// To drop a fact is always safe, so a few questions without an answer end the search.
    fn kept_facts(
        &mut self,
        path: &[Term],
        facts: Vec<Fact>,
        point: &Point<'_, 'a>,
    ) -> Step<Vec<Fact>> {
        let mut kept = Vec::new();
        let mut groups = vec![facts];
        let limit = (self.undecided_facts + MAX_HARD_FACTS_AT_ONCE).min(MAX_HARD_FACTS);
        while let Some(mut facts) = groups.pop() {
            if facts.is_empty() || self.undecided_facts > limit {
                continue;
            }
            let terms = self.fact_terms(&facts, point)?;
            let mut question = path.to_vec();
            question.push(format!("(not (and true {}))", terms.join(" ")));
            match self.ask(&question, Query::Brief)? {
                Answer::Impossible => {
                    kept.extend(facts);
                    continue;
                }
                Answer::Possible => {
                    let refuted = self.solver.refuted(&terms).map_err(Verdict::Unknown)?;
                    self.tell("(pop)")?;
                    if refuted.contains(&true) {
                        let mut refuted = refuted.into_iter();
                        facts.retain(|_| refuted.next() != Some(true));
                        groups.push(facts);
                        continue;
                    }
                }
                Answer::Unknown => self.undecided_facts += 1,
            }
            if facts.len() > 1 {
                let rest = facts.split_off(facts.len() / 2);
                groups.extend([rest, facts]);
            }
        }
        Ok(kept)
    }

    fn fact_terms(&mut self, facts: &[Fact], point: &Point<'_, 'a>) -> Step<Vec<Term>> {
        let mut terms = Vec::new();
        for Fact { left, order, right } in facts {
            let (left, right) = (self.measure(*left, point)?, self.measure(*right, point)?);
            terms.push(format!("({order} {left} {right})"));
        }
        Ok(terms)
    }

    fn size(&mut self, frame: Frame<'a>, id: LocalId, value: &str) -> Step<Term> {
        match self.kind(&self.local_type(frame, id))? {
            Kind::Str => self.byte_len(value),
            _ => Ok(self.length(value)),
        }
    }

    fn measure(&mut self, measure: Measure, point: &Point<'_, 'a>) -> Step<Term> {
        let grown = |before: Term| {
            let (start, index) = point.index.expect("only a `for` loop counts its rounds");
            format!("(+ {before} (- {index} {start}))")
        };
        Ok(match measure {
            Measure::Number(number) if number < 0 => format!("(- {})", number.unsigned_abs()),
            Measure::Number(number) => number.to_string(),
            Measure::Index => point.index.expect("only a `for` loop has an index").1.into(),
            Measure::Value(id) => point.locals[&id].clone(),
            Measure::Length(id) => self.size(point.frame, id, &point.locals[&id])?,
            Measure::ValueBefore(id) => point.before.locals[&id].clone(),
            Measure::LengthBefore(id) => self.size(point.frame, id, &point.before.locals[&id])?,
            Measure::ValueGrown(id) => grown(point.before.locals[&id].clone()),
            Measure::LengthGrown(id) => {
                grown(self.size(point.frame, id, &point.before.locals[&id])?)
            }
        })
    }

    fn local_type(&self, frame: Frame<'a>, id: LocalId) -> Type {
        self.ty(frame, &frame.body.locals[id.0 as usize].ty)
    }
}

impl<'r> Header<'_, 'r> {
    fn reads_bytes(self) -> bool {
        matches!(self, Header::For { rounds: Rounds { source: Some(Sequence::Bytes(_)), .. }, .. })
    }

    fn start(self) -> Option<&'r str> {
        match self {
            Header::While(_) => None,
            Header::For { rounds, .. } => Some(&rounds.start),
        }
    }
}

impl Measure {
    /// The same order in each run.
    fn order(&self) -> (u8, u32) {
        match self {
            Self::Value(id) => (0, id.0),
            Self::Length(id) => (1, id.0),
            _ => unreachable!("only locals are measured"),
        }
    }
}

const MAX_FACTS: usize = 240;
const MAX_NUMBERS: usize = 8;
/// Enough to find one hard fact among all of them by halves.
const MAX_HARD_FACTS_AT_ONCE: usize = 10;
/// Each takes half a second.
const MAX_HARD_FACTS: usize = 40;

fn changed_locals(entry: &State, ends: &[State], known: &[LocalId]) -> Vec<LocalId> {
    let is_changed = |id: &LocalId, value: &Term| ends.iter().any(|end| &end.locals[id] != value);
    let mut found: Vec<_> = entry
        .locals
        .iter()
        .filter(|(id, value)| !known.contains(id) && is_changed(id, value))
        .map(|(id, _)| *id)
        .collect();
    found.sort_unstable_by_key(|id| id.0);
    found
}
