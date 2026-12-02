pub(crate) enum LegacyClassItem {
    Range(u32, u32),
    Escape(char),
}

enum Atom {
    Character(u32),
    Set(char),
}

// The legacy Pattern grammar operates on individual UTF-16 code units.
pub(crate) fn read_legacy_class<T: Copy + Into<u32>>(
    mut units: &[T],
    mut item: impl FnMut(LegacyClassItem),
) -> Result<(usize, bool), &'static str> {
    let length = units.len();
    let negated = peek(units, 0) == Some(0x5e);
    if negated {
        units = &units[1..];
    }
    while peek(units, 0) != Some(0x5d) {
        let first = atom(&mut units)?;
        if peek(units, 0) != Some(0x2d) || peek(units, 1) == Some(0x5d) {
            item(first.into_item());
            continue;
        }
        units = &units[1..];
        let second = atom(&mut units)?;
        match (first, second) {
            (Atom::Character(first), Atom::Character(second)) => {
                if first > second {
                    return Err("reversed regular expression character range");
                }
                item(LegacyClassItem::Range(first, second));
            }
            (first, second) => {
                // In Annex B an escaped set endpoint makes the dash literal.
                item(first.into_item());
                item(LegacyClassItem::Range(0x2d, 0x2d));
                item(second.into_item());
            }
        }
    }
    Ok((length - units.len() + 1, negated))
}

impl Atom {
    fn into_item(self) -> LegacyClassItem {
        match self {
            Self::Character(point) => LegacyClassItem::Range(point, point),
            Self::Set(escape) => LegacyClassItem::Escape(escape),
        }
    }
}

fn peek<T: Copy + Into<u32>>(units: &[T], at: usize) -> Option<u32> {
    units.get(at).copied().map(Into::into)
}

fn atom<T: Copy + Into<u32>>(units: &mut &[T]) -> Result<Atom, &'static str> {
    let (&head, rest) = units
        .split_first()
        .ok_or("unterminated regular expression character class")?;
    *units = rest;
    let head = head.into();
    if head != 0x5c {
        return Ok(Atom::Character(head));
    }
    let (&escape, tail) = units
        .split_first()
        .ok_or("unterminated regular expression class escape")?;
    let escape = escape.into();
    *units = tail;
    let point = match char::from_u32(escape) {
        Some(escape @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => return Ok(Atom::Set(escape)),
        Some('b') => 8,
        Some('t') => 9,
        Some('n') => 10,
        Some('v') => 11,
        Some('f') => 12,
        Some('r') => 13,
        Some('x' | 'u') => {
            let count = if escape == u32::from(b'x') { 2 } else { 4 };
            let hex = units.get(..count).and_then(|digits| {
                digits.iter().try_fold(0u32, |value, digit| {
                    Some(value * 16 + char::from_u32((*digit).into())?.to_digit(16)?)
                })
            });
            if let Some(value) = hex {
                *units = &units[count..];
                value
            } else {
                escape
            }
        }
        Some('c') => {
            if let Some(letter @ (0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a)) = peek(units, 0)
            {
                *units = &units[1..];
                letter % 32
            } else {
                *units = rest;
                0x5c
            }
        }
        Some('0'..='7') => read_legacy_octal(escape, units),
        _ => escape,
    };
    Ok(Atom::Character(point))
}

pub(crate) fn read_legacy_octal<T: Copy + Into<u32>>(first: u32, units: &mut &[T]) -> u32 {
    let mut value = first - u32::from(b'0');
    if value >= 8 {
        return first;
    }
    let more_digits = if value <= 3 { 2 } else { 1 };
    for _ in 0..more_digits {
        let Some(unit @ 0x30..=0x37) = peek(units, 0) else {
            break;
        };
        *units = &units[1..];
        value = value * 8 + unit - 0x30;
    }
    value
}
