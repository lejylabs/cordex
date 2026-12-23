//! Receive-side payloads (events/gateway-events.mdx, "Payload Structure").

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::event::Event;
use super::opcode::OpCode;

/// Outer gateway payload `{ op, d, s, t }`, parsed without parsing `d`.
///
/// Borrows from the received (decompressed) text, so parsing the envelope
/// allocates nothing; `d` stays raw JSON until it is needed.
#[derive(Debug, Deserialize)]
pub struct Envelope<'a> {
    /// Opcode.
    pub op: OpCode,
    /// Event data; `None` when missing or `null`.
    #[serde(borrow, default)]
    pub d: Option<&'a RawValue>,
    /// Sequence number; only set for dispatches.
    #[serde(default)]
    pub s: Option<u64>,
    /// Event name; only set for dispatches.
    #[serde(
        borrow,
        default,
        deserialize_with = "crate::serde_util::option_cow_str"
    )]
    pub t: Option<Cow<'a, str>>,
}

impl<'a> Envelope<'a> {
    /// Parses the envelope of one gateway message.
    pub fn parse(json: &'a str) -> serde_json::Result<Self> {
        serde_json::from_str(json)
    }

    /// Parses `d` as `T`; a missing `d` is parsed as `null`.
    pub fn data<T: Deserialize<'a>>(&self) -> serde_json::Result<T> {
        match self.d {
            Some(raw) => serde_json::from_str(raw.get()),
            None => serde_json::from_str("null"),
        }
    }
}

/// Envelope of one gateway message whose `d` is cut out **without scanning
/// it**: the cheapest way to look at `op` and `t` and drop unwanted events.
///
/// Discord sends `t`, `s` and `op` before `d`, so `d` is everything up to the
/// closing brace. Any other layout is parsed with [`Envelope`]. Because `d` is
/// not scanned, broken JSON inside it only shows up in [`RawEnvelope::event`]
/// or [`RawEnvelope::data`].
///
/// ```
/// use cordex_model::gateway::{OpCode, RawEnvelope};
///
/// let env = RawEnvelope::parse(r#"{"t":"TYPING_START","s":7,"op":0,"d":{"a":1}}"#)?;
/// assert_eq!(env.op, OpCode::Dispatch);
/// assert_eq!(env.t.as_deref(), Some("TYPING_START"));
/// # Ok::<(), serde_json::Error>(())
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub struct RawEnvelope<'a> {
    /// Opcode.
    pub op: OpCode,
    /// Sequence number; only set for dispatches.
    pub s: Option<u64>,
    /// Event name; only set for dispatches.
    pub t: Option<Cow<'a, str>>,
    /// Event data; `None` when missing or `null`.
    d: Option<&'a str>,
    /// The whole message, to parse again if `d` was cut out wrongly.
    source: &'a str,
}

impl<'a> RawEnvelope<'a> {
    /// Parses the envelope of one gateway message.
    pub fn parse(json: &'a str) -> serde_json::Result<Self> {
        if let Some(envelope) = Self::scan(json) {
            return Ok(envelope);
        }
        let envelope = Envelope::parse(json)?;
        Ok(Self {
            op: envelope.op,
            s: envelope.s,
            t: envelope.t,
            d: envelope.d.map(RawValue::get),
            source: json,
        })
    }

    /// Parses `d` as `T`; a missing `d` is parsed as `null`.
    pub fn data<T: Deserialize<'a>>(&self) -> serde_json::Result<T> {
        serde_json::from_str(self.d.unwrap_or("null"))
            .or_else(|_| Envelope::parse(self.source)?.data())
    }

    /// Builds the [`Event`] of a dispatch, see [`Event::from_dispatch`].
    pub fn event(&self) -> serde_json::Result<Event> {
        let name = self.t.as_deref().unwrap_or("");
        // A field Discord may one day add after `d` ends up in the cut-out
        // text and fails to parse; the full envelope parser handles it.
        Event::from_dispatch_str(name, self.d)
            .or_else(|_| Event::from_dispatch(name, Envelope::parse(self.source)?.d))
    }

    /// Fast path: `op`, `s` and `t` in any order, then `d` as the last field.
    /// `None` for every other layout.
    fn scan(json: &'a str) -> Option<Self> {
        let mut rest = json.trim_ascii().strip_prefix('{')?.strip_suffix('}')?;
        let (mut op, mut s, mut t) = (None, None, None);
        loop {
            let (key, tail) = rest.trim_ascii_start().strip_prefix('"')?.split_once('"')?;
            let value = tail.trim_ascii_start().strip_prefix(':')?.trim_ascii();
            if key == "d" {
                return Some(Self {
                    op: op?,
                    s: s?,
                    t: t?,
                    d: (value != "null").then_some(value),
                    source: json,
                });
            }
            let after = match key {
                "op" if op.is_none() => {
                    let (number, after) = split_number(value)?;
                    op = Some(OpCode::from(u8::try_from(number).ok()?));
                    after
                }
                "s" if s.is_none() => {
                    if let Some(after) = value.strip_prefix("null") {
                        s = Some(None);
                        after
                    } else {
                        let (number, after) = split_number(value)?;
                        s = Some(Some(number));
                        after
                    }
                }
                "t" if t.is_none() => {
                    if let Some(after) = value.strip_prefix("null") {
                        t = Some(None);
                        after
                    } else {
                        let (name, after) = value.strip_prefix('"')?.split_once('"')?;
                        // Escapes and control characters are left to serde.
                        if name.bytes().any(|b| b == b'\\' || b < b' ') {
                            return None;
                        }
                        t = Some(Some(Cow::Borrowed(name)));
                        after
                    }
                }
                _ => return None,
            };
            rest = after.trim_ascii_start().strip_prefix(',')?;
        }
    }
}

/// Leading JSON integer of `text` and what follows it.
fn split_number(text: &str) -> Option<(u64, &str)> {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = text.split_at(len);
    // JSON has no leading zeros.
    if len > 1 && digits.starts_with('0') {
        return None;
    }
    Some((digits.parse().ok()?, rest))
}

/// Opcode 10 Hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Hello {
    /// Heartbeat interval in milliseconds.
    pub heartbeat_interval: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_from_the_docs() {
        let json = r#"{"op":10,"d":{"heartbeat_interval":45000}}"#;
        let env = Envelope::parse(json).unwrap();
        assert_eq!(env.op, OpCode::Hello);
        assert_eq!(env.s, None);
        assert_eq!(env.data::<Hello>().unwrap().heartbeat_interval, 45_000);
    }

    #[test]
    fn dispatch_keeps_data_raw_and_borrows_name() {
        let json = r#"{"t":"MESSAGE_CREATE","s":42,"op":0,"d":{"id":"1","nested":[1,2]}}"#;
        let env = Envelope::parse(json).unwrap();
        assert_eq!(env.op, OpCode::Dispatch);
        assert_eq!(env.s, Some(42));
        assert!(matches!(env.t, Some(Cow::Borrowed("MESSAGE_CREATE"))));
        assert_eq!(env.d.unwrap().get(), r#"{"id":"1","nested":[1,2]}"#);
    }

    #[test]
    fn escaped_name_is_copied() {
        // `A\nC` as a JSON escape forces serde_json to unescape into a copy.
        let env = Envelope::parse("{\"op\":0,\"s\":1,\"t\":\"A\\nC\",\"d\":null}").unwrap();
        assert!(matches!(env.t, Some(Cow::Owned(ref s)) if s == "A\nC"));
    }

    #[test]
    fn null_and_bool_data() {
        let env = Envelope::parse(r#"{"op":11,"d":null,"s":null,"t":null}"#).unwrap();
        assert_eq!(env.op, OpCode::HeartbeatAck);
        assert!(env.d.is_none() && env.t.is_none());

        // Opcode 9: `d` says whether the session is resumable.
        let env = Envelope::parse(r#"{"op":9,"d":false}"#).unwrap();
        assert!(!env.data::<bool>().unwrap());
    }

    #[test]
    fn unknown_opcode_and_fields_do_not_fail() {
        let env = Envelope::parse(r#"{"op":77,"d":{},"new_field":true}"#).unwrap();
        assert_eq!(env.op, OpCode::Unknown(77));
    }

    #[test]
    fn invalid_json_is_an_error_not_a_panic() {
        for bad in ["", "{", "[]", r#"{"d":1}"#, r#"{"op":"x"}"#] {
            assert!(Envelope::parse(bad).is_err(), "{bad}");
            assert!(RawEnvelope::parse(bad).is_err(), "{bad}");
        }
    }

    /// The scanner and the serde parser must agree on every valid message.
    #[test]
    fn raw_envelope_matches_envelope() {
        for (json, scanned) in [
            (
                r#"{"t":"X","s":42,"op":0,"d":{"a":"}\"","b":[1,{}]}}"#,
                true,
            ),
            (r#"{"op":0,"t":"X","s":42,"d":[1]}"#, true),
            (
                r#"{"t":null,"s":null,"op":10,"d":{"heartbeat_interval":1}}"#,
                true,
            ),
            (r#"{"t":null,"s":null,"op":11,"d":null}"#, true),
            (r#"{"t":null,"s":null,"op":77,"d":false}"#, true),
            (
                " { \"t\" : \"X\" , \"s\" : 0 , \"op\" : 0 , \"d\" : { } } \n",
                true,
            ),
            // Left to serde: other orders, missing or unknown fields, escapes.
            (r#"{"d":{"op":9},"op":0,"s":1,"t":"X"}"#, false),
            (r#"{"op":11}"#, false),
            (r#"{"op":9,"d":true}"#, false),
            (r#"{"new":1,"t":"X","s":1,"op":0,"d":{}}"#, false),
            (r#"{"t":"A\nC","s":1,"op":0,"d":null}"#, false),
        ] {
            assert_eq!(RawEnvelope::scan(json).is_some(), scanned, "{json}");
            let (raw, full) = (
                RawEnvelope::parse(json).unwrap(),
                Envelope::parse(json).unwrap(),
            );
            assert_eq!(
                (raw.op, raw.s, &raw.t),
                (full.op, full.s, &full.t),
                "{json}"
            );
            assert_eq!(raw.d, full.d.map(RawValue::get), "{json}");
        }
        for bad in [
            r#"{"t":"X","s":01,"op":0,"d":1}"#,
            r#"{"t":"X","s":-1,"op":0,"d":1}"#,
            r#"{"t":"X","s":1,"op":300,"d":1}"#,
            r#"{"t":"X","s":1,"s":2,"op":0,"d":1}"#,
        ] {
            assert!(RawEnvelope::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn field_after_data_still_parses() {
        let json = r#"{"t":"BRAND_NEW","s":1,"op":0,"d":{"x":1},"later":[2]}"#;
        let Event::Unknown(event) = RawEnvelope::parse(json).unwrap().event().unwrap() else {
            panic!("expected an unknown event");
        };
        assert_eq!(event.data.get(), r#"{"x":1}"#);

        let json = r#"{"t":null,"s":null,"op":10,"d":{"heartbeat_interval":5},"later":2}"#;
        let env = RawEnvelope::parse(json).unwrap();
        assert_eq!(env.data::<Hello>().unwrap().heartbeat_interval, 5);
    }

    #[test]
    fn broken_data_fails_when_it_is_used() {
        for data in ["{", "{}}", "", "1 2"] {
            let json = format!(r#"{{"t":"NEW","s":1,"op":0,"d":{data}}}"#);
            let result = RawEnvelope::parse(&json).and_then(|env| env.event());
            assert!(result.is_err(), "{json}");
        }
    }
}
