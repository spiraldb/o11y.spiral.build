use std::fmt;
use std::str::FromStr;

use crate::DomainError;

/// The tag that tells a Project sink apart from the other sinks in its Project: exactly four
/// characters from `[a-z0-9]`. Its Tables are named `o11y_<signal>_<tag>`, so the intake finds
/// them from the request alone.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SinkTag(String);

impl SinkTag {
    /// The number of characters in a tag.
    pub const LEN: usize = 4;
    /// The characters a tag is drawn from.
    pub const ALPHABET: &'static [u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

    /// The tag whose characters are `ALPHABET[byte % 36]` for the first [`Self::LEN`] bytes.
    /// Fewer bytes than that is [`DomainError::Invalid`].
    pub fn from_entropy(bytes: &[u8]) -> Result<Self, DomainError> {
        if bytes.len() < Self::LEN {
            return Err(DomainError::Invalid);
        }
        Ok(Self(
            bytes[..Self::LEN]
                .iter()
                .map(|byte| char::from(Self::ALPHABET[usize::from(*byte) % Self::ALPHABET.len()]))
                .collect(),
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for SinkTag {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() == Self::LEN
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        {
            Ok(Self(value.to_owned()))
        } else {
            Err(DomainError::Invalid)
        }
    }
}

impl fmt::Display for SinkTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SinkTag {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_exactly_four_lowercase_letters_or_digits() {
        for valid in ["a1b2", "zzzz", "0000"] {
            assert_eq!(valid.parse::<SinkTag>().unwrap().as_str(), valid);
        }
        for invalid in ["", "abc", "abcde", "ABCD", "ab_d", "ab-d", "abé"] {
            assert!(invalid.parse::<SinkTag>().is_err(), "{invalid}");
        }
        let tag = SinkTag::from_entropy(&[0, 35, 36, 255]).unwrap();
        assert_eq!(tag.as_str(), "a9ad");
        assert!(SinkTag::from_entropy(&[1, 2, 3]).is_err());
    }
}
