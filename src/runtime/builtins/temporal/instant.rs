use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::ToPrimitive;

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::bigint,
    builtins::collection::define_tag, intl::iso_calendar::IsoDate, is_object, object::Prototype,
    primitive::PrimitiveHint,
};
use super::{
    Calendar,
    clock_format::Precision,
    date_difference::epoch_ns,
    duration::{Field, NS_PER_DAY, NS_PER_SECOND, new_balanced_duration, to_duration},
    parse,
    rounding::{DifferenceUnits, RoundSettings, RoundingMode, clock_round_options},
    time_zone::{Zone, format_offset},
    zoned_date_time::{ZonedDateTime, new_zoned},
};

const LIMIT: i128 = 100_000_000 * NS_PER_DAY;
const NS_PER_MILLISECOND: i128 = 1_000_000;

#[derive(Clone, Copy)]
pub(in crate::runtime) struct Instant(pub(in crate::runtime) i128);

impl Instant {
    pub(super) fn now(context: &Context) -> Self {
        let epoch = crate::runtime::builtins::date::wall_time_nanoseconds(context);
        Self(epoch.clamp(-LIMIT, LIMIT))
    }

    pub(super) fn checked(context: &Context, epoch: i128) -> Result<Self> {
        if !(-LIMIT..=LIMIT).contains(&epoch) {
            return context.range_error("epoch exceeds the Temporal.Instant limit");
        }
        Ok(Self(epoch))
    }

    pub(super) fn from_bigint(context: &mut Context, value: Value) -> Result<Self> {
        let Value::BigInt(epoch) = bigint::to_bigint(context, value)? else {
            unreachable!("ToBigInt returns a BigInt");
        };
        match epoch.to_i128() {
            Some(epoch) => Self::checked(context, epoch),
            None => context.range_error("epoch exceeds the Temporal.Instant limit"),
        }
    }

    fn from_milliseconds(context: &mut Context, value: Value) -> Result<Self> {
        let milliseconds = context.coerce_number(value)?;
        let limit = (LIMIT / NS_PER_MILLISECOND) as f64;
        if !(-limit..=limit).contains(&milliseconds) || milliseconds.fract() != 0.0 {
            return context
                .range_error("epochMilliseconds must be an integer within the Instant limit");
        }
        Ok(Self(milliseconds as i128 * NS_PER_MILLISECOND))
    }

    fn from_value(context: &mut Context, value: Value) -> Result<Self> {
        if let Some(instant) = as_instant(&value) {
            return Ok(instant);
        }
        if let Value::Object(object) = &value
            && let Some(zoned) = object.zoned_date_time_state()
        {
            return Ok(zoned.instant);
        }
        let value = if is_object(&value) {
            context.to_primitive(value, Some(PrimitiveHint::String))?
        } else {
            value
        };
        let text = match value {
            Value::String(text) => text,
            Value::Utf16String(_) => return context.range_error("invalid Temporal.Instant string"),
            _ => return context.type_error("expected a Temporal instant or an instant string"),
        };
        let Some((date, time, offset)) = parse::instant(&text) else {
            return context.range_error("invalid Temporal.Instant string");
        };
        Self::checked(context, epoch_ns(date, time) - offset)
    }

    fn round(self, context: &mut Context, options: Value) -> Result<Self> {
        let (unit, increment, mode) = clock_round_options(context, options, false)?;
        let increment = i128::from(increment) * unit.nanoseconds();
        if increment > NS_PER_DAY || NS_PER_DAY % increment != 0 {
            return context.range_error("invalid Temporal.Instant rounding increment");
        }
        Self::checked(context, mode.round_epoch(self.0, increment))
    }

    fn difference(
        self,
        context: &mut Context,
        other: Value,
        options: Value,
        since: bool,
    ) -> Result<Value> {
        let other = Self::from_value(context, other)?;
        let settings = RoundSettings::for_difference(
            context,
            options,
            since,
            DifferenceUnits::Time {
                largest: Field::Seconds,
            },
        )?;
        let rounded = settings.round_time(other.0 - self.0);
        let time = if since { -rounded } else { rounded };
        new_balanced_duration(context, [0; 4], time, settings.largest)
    }

    fn format(self, offset: Option<i128>, precision: Precision) -> Value {
        let local = self.0 + offset.unwrap_or(0);
        let date = IsoDate::from_epoch_days(local.div_euclid(NS_PER_DAY) as i64);
        let time = local.rem_euclid(NS_PER_DAY);
        let mut text = format!("{date}T");
        precision.write(&mut text, time);
        if let Some(offset) = offset {
            let offset = RoundingMode::HalfExpand.round(offset, 60 * NS_PER_SECOND);
            text.push_str(&format_offset(offset));
        } else {
            text.push('Z');
        }
        Value::String(text.into())
    }

    fn format_options(self, context: &mut Context, options: Value) -> Result<Value> {
        let (precision, mode) = Precision::read(context, options.clone())?;
        let zone = if matches!(options, Value::Undefined) {
            Value::Undefined
        } else {
            context.get(&options, "timeZone")?
        };
        let Some(precision) = precision else {
            return context.range_error("invalid Temporal.Instant smallestUnit");
        };
        let zone = if matches!(zone, Value::Undefined) {
            None
        } else {
            Some(Zone::from_value(context, zone, false)?)
        };
        let rounded = Self::checked(context, mode.round_epoch(self.0, precision.increment()))?;
        let offset = zone.map(|zone| zone.offset(rounded.0));
        Ok(rounded.format(offset, precision))
    }
}

fn as_instant(value: &Value) -> Option<Instant> {
    match value {
        Value::Object(object) => object.instant_state().copied(),
        _ => None,
    }
}

pub(super) fn new_instant(
    context: &mut Context,
    instant: Instant,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.instant_prototype().clone()));
    Ok(Value::Object(Object::instant(prototype, instant)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum InstantBuiltin {
    Constructor,
    From,
    FromEpochMilliseconds,
    FromEpochNanoseconds,
    Compare,
    EpochMilliseconds,
    EpochNanoseconds,
    Equals,
    Add,
    Subtract,
    Until,
    Since,
    Round,
    ToZonedDateTimeIso,
    ToString,
    ToJson,
    ToLocaleString,
    ValueOf,
}

impl InstantBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("Instant", 1),
            Self::From => ("from", 1),
            Self::FromEpochMilliseconds => ("fromEpochMilliseconds", 1),
            Self::FromEpochNanoseconds => ("fromEpochNanoseconds", 1),
            Self::Compare => ("compare", 2),
            Self::EpochMilliseconds => ("get epochMilliseconds", 0),
            Self::EpochNanoseconds => ("get epochNanoseconds", 0),
            Self::Equals => ("equals", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Until => ("until", 1),
            Self::Since => ("since", 1),
            Self::Round => ("round", 1),
            Self::ToZonedDateTimeIso => ("toZonedDateTimeISO", 1),
            Self::ToString => ("toString", 0),
            Self::ToJson => ("toJSON", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ValueOf => ("valueOf", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let parsed = match self {
            Self::Constructor => return context.type_error("Temporal.Instant requires new"),
            Self::ValueOf => return context.type_error("use Temporal.Instant.compare or equals"),
            Self::From => Some(Instant::from_value(context, first.clone())?),
            Self::FromEpochMilliseconds => {
                Some(Instant::from_milliseconds(context, first.clone())?)
            }
            Self::FromEpochNanoseconds => Some(Instant::from_bigint(context, first.clone())?),
            Self::Compare => {
                let left = Instant::from_value(context, first)?;
                let right = Instant::from_value(context, args.next().unwrap_or(Value::Undefined))?;
                return Ok(Value::Number(f64::from(left.0.cmp(&right.0) as i8)));
            }
            _ => None,
        };
        if let Some(instant) = parsed {
            return new_instant(context, instant, None);
        }
        let Some(instant) = as_instant(&receiver) else {
            return context.type_error("Temporal.Instant method requires an Instant receiver");
        };
        match self {
            Self::EpochMilliseconds => Ok(Value::Number(
                instant.0.div_euclid(NS_PER_MILLISECOND) as f64
            )),
            Self::EpochNanoseconds => Ok(bigint::value(BigInt::from(instant.0))),
            Self::Equals => Ok(Value::Bool(
                instant.0 == Instant::from_value(context, first)?.0,
            )),
            Self::Add | Self::Subtract => {
                let duration = to_duration(context, first)?;
                if duration.largest_field() <= Field::Days {
                    return context
                        .range_error("Temporal.Instant arithmetic only accepts time units");
                }
                let delta = duration.normalized_time();
                let epoch = instant.0
                    + if self == Self::Subtract {
                        -delta
                    } else {
                        delta
                    };
                new_instant(context, Instant::checked(context, epoch)?, None)
            }
            Self::Until | Self::Since => instant.difference(
                context,
                first,
                args.next().unwrap_or(Value::Undefined),
                self == Self::Since,
            ),
            Self::Round => {
                let rounded = instant.round(context, first)?;
                new_instant(context, rounded, None)
            }
            Self::ToZonedDateTimeIso => {
                let zone = Zone::from_value(context, first, false)?;
                new_zoned(
                    context,
                    ZonedDateTime {
                        instant,
                        zone,
                        calendar: Calendar::Iso8601,
                    },
                    None,
                )
            }
            Self::ToString => instant.format_options(context, first),
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(instant.format(None, Precision::Auto)),
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_instant(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let input = args.into_iter().next().unwrap_or(Value::Undefined);
        let instant = Instant::from_bigint(self, input)?;
        new_instant(self, instant, target)
    }

    pub(in crate::runtime) fn instant_prototype(&self) -> &Rc<Object> {
        use InstantBuiltin::*;
        self.instant_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                Equals,
                Add,
                Subtract,
                Until,
                Since,
                Round,
                ToZonedDateTimeIso,
                ToString,
                ToJson,
                ToLocaleString,
                ValueOf,
            ] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    method.name_length().0
                };
                prototype.define(name.into(), NativeFunction::instant_builtin(method), false);
            }
            for method in [EpochMilliseconds, EpochNanoseconds] {
                let name = method
                    .name_length()
                    .0
                    .strip_prefix("get ")
                    .expect("instant getter");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::instant_builtin(method),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.Instant");
            prototype
        })
    }
}
