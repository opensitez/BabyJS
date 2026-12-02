use std::{
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::Vm;

use crate::runtime::{
    Context, ErrorKind, NativeFunction, Object, Result, Symbol, Value, is_object,
    object::{PropertyDescriptor, Prototype},
    primitive::PrimitiveHint,
};

const DAY: i64 = 86_400_000;
const LIMIT: f64 = 8_640_000_000_000_000.0;
const SCALE: [i64; 4] = [3_600_000, 60_000, 1_000, 1];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const GETTERS: [[&str; 2]; 8] = [
    ["getFullYear", "getUTCFullYear"],
    ["getMonth", "getUTCMonth"],
    ["getDate", "getUTCDate"],
    ["getHours", "getUTCHours"],
    ["getMinutes", "getUTCMinutes"],
    ["getSeconds", "getUTCSeconds"],
    ["getMilliseconds", "getUTCMilliseconds"],
    ["getDay", "getUTCDay"],
];
const SETTERS: [[&str; 2]; 7] = [
    ["setFullYear", "setUTCFullYear"],
    ["setMonth", "setUTCMonth"],
    ["setDate", "setUTCDate"],
    ["setHours", "setUTCHours"],
    ["setMinutes", "setUTCMinutes"],
    ["setSeconds", "setUTCSeconds"],
    ["setMilliseconds", "setUTCMilliseconds"],
];
const SET_LENGTHS: [u8; 7] = [3, 2, 1, 4, 3, 2, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::runtime) enum DateBuiltin {
    Constructor,
    Now,
    Parse,
    Utc,
    Get(usize, bool),
    Set(usize, bool),
    ValueOf,
    GetTime,
    SetTime,
    GetYear,
    SetYear,
    GetTimezoneOffset,
    Iso,
    ToTemporalInstant,
    Json,
    String,
    DateString,
    TimeString,
    UtcString,
    LocaleString,
    LocaleDateString,
    LocaleTimeString,
    ToPrimitive,
}

impl DateBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        use DateBuiltin::*;
        match self {
            Constructor => ("Date", 7),
            Now => ("now", 0),
            Parse => ("parse", 1),
            Utc => ("UTC", 7),
            Get(field, utc) => (GETTERS[field][usize::from(utc)], 0),
            Set(field, utc) => (SETTERS[field][usize::from(utc)], SET_LENGTHS[field]),
            ValueOf => ("valueOf", 0),
            GetTime => ("getTime", 0),
            SetTime => ("setTime", 1),
            GetYear => ("getYear", 0),
            SetYear => ("setYear", 1),
            GetTimezoneOffset => ("getTimezoneOffset", 0),
            Iso => ("toISOString", 0),
            ToTemporalInstant => ("toTemporalInstant", 0),
            Json => ("toJSON", 1),
            String => ("toString", 0),
            DateString => ("toDateString", 0),
            TimeString => ("toTimeString", 0),
            UtcString => ("toUTCString", 0),
            LocaleString => ("toLocaleString", 0),
            LocaleDateString => ("toLocaleDateString", 0),
            LocaleTimeString => ("toLocaleTimeString", 0),
            ToPrimitive => ("[Symbol.toPrimitive]", 1),
        }
    }

    pub(in crate::runtime) fn call(self, cx: &mut Context, receiver: Value, args: Vec<Value>) -> Result<Value> {
        use DateBuiltin::*;
        let mut args = args.into_iter();
        let number = match self {
            Constructor => return Ok(format_date(now(cx), String)),
            Now => now(cx),
            Parse => {
                let value = cx.coerce_string(args.next().unwrap_or(Value::Undefined))?;
                parse(&value)
            }
            Utc => {
                let mut fields = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
                for (field, arg) in fields.iter_mut().zip(args) {
                    *field = cx.coerce_number(arg)?;
                }
                fields[0] = adjust_year(fields[0]);
                time_clip(compose(fields))
            }
            ToPrimitive => {
                if !is_object(&receiver) {
                    return cx.type_error("Date coercion requires an object");
                }
                let arg = args.next().unwrap_or(Value::Undefined);
                let hint = match crate::runtime::string_units(&arg) {
                    Some(hint) if hint.clone().eq("number".encode_utf16()) => PrimitiveHint::Number,
                    Some(hint)
                        if hint.clone().eq("string".encode_utf16())
                            || hint.clone().eq("default".encode_utf16()) =>
                    {
                        PrimitiveHint::String
                    }
                    _ => return cx.type_error("invalid Date conversion hint"),
                };
                return cx.ordinary_to_primitive(receiver, Some(hint));
            }
            Json => {
                let object = crate::runtime::builtins::reflection::to_object(cx, receiver)?;
                let value = cx.to_primitive(object.clone(), Some(PrimitiveHint::Number))?;
                if matches!(value, Value::Number(number) if !number.is_finite()) {
                    return Ok(Value::Null);
                }
                let iso = cx.get(&object, "toISOString")?;
                return Vm::call(cx, &iso, object, Vec::new());
            }
            _ => {
                let Value::Object(object) = receiver else {
                    return cx.type_error("Date method requires a Date");
                };
                let Some(slot) = object.date_value() else {
                    return cx.type_error("Date method requires a Date");
                };
                let value = slot.get();
                match self {
                    SetTime => {
                        let new =
                            time_clip(cx.coerce_number(args.next().unwrap_or(Value::Undefined))?);
                        slot.set(new);
                        new
                    }
                    Set(field, _) => {
                        let mut fields =
                            parts(if value.is_nan() { 0.0 } else { value }).map(|part| part as f64);
                        fields[field] =
                            cx.coerce_number(args.next().unwrap_or(Value::Undefined))?;
                        let end = field + usize::from(SET_LENGTHS[field]);
                        for (component, arg) in fields[field + 1..end].iter_mut().zip(args) {
                            *component = cx.coerce_number(arg)?;
                        }
                        if value.is_nan() && field != 0 {
                            return Ok(Value::Number(f64::NAN));
                        }
                        let new = time_clip(compose(fields));
                        slot.set(new);
                        new
                    }
                    SetYear => {
                        let year = cx.coerce_number(args.next().unwrap_or(Value::Undefined))?;
                        let mut fields =
                            parts(if value.is_nan() { 0.0 } else { value }).map(|part| part as f64);
                        fields[0] = adjust_year(year);
                        let new = time_clip(compose(fields));
                        slot.set(new);
                        new
                    }
                    Iso if value.is_nan() => {
                        return Err(crate::Control::Throw(
                            cx.error_value(ErrorKind::Range, "invalid Date value"),
                        ));
                    }
                    ToTemporalInstant => {
                        return crate::runtime::builtins::temporal::InstantBuiltin::FromEpochMilliseconds.call(
                            cx,
                            Value::Undefined,
                            vec![Value::Number(value)],
                        );
                    }
                    LocaleString | LocaleDateString | LocaleTimeString => {
                        use crate::runtime::intl::date_time_format::Defaults;
                        let defaults = match self {
                            LocaleString => Defaults::Both,
                            LocaleDateString => Defaults::Date,
                            LocaleTimeString => Defaults::Time,
                            _ => unreachable!(),
                        };
                        return cx.format_date_locale(value, args.collect(), defaults);
                    }
                    Iso | String | DateString | TimeString | UtcString => {
                        return Ok(format_date(value, self));
                    }
                    _ if value.is_nan() => f64::NAN,
                    ValueOf | GetTime => value,
                    Get(7, _) => weekday(value) as f64,
                    Get(field, _) => parts(value)[field] as f64,
                    GetYear => (parts(value)[0] - 1900) as f64,
                    GetTimezoneOffset => 0.0,
                    _ => unreachable!("Date static method handled before checking receiver"),
                }
            }
        };
        Ok(Value::Number(number))
    }
}

impl Context {
    pub(in crate::runtime) fn date_prototype(&self) -> &Rc<Object> {
        self.date_prototype.get_or_init(|| {
            use DateBuiltin::*;
            let proto = self.ordinary_object();
            let methods = [
                ValueOf,
                GetTime,
                SetTime,
                GetYear,
                SetYear,
                GetTimezoneOffset,
                Iso,
                ToTemporalInstant,
                Json,
                String,
                DateString,
                TimeString,
                UtcString,
                LocaleString,
                LocaleDateString,
                LocaleTimeString,
            ];
            for method in methods
                .into_iter()
                .chain((0..GETTERS.len()).flat_map(|field| [Get(field, false), Get(field, true)]))
                .chain((0..SETTERS.len()).flat_map(|field| [Set(field, false), Set(field, true)]))
            {
                proto.define(
                    method.name_length().0.into(),
                    NativeFunction::date_builtin(method),
                    false,
                );
            }
            proto.define(
                "constructor".into(),
                NativeFunction::date_builtin(Constructor),
                false,
            );
            proto.define(
                "toGMTString".into(),
                NativeFunction::date_builtin(UtcString),
                false,
            );
            let installed = proto.apply_symbol_descriptor(
                Symbol::to_primitive(),
                PropertyDescriptor {
                    value: Some(NativeFunction::date_builtin(ToPrimitive)),
                    writable: Some(false),
                    enumerable: Some(false),
                    configurable: Some(true),
                    ..Default::default()
                },
                true,
            );
            debug_assert!(installed);
            proto
        })
    }

    pub(in crate::runtime) fn construct_date(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let value = match args.len() {
            0 => now(self),
            1 => {
                let value = args.into_iter().next().unwrap();
                if let Value::Object(object) = &value
                    && let Some(date) = object.date_value()
                {
                    date.get()
                } else {
                    match self.to_primitive(value, None)? {
                        Value::String(text) => parse(&text),
                        Value::Utf16String(text) => parse(&String::from_utf16_lossy(&text)),
                        value => time_clip(self.coerce_number(value)?),
                    }
                }
            }
            _ => {
                let mut fields = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
                for (field, arg) in fields.iter_mut().zip(args) {
                    *field = self.coerce_number(arg)?;
                }
                fields[0] = adjust_year(fields[0]);
                time_clip(compose(fields))
            }
        };
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.date_prototype().clone())
        })?;
        Ok(Value::Object(Object::date(prototype, value)))
    }
}

fn adjust_year(year: f64) -> f64 {
    let year = year.trunc();
    if (0.0..=99.0).contains(&year) {
        year + 1900.0
    } else {
        year
    }
}

fn time_clip(time: f64) -> f64 {
    if time.abs() <= LIMIT {
        time.trunc() + 0.0
    } else {
        f64::NAN
    }
}

fn now(context: &Context) -> f64 {
    wall_time_nanoseconds(context).div_euclid(1_000_000) as f64
}

pub(in crate::runtime) fn wall_time_nanoseconds(context: &Context) -> i128 {
    if let Some(time) = context.wall_time_millis {
        return i128::from(time) * 1_000_000;
    }
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    }
}

// Proleptic Gregorian calculation, using March as the first month of each year.
fn first_of_month(year: f64, month: i64) -> f64 {
    let year = year - f64::from(month <= 2);
    let era = (year / 400.0).floor();
    let year_of_era = year - era * 400.0;
    let march_month = if month <= 2 { month + 9 } else { month - 3 };
    let day_of_year = (153 * march_month + 2) / 5;
    let day_of_era = year_of_era * 365.0 + (year_of_era / 4.0).floor()
        - (year_of_era / 100.0).floor()
        + day_of_year as f64;
    era * 146_097.0 + day_of_era - 719_468.0
}

fn compose(fields: [f64; 7]) -> f64 {
    if fields.iter().any(|field| !field.is_finite()) {
        return f64::NAN;
    }
    let [year, month, date, hour, minute, second, millisecond] = fields.map(f64::trunc);
    let year = year + (month / 12.0).floor();
    let month = month.rem_euclid(12.0) as i64 + 1;
    let time = hour * 3_600_000.0 + minute * 60_000.0 + second * 1_000.0 + millisecond;
    (first_of_month(year, month) + date - 1.0) * DAY as f64 + time
}

fn parts(time: f64) -> [i64; 7] {
    let time = time as i64;
    let crate::runtime::intl::iso_calendar::IsoDate {
        year,
        month,
        day: date,
    } = crate::runtime::intl::iso_calendar::IsoDate::from_epoch_days(time.div_euclid(DAY));
    let within_day = time.rem_euclid(DAY);
    let [h, m, s, ms] = SCALE.map(|scale| within_day / scale);
    [year, month - 1, date, h, m % 60, s % 60, ms % 1000]
}

fn weekday(time: f64) -> usize {
    ((time as i64).div_euclid(DAY) + 4).rem_euclid(7) as usize
}

fn digits(input: &mut &[u8], count: usize) -> Option<i64> {
    let part = input.get(..count)?;
    if !part.iter().all(u8::is_ascii_digit) {
        return None;
    }
    *input = &input[count..];
    Some(
        part.iter()
            .fold(0, |value, digit| value * 10 + i64::from(*digit - b'0')),
    )
}

fn consume(input: &mut &[u8], delimiter: u8) -> bool {
    if let Some(rest) = input.strip_prefix(&[delimiter]) {
        *input = rest;
        true
    } else {
        false
    }
}

fn date_field(input: &mut &[u8], space_separated: bool) -> Option<i64> {
    let width = if space_separated && !input.get(1).is_some_and(u8::is_ascii_digit) {
        1
    } else {
        2
    };
    digits(input, width)
}

fn parse_iso(mut input: &[u8]) -> Option<f64> {
    // Space-separated database timestamps also commonly use unpadded fields.
    let space_separated = input.contains(&b' ');
    let year = if consume(&mut input, b'-') {
        let year = digits(&mut input, 6)?;
        if year == 0 {
            return None;
        }
        -year
    } else if consume(&mut input, b'+') {
        digits(&mut input, 6)?
    } else {
        digits(&mut input, 4)?
    };
    let mut month = 1;
    let mut day = 1;
    if consume(&mut input, b'-') {
        month = date_field(&mut input, space_separated)?;
        if consume(&mut input, b'-') {
            day = date_field(&mut input, space_separated)?;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (mut hour, mut minute, mut second, mut ms, mut offset) = (0, 0, 0, 0, 0);
    if consume(&mut input, b'T') || consume(&mut input, b't') || consume(&mut input, b' ') {
        hour = date_field(&mut input, space_separated)?;
        if !consume(&mut input, b':') {
            return None;
        }
        minute = date_field(&mut input, space_separated)?;
        let mut past_midnight = false;
        if consume(&mut input, b':') {
            second = date_field(&mut input, space_separated)?;
            if consume(&mut input, b'.') {
                let length = input
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
                if length == 0 {
                    return None;
                }
                let (fraction, rest) = input.split_at(length);
                input = rest;
                for (&digit, scale) in fraction.iter().zip([100, 10, 1]) {
                    ms += i64::from(digit - b'0') * scale;
                }
                if hour == 24 {
                    past_midnight = ms != 0
                        || (!space_separated && fraction.iter().any(|&digit| digit != b'0'));
                }
            }
        }
        if hour > 24
            || minute > 59
            || second > 59
            || (hour == 24 && (minute != 0 || second != 0 || past_midnight))
        {
            return None;
        }
        if !consume(&mut input, b'Z')
            && !consume(&mut input, b'z')
            && matches!(input.first(), Some(b'+' | b'-'))
        {
            let sign = if consume(&mut input, b'-') {
                -1
            } else {
                consume(&mut input, b'+');
                1
            };
            let hours = digits(&mut input, 2)?;
            let minutes = if space_separated && input.is_empty() {
                0
            } else {
                consume(&mut input, b':');
                digits(&mut input, 2)?
            };
            if hours > 23 || minutes > 59 {
                return None;
            }
            offset = sign * (hours * 60 + minutes);
        }
    }
    if !input.is_empty() {
        return None;
    }
    Some(time_clip(
        compose([year, month - 1, day, hour, minute, second, ms].map(|n| n as f64))
            - offset as f64 * 60_000.0,
    ))
}

fn parse(text: &str) -> f64 {
    parse_iso(text.as_bytes())
        .or_else(|| parse_date_string(text))
        .unwrap_or(f64::NAN)
}

fn parse_date_string(text: &str) -> Option<f64> {
    let mut tokens = text.split_ascii_whitespace();
    let weekday = tokens.next()?.trim_end_matches(',');
    if !WEEKDAYS.contains(&weekday) {
        return None;
    }
    let first = tokens.next()?;
    let second = tokens.next()?;
    let (month, day) = if first.as_bytes().first()?.is_ascii_digit() {
        (second, first)
    } else {
        (first, second)
    };
    let month = MONTHS.iter().position(|name| *name == month)?;
    let day = day.parse::<i64>().ok()?;
    let year = tokens.next()?.parse::<i64>().ok()?;
    let mut time = tokens.next()?.split(':');
    let hour = time.next()?.parse::<i64>().ok()?;
    let minute = time.next()?.parse::<i64>().ok()?;
    let second = time.next()?.parse::<i64>().ok()?;
    if time.next().is_some()
        || !matches!(tokens.next()?, "GMT" | "GMT+0000")
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    Some(time_clip(compose(
        [year, month as i64, day, hour, minute, second, 0].map(|n| n as f64),
    )))
}

fn format_date(time: f64, format: DateBuiltin) -> Value {
    use DateBuiltin::*;
    if time.is_nan() {
        return Value::String("Invalid Date".into());
    }
    let [year, month, day, h, m, s, ms] = parts(time);
    let month_name = MONTHS[month as usize];
    let weekday = WEEKDAYS[weekday(time)];
    let clock = format!("{h:02}:{m:02}:{s:02}");
    let display_year = if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{year:04}")
    };
    let rendered = match format {
        Iso => {
            let year = if !(0..=9999).contains(&year) {
                format!(
                    "{}{abs:06}",
                    if year < 0 { '-' } else { '+' },
                    abs = year.abs()
                )
            } else {
                display_year
            };
            format!("{year}-{:02}-{day:02}T{clock}.{ms:03}Z", month + 1)
        }
        DateString | LocaleDateString => format!("{weekday} {month_name} {day:02} {display_year}"),
        TimeString | LocaleTimeString => format!("{clock} GMT+0000 (Coordinated Universal Time)"),
        UtcString => format!("{weekday}, {day:02} {month_name} {display_year} {clock} GMT"),
        _ => format!(
            "{weekday} {month_name} {day:02} {display_year} {clock} GMT+0000 (Coordinated Universal Time)"
        ),
    };
    Value::String(rendered.into())
}
