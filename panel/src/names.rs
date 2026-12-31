//! The names of accounts, apps and machines. An id in the vault is two of them with a dot between.

use laravel::validation::{Field, RuleError, ValidationRule};
use serde::Deserialize;

pub fn is_name(text: &str) -> bool {
    let allowed = |letter: u8| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == b'-';
    (1..=64).contains(&text.len()) && !text.starts_with('-') && text.bytes().all(allowed)
}

/// A name in an address of the panel. Any other text is a page that does not exist.
#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(pub String);

impl TryFrom<String> for Name {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if is_name(&text) {
            Ok(Self(text))
        } else {
            Err("not a name")
        }
    }
}

/// The id of an upload, as the vault makes it.
#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct UploadId(pub String);

impl TryFrom<String> for UploadId {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.len() == 64 && text.bytes().all(|letter| letter.is_ascii_hexdigit()) {
            Ok(Self(text))
        } else {
            Err("not an upload")
        }
    }
}

/// The same in a form.
pub struct IsName;

impl ValidationRule for IsName {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        match field.value.and_then(|value| value.as_str()) {
            Some(text) if is_name(text) => Ok(()),
            _ => Err(field.reject("The :attribute may have the letters a to z, digits and dashes, up to 64 in all.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_leave_its_place_in_an_id_or_an_address() {
        for good in ["alex", "web-1", "7", &"a".repeat(64)] {
            assert!(is_name(good), "{good}");
        }
        for bad in [
            "",
            "-a",
            "Alex",
            "a.b",
            "a/b",
            "../x",
            "a b",
            "é",
            "a\n",
            "a?b",
            "a%2f",
            &"a".repeat(65),
        ] {
            assert!(!is_name(bad), "{bad}");
        }
    }
}
