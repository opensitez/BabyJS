use std::rc::Rc;

use chrono_tz::Tz;

use crate::runtime::{Context, Object, Result, Value, builtins::collection::define_tag};
use super::{
    Calendar,
    instant::{Instant, new_instant},
    plain_date::new_date,
    plain_date_time::new_date_time,
    plain_time::new_time,
    time_zone::Zone,
    zoned_date_time::{ZonedDateTime, new_zoned},
};

// BabyJS's Date also uses UTC as its default local time zone.
const LOCAL_ZONE: Zone = Zone::Named(Tz::UTC);

#[derive(Clone, Copy)]
enum Method {
    TimeZoneId,
    Instant,
    PlainDateTime,
    ZonedDateTime,
    PlainDate,
    PlainTime,
}

impl Method {
    fn call(self, context: &mut Context, zone: Value) -> Result<Value> {
        match self {
            Self::TimeZoneId => return Ok(Value::String(LOCAL_ZONE.identifier().into())),
            Self::Instant => {
                let instant = Instant::now(context);
                return new_instant(context, instant, None);
            }
            _ => {}
        }
        let zone = match zone {
            Value::Undefined => LOCAL_ZONE,
            value => Zone::from_value(context, value, false)?,
        };
        let zoned = ZonedDateTime {
            instant: Instant::now(context),
            zone,
            calendar: Calendar::Iso8601,
        };
        match self {
            Self::PlainDateTime => new_date_time(context, zoned.local(), None),
            Self::ZonedDateTime => new_zoned(context, zoned, None),
            Self::PlainDate => new_date(context, zoned.local().date, None),
            Self::PlainTime => new_time(context, zoned.local().time, None),
            _ => unreachable!("zone-independent methods return above"),
        }
    }
}

pub(super) fn object(context: &Context) -> Rc<Object> {
    let now = context.ordinary_object();
    for (name, method) in [
        ("timeZoneId", Method::TimeZoneId),
        ("instant", Method::Instant),
        ("plainDateTimeISO", Method::PlainDateTime),
        ("zonedDateTimeISO", Method::ZonedDateTime),
        ("plainDateISO", Method::PlainDate),
        ("plainTimeISO", Method::PlainTime),
    ] {
        let realm = context.host_function_realm();
        let builtin = context.host_function(name, 0, move |context, _, args| {
            let input = args.into_iter().next().unwrap_or(Value::Undefined);
            if let Some(realm) = &realm {
                context.with_host_realm(realm, |context| method.call(context, input))
            } else {
                method.call(context, input)
            }
        });
        now.define(name.into(), builtin, false);
    }
    define_tag(&now, "Temporal.Now");
    now
}
