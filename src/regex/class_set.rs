use std::{borrow::Cow, collections::BTreeSet};

use crate::syntax::{SetClass, SetOperand, SetOperation, runtime_unicode_property};

use super::{Item, MatchBudget, Regex, builtin_class_escape, emoji::EmojiProperty};

pub(super) struct MatcherSet {
    operation: SetOperation,
    negated: bool,
    operands: Vec<Operand>,
    widths: Vec<usize>,
}

enum Operand {
    Character(Item),
    Strings(Vec<Vec<u32>>),
    Emoji(EmojiProperty),
    Set(MatcherSet),
}

impl MatcherSet {
    pub(super) fn lower(source: SetClass) -> Result<Self, String> {
        let operands = source
            .operands
            .into_iter()
            .map(Operand::lower)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::new(source.operation, source.negated, operands))
    }

    pub(super) fn property(name: &str, positive: bool) -> Result<Self, String> {
        let operand = Operand::property(name, positive)?;
        Ok(Self::new(SetOperation::Union, false, vec![operand]))
    }

    fn new(operation: SetOperation, negated: bool, operands: Vec<Operand>) -> Self {
        let widths = if negated {
            vec![1]
        } else {
            let mut widths = BTreeSet::new();
            for (index, operand) in operands.iter().enumerate() {
                let other = operand.widths();
                match (operation, index) {
                    (SetOperation::Union, _) | (_, 0) => widths.extend(other.iter().copied()),
                    (SetOperation::Intersection, _) => widths.retain(|width| other.contains(width)),
                    (SetOperation::Subtraction, _) => break,
                }
            }
            widths.into_iter().rev().collect()
        };
        Self {
            operation,
            negated,
            operands,
            widths,
        }
    }

    pub(super) fn widths(&self) -> &[usize] {
        &self.widths
    }

    pub(super) fn single_character(&self) -> Option<(&Item, bool)> {
        let [Operand::Character(item)] = self.operands.as_slice() else {
            return None;
        };
        Some((item, self.negated))
    }

    pub(super) fn contains<C: Copy + Into<u32>>(
        &self,
        regexp: &Regex,
        candidate: &[C],
        ignore_case: bool,
        budget: Option<&MatchBudget>,
    ) -> bool {
        if self.negated && candidate.len() != 1 {
            return false;
        }
        if budget.is_some_and(|budget| !budget.spend(1)) {
            return false;
        }
        let mut members = self
            .operands
            .iter()
            .map(|operand| operand.contains(regexp, candidate, ignore_case, budget));
        let matched = match self.operation {
            SetOperation::Union => members.any(|member| member),
            SetOperation::Intersection => members.all(|member| member),
            SetOperation::Subtraction => {
                members.next().unwrap_or(false) && !members.any(|member| member)
            }
        };
        budget.is_none_or(|budget| !budget.exhausted.get()) && matched != self.negated
    }
}

impl Operand {
    fn lower(operand: SetOperand) -> Result<Self, String> {
        Ok(match operand {
            SetOperand::Range(start, end) => Self::Character(Item::Range(start, end)),
            SetOperand::Escape(name) => {
                Self::Character(builtin_class_escape(name).expect("parsed character class escape"))
            }
            SetOperand::Property(name, negated) => Self::property(&name, !negated)?,
            SetOperand::Strings(strings) => Self::Strings(strings),
            SetOperand::Nested(class) => Self::Set(MatcherSet::lower(*class)?),
        })
    }

    fn property(name: &str, positive: bool) -> Result<Self, String> {
        if let Some(property) = runtime_unicode_property(name) {
            return Ok(Self::Character(Item::UnicodeProperty(property, positive)));
        }
        if positive && let Some(property) = EmojiProperty::named(name) {
            return Ok(Self::Emoji(property));
        }
        Err(format!(
            "unsupported regular expression Unicode property {name}"
        ))
    }

    fn widths(&self) -> Cow<'_, [usize]> {
        match self {
            Self::Character(_) => Cow::Borrowed(&[1]),
            Self::Strings(strings) => Cow::Owned(strings.iter().map(Vec::len).collect()),
            Self::Emoji(property) => Cow::Borrowed(property.widths()),
            Self::Set(set) => Cow::Borrowed(&set.widths),
        }
    }

    fn contains<C: Copy + Into<u32>>(
        &self,
        regexp: &Regex,
        candidate: &[C],
        ignore_case: bool,
        budget: Option<&MatchBudget>,
    ) -> bool {
        if budget.is_some_and(|budget| !budget.spend(1)) {
            return false;
        }
        match self {
            Self::Character(item) => {
                matches!(candidate, [point] if regexp.in_class(std::slice::from_ref(item), (*point).into(), ignore_case))
            }
            Self::Strings(strings) => strings.iter().any(|string| {
                budget.is_none_or(|budget| budget.spend(candidate.len().max(1)))
                    && string.len() == candidate.len()
                    && string
                        .iter()
                        .copied()
                        .zip(candidate.iter().copied())
                        .all(|(first, second)| regexp.same(first, second.into(), ignore_case))
            }),
            Self::Emoji(property) => property.contains(candidate),
            Self::Set(set) => set.contains(regexp, candidate, ignore_case, budget),
        }
    }
}
