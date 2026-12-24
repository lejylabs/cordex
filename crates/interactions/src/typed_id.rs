//! Typed `custom_id`s: a struct in, a struct out.
//!
//! The values live in the `custom_id` itself (`"ban:123:7"`), so buttons keep
//! working after a restart without any stored state. Derive [`CustomId`] with
//! the `macros` feature or implement it by hand.
//!
//! The values are readable by anyone who can see the message. Use
//! [`CustomIdSigner`](crate::CustomIdSigner) when they must not be tampered with.

use cordex_model::id::Id;

use crate::custom_id::{CustomIdError, MAX_CUSTOM_ID_LEN};

/// Struct stored in the `custom_id` of a button, select menu or modal.
///
/// ```
/// use cordex_interactions::{CustomId, CustomIdField};
/// use cordex_model::id::UserId;
///
/// // With the `macros` feature:
/// // #[derive(CustomId)]
/// // #[custom_id(prefix = "ban")]
/// struct Ban {
///     user: UserId,
///     days: u8,
/// }
///
/// impl CustomId for Ban {
///     const PREFIX: &'static str = "ban";
///
///     fn to_fields(&self) -> Vec<String> {
///         vec![self.user.to_field(), self.days.to_field()]
///     }
///
///     fn from_fields(fields: &[&str]) -> Option<Self> {
///         let [user, days] = fields else { return None };
///         Some(Self {
///             user: CustomIdField::from_field(user)?,
///             days: CustomIdField::from_field(days)?,
///         })
///     }
/// }
///
/// let user = UserId::new(42).unwrap();
/// let id = Ban { user, days: 7 }.to_custom_id()?;
/// assert_eq!(id, "ban:42:7");
/// assert_eq!(Ban::from_custom_id(&id)?.days, 7);
/// # Ok::<(), cordex_interactions::CustomIdError>(())
/// ```
pub trait CustomId: Sized {
    /// Text before the first field. Must be unique among the bot's handlers
    /// and stay the same while old messages should keep working.
    const PREFIX: &'static str;

    /// Encoded fields in order (see [`CustomIdField::to_field`]).
    fn to_fields(&self) -> Vec<String>;

    /// Read the fields back; `None` if their number or content is wrong.
    fn from_fields(fields: &[&str]) -> Option<Self>;

    /// Build the `custom_id`. Fails when it is longer than Discord's 100
    /// characters.
    fn to_custom_id(&self) -> Result<String, CustomIdError> {
        let mut out = Self::PREFIX.to_owned();
        for field in self.to_fields() {
            out.push(':');
            out.push_str(&field);
        }
        let len = out.chars().count();
        if len > MAX_CUSTOM_ID_LEN {
            return Err(CustomIdError::TooLong { len });
        }
        Ok(out)
    }

    /// Read a `custom_id` built by [`to_custom_id`](Self::to_custom_id).
    fn from_custom_id(raw: &str) -> Result<Self, CustomIdError> {
        let rest = raw
            .strip_prefix(Self::PREFIX)
            .ok_or(CustomIdError::Malformed)?;
        let fields: Vec<&str> = if rest.is_empty() {
            Vec::new()
        } else {
            rest.strip_prefix(':')
                .ok_or(CustomIdError::Malformed)?
                .split(':')
                .collect()
        };
        Self::from_fields(&fields).ok_or(CustomIdError::Malformed)
    }
}

/// Value usable as a field of a [`CustomId`].
///
/// Implemented for integers, `bool`, `String`, IDs and `Option` of these.
/// The encoded text must not contain `:`.
pub trait CustomIdField: Sized {
    /// Encode without `:`.
    fn to_field(&self) -> String;
    /// Decode; `None` if the text is not valid for this type.
    fn from_field(raw: &str) -> Option<Self>;
}

macro_rules! int_fields {
    ($($ty:ty),+) => {$(
        impl CustomIdField for $ty {
            fn to_field(&self) -> String {
                self.to_string()
            }
            fn from_field(raw: &str) -> Option<Self> {
                raw.parse().ok()
            }
        }
    )+};
}

int_fields!(u8, u16, u32, u64, i8, i16, i32, i64);

impl CustomIdField for bool {
    fn to_field(&self) -> String {
        if *self { "1" } else { "0" }.to_owned()
    }

    fn from_field(raw: &str) -> Option<Self> {
        match raw {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }
}

/// `:` and `%` are escaped as `%3A` and `%25`.
impl CustomIdField for String {
    fn to_field(&self) -> String {
        self.replace('%', "%25").replace(':', "%3A")
    }

    fn from_field(raw: &str) -> Option<Self> {
        Some(raw.replace("%3A", ":").replace("%25", "%"))
    }
}

impl<T> CustomIdField for Id<T> {
    fn to_field(&self) -> String {
        self.get().to_string()
    }

    fn from_field(raw: &str) -> Option<Self> {
        raw.parse().ok()
    }
}

/// `None` is empty, `Some` starts with `+` (so `Some("")` stays distinct).
impl<T: CustomIdField> CustomIdField for Option<T> {
    fn to_field(&self) -> String {
        self.as_ref()
            .map_or_else(String::new, |v| format!("+{}", v.to_field()))
    }

    fn from_field(raw: &str) -> Option<Self> {
        if raw.is_empty() {
            return Some(None);
        }
        T::from_field(raw.strip_prefix('+')?).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T: CustomIdField + PartialEq + std::fmt::Debug>(value: &T) {
        let field = value.to_field();
        assert!(!field.contains(':'), "{field}");
        assert_eq!(T::from_field(&field).as_ref(), Some(value));
    }

    #[test]
    fn fields_survive_a_round_trip() {
        for text in ["", "a:b", "%3A", "%253A:%", "ü ✅"] {
            round_trip(&text.to_owned());
            round_trip(&Some(text.to_owned()));
        }
        round_trip(&None::<String>);
        round_trip(&i64::MIN);
        round_trip(&Some(-5_i8));
        round_trip(&true);
        assert_eq!(bool::from_field("true"), None);
        assert_eq!(u8::from_field("256"), None);
        assert_eq!(Option::<u8>::from_field("5"), None);
    }

    struct Note(String);
    impl CustomId for Note {
        const PREFIX: &'static str = "note";
        fn to_fields(&self) -> Vec<String> {
            vec![self.0.to_field()]
        }
        fn from_fields(fields: &[&str]) -> Option<Self> {
            let [text] = fields else { return None };
            CustomIdField::from_field(text).map(Self)
        }
    }

    #[test]
    fn limits_and_foreign_ids_are_errors() {
        assert_eq!(
            Note("ü".repeat(95)).to_custom_id().unwrap().chars().count(),
            100
        );
        assert_eq!(
            Note("x".repeat(96)).to_custom_id(),
            Err(CustomIdError::TooLong { len: 101 })
        );
        for bad in ["note", "notes:x", "other:x", "note:a:b", ""] {
            assert!(Note::from_custom_id(bad).is_err(), "{bad}");
        }
        assert_eq!(Note::from_custom_id("note:").unwrap().0, "");
    }
}
