//! Immutable definitions for native resource-string columns in the logs projection.
use std::collections::HashSet;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::DomainError;

/// The initial logs processor, retained for configurations with no promotions.
pub const LOGS_PROCESSOR_V1: Uuid = Uuid::from_u128(0xb9e49b4135794f4ca272d580a9562e03);
pub const MAX_RESOURCE_STRING_PROMOTIONS: usize = 16;

/// A resource attribute copied as a string into one nullable native logs column.
/// The immutable sink revision owns this definition; Table field metadata does not.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceStringPromotion {
    pub column_name: String,
    pub attribute_key: String,
}

/// Validate the reserved column namespace and exact, case-sensitive attribute keys.
pub fn validate_resource_string_promotions(
    values: &[ResourceStringPromotion],
) -> Result<(), DomainError> {
    if values.len() > MAX_RESOURCE_STRING_PROMOTIONS {
        return Err(DomainError::Invalid);
    }
    let mut columns = HashSet::new();
    let mut keys = HashSet::new();
    for value in values {
        let suffix = value
            .column_name
            .strip_prefix("attr_")
            .ok_or(DomainError::Invalid)?;
        if value.column_name.len() > 64
            || !suffix
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_lowercase)
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || value.attribute_key.is_empty()
            || value.attribute_key.len() > 1024
            || !columns.insert(&value.column_name)
            || !keys.insert(&value.attribute_key)
        {
            return Err(DomainError::Invalid);
        }
    }
    Ok(())
}

/// Content-stable RFC UUIDv8 identity of the logs processor and these definitions.
/// Input order is irrelevant. SHA-256 covers a domain tag, count and sorted UTF-8 byte
/// strings, each prefixed by its unsigned 64-bit big-endian byte length. No credentials enter it.
pub fn logs_processor_revision(values: &[ResourceStringPromotion]) -> Result<Uuid, DomainError> {
    validate_resource_string_promotions(values)?;
    Ok(mapped_logs_processor_revision(values.iter().map(|value| {
        (value.column_name.as_str(), value.attribute_key.as_str())
    })))
}

/// The logs processor revision for resource columns mapped as `(column, attribute key)`, the
/// same content hash [`logs_processor_revision`] gives promotions. A Project sink's
/// `resource.<key>` columns are named by the Table schema rather than validated promotions.
pub fn mapped_logs_processor_revision<'a>(
    mappings: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Uuid {
    let mut sorted = mappings.into_iter().collect::<Vec<_>>();
    if sorted.is_empty() {
        return LOGS_PROCESSOR_V1;
    }
    sorted.sort_unstable();
    let mut hash = Sha256::new();
    hash.update(b"o11y.logs.resource-string-promotions.v1\0");
    hash.update((sorted.len() as u64).to_be_bytes());
    for (column, attribute_key) in sorted {
        for part in [column, attribute_key] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Variant;
    fn promotion(name: &str, key: &str) -> ResourceStringPromotion {
        ResourceStringPromotion {
            column_name: name.into(),
            attribute_key: key.into(),
        }
    }
    #[test]
    fn definitions_are_exact_bounded_and_unambiguous() {
        let valid = [
            promotion("attr_environment", " deployment.environment "),
            promotion("attr_region_1", "地域"),
        ];
        assert!(validate_resource_string_promotions(&valid).is_ok());
        for invalid in [
            vec![promotion("body_text", "env")],
            vec![promotion("attr_1", "env")],
            vec![promotion("attr_A", "env")],
            vec![promotion("attr_", "env")],
            vec![promotion("attr_a", "")],
            vec![promotion("attr_a", &"é".repeat(513))],
            vec![promotion("attr_a", "a"), promotion("attr_a", "b")],
            vec![promotion("attr_a", "a"), promotion("attr_b", "a")],
            vec![promotion(&format!("attr_{}", "a".repeat(60)), "a")],
        ] {
            assert_eq!(
                validate_resource_string_promotions(&invalid),
                Err(DomainError::Invalid)
            );
        }
        let too_many = (0..17)
            .map(|i| promotion(&format!("attr_x{i}"), &format!("key{i}")))
            .collect::<Vec<_>>();
        assert_eq!(
            validate_resource_string_promotions(&too_many),
            Err(DomainError::Invalid)
        );
    }
    #[test]
    fn processor_identity_is_order_independent_and_definition_sensitive() {
        assert_eq!(logs_processor_revision(&[]).unwrap(), LOGS_PROCESSOR_V1);
        let mut definitions = vec![promotion("attr_a", "ab"), promotion("attr_b", "c")];
        let id = logs_processor_revision(&definitions).unwrap();
        assert_eq!(id.to_string(), "df527e87-8013-8bd2-a40b-37b50136ad2e");
        assert_eq!(id.get_version_num(), 8);
        assert_eq!(id.get_variant(), Variant::RFC4122);
        definitions.reverse();
        assert_eq!(logs_processor_revision(&definitions).unwrap(), id);
        definitions[0].attribute_key.push(' ');
        assert_ne!(logs_processor_revision(&definitions).unwrap(), id);
        assert_ne!(
            logs_processor_revision(&[promotion("attr_a", "bc")]).unwrap(),
            logs_processor_revision(&[promotion("attr_ab", "c")]).unwrap()
        );
    }
}
