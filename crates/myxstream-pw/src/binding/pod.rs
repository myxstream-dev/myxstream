//! SPA pod encoding for `Props` writes and decoding of `Props`/`Latency`
//! params. Pure functions over byte buffers; no `PipeWire` connection.

use std::io::Cursor;

use libspa::pod::deserialize::PodDeserializer;
use libspa::pod::serialize::PodSerializer;
use libspa::pod::{Object, Property, Value, ValueArray};
use libspa::sys;
use libspa::utils::Id;

use crate::control::event::{LatencyParam, PropsParam, PropsWrite};

/// Serialise a `Props` write. `None` only if the serializer fails, which it
/// does not for these shapes; the caller reports it as a write error.
pub(crate) fn encode_props(write: &PropsWrite) -> Option<Vec<u8>> {
    let properties = match write {
        // `{ volume: 1.0, channelVolumes: [ L, R ] }`.
        PropsWrite::StreamGain { left, right } => vec![
            Property::new(sys::SPA_PROP_volume, Value::Float(1.0)),
            Property::new(
                sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(vec![*left, *right])),
            ),
        ],
        // `{ params = [ "name" value … ] }`, in order.
        PropsWrite::Controls(controls) => {
            let mut fields = Vec::with_capacity(controls.len().saturating_mul(2));
            for (name, value) in controls {
                // clone: the pod value owns its text.
                fields.push(Value::String(name.clone()));
                fields.push(Value::Float(*value));
            }
            vec![Property::new(sys::SPA_PROP_params, Value::Struct(fields))]
        }
    };
    let object = Value::Object(Object {
        type_: sys::SPA_TYPE_OBJECT_Props,
        id: sys::SPA_PARAM_Props,
        properties,
    });
    PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .ok()
        .map(|(cursor, _)| cursor.into_inner())
}

fn object(bytes: &[u8]) -> Option<Object> {
    match PodDeserializer::deserialize_any_from(bytes) {
        Ok((_, Value::Object(object))) => Some(object),
        _ => None,
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(f64::from(*value)),
        Value::Double(value) => Some(*value),
        Value::Int(value) => Some(f64::from(*value)),
        #[expect(
            clippy::cast_precision_loss,
            reason = "control values read back as 64-bit integers are small"
        )]
        Value::Long(value) => Some(*value as f64),
        Value::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Decode a `Props` param. Unknown properties are ignored.
pub(crate) fn decode_props(bytes: &[u8]) -> Option<PropsParam> {
    let object = object(bytes)?;
    if object.type_ != sys::SPA_TYPE_OBJECT_Props {
        return None;
    }
    let mut param = PropsParam::default();
    for property in object.properties {
        match (property.key, property.value) {
            (sys::SPA_PROP_volume, Value::Float(volume)) => param.volume = Some(volume),
            (sys::SPA_PROP_mute, Value::Bool(mute)) => param.mute = Some(mute),
            (sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(volumes))) => {
                param.channel_volumes = Some(volumes);
            }
            (sys::SPA_PROP_params, Value::Struct(fields)) => {
                let mut fields = fields.into_iter();
                while let (Some(name), Some(value)) = (fields.next(), fields.next()) {
                    if let (Value::String(name), Some(value)) = (name, number(&value)) {
                        param.params.push((name, value));
                    }
                }
            }
            _ => {}
        }
    }
    Some(param)
}

/// Decode a `Latency` param; `None` unless every component is
/// present with its expected type (`Float` quanta, `Int` rates, `Long` ns).
pub(crate) fn decode_latency(bytes: &[u8]) -> Option<LatencyParam> {
    let object = object(bytes)?;
    if object.type_ != sys::SPA_TYPE_OBJECT_ParamLatency {
        return None;
    }
    let mut direction = None;
    let mut values: [Option<f64>; 6] = [None; 6];
    for property in object.properties {
        let slot = match property.key {
            sys::SPA_PARAM_LATENCY_direction => {
                if let Value::Id(Id(id)) = property.value {
                    direction = Some(id);
                }
                continue;
            }
            sys::SPA_PARAM_LATENCY_minQuantum => 0,
            sys::SPA_PARAM_LATENCY_maxQuantum => 1,
            sys::SPA_PARAM_LATENCY_minRate => 2,
            sys::SPA_PARAM_LATENCY_maxRate => 3,
            sys::SPA_PARAM_LATENCY_minNs => 4,
            sys::SPA_PARAM_LATENCY_maxNs => 5,
            _ => continue,
        };
        let value = match (slot, property.value) {
            (0 | 1, Value::Float(value)) => f64::from(value),
            (2 | 3, Value::Int(value)) => f64::from(value),
            #[expect(
                clippy::cast_precision_loss,
                reason = "latency nanoseconds are far below 2^53"
            )]
            (4 | 5, Value::Long(value)) => value as f64,
            _ => return None,
        };
        if let Some(entry) = values.get_mut(slot) {
            *entry = Some(value);
        }
    }
    let [
        Some(min_quantum),
        Some(max_quantum),
        Some(min_rate),
        Some(max_rate),
        Some(min_ns),
        Some(max_ns),
    ] = values
    else {
        return None;
    };
    Some(LatencyParam {
        input: direction? == sys::SPA_DIRECTION_INPUT,
        min_quantum,
        max_quantum,
        min_rate,
        max_rate,
        min_ns,
        max_ns,
    })
}

#[cfg(test)]
#[path = "tests/pod.rs"]
mod tests;
