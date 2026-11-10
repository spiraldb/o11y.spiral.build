use std::collections::HashMap;
use std::ffi::OsString;

use o11y_model::SinkId;
use uuid::Uuid;

use super::{RuntimeError, service_url};

pub(super) const KEYS: [&str; 4] = [
    "O11Y_PUBSUB_LOGS_SINK_ID",
    "O11Y_PUBSUB_LOGS_TOPIC",
    "O11Y_PUBSUB_LOGS_SUBSCRIPTION",
    "O11Y_PUBSUB_EMULATOR_ENDPOINT",
];

pub(super) enum Role {
    Publish { topic: String },
    Subscribe { subscription: String },
}

pub(super) struct Config {
    pub sink_id: SinkId,
    pub role: Role,
    pub emulator: Option<String>,
}

impl Config {
    pub(super) fn read(values: &HashMap<&str, OsString>) -> Result<Option<Self>, RuntimeError> {
        if !KEYS.iter().any(|key| values.contains_key(key)) {
            return Ok(None);
        }
        let text = |key| -> Result<Option<&str>, RuntimeError> {
            values
                .get(key)
                .map(|value| {
                    value
                        .to_str()
                        .filter(|value| !value.is_empty())
                        .ok_or(RuntimeError::Configuration)
                })
                .transpose()
        };
        let sink = text(KEYS[0])?
            .and_then(|value| Uuid::parse_str(value).ok())
            .filter(|id| !id.is_nil())
            .ok_or(RuntimeError::Configuration)?;
        let role = match (text(KEYS[1])?, text(KEYS[2])?) {
            (Some(topic), None) => Role::Publish {
                topic: resource(topic, "topics")?,
            },
            (None, Some(subscription)) => Role::Subscribe {
                subscription: resource(subscription, "subscriptions")?,
            },
            _ => return Err(RuntimeError::Configuration),
        };
        let emulator = text(KEYS[3])?
            .map(|value| {
                let url = service_url(value)?;
                if url.scheme() != "http" || url.port().is_none() || url.path() != "/" {
                    return Err(RuntimeError::Configuration);
                }
                Ok(url.origin().ascii_serialization())
            })
            .transpose()?;
        Ok(Some(Self {
            sink_id: SinkId(sink),
            role,
            emulator,
        }))
    }
}

fn resource(value: &str, collection: &str) -> Result<String, RuntimeError> {
    let mut parts = value.split('/');
    let (Some("projects"), Some(project), Some(kind), Some(name), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(RuntimeError::Configuration);
    };
    if kind != collection
        || project.is_empty()
        || !project
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || !(3..=255).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_alphabetic()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~+%".contains(&byte))
    {
        return Err(RuntimeError::Configuration);
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_role_and_a_loopback_emulator_are_required() {
        let mut settings = HashMap::new();
        assert!(Config::read(&settings).unwrap().is_none());
        settings.insert(KEYS[1], "projects/demo-o11y/topics/logs".into());
        assert!(Config::read(&settings).is_err());
        settings.insert(KEYS[0], Uuid::new_v4().to_string().into());
        let publisher = Config::read(&settings).unwrap().unwrap();
        assert!(matches!(publisher.role, Role::Publish { .. }));
        settings.insert(KEYS[2], "projects/demo-o11y/subscriptions/logs".into());
        assert!(Config::read(&settings).is_err());
        settings.remove(KEYS[1]);
        settings.insert(KEYS[3], "http://metadata.google.internal:8080".into());
        assert!(Config::read(&settings).is_err());
        settings.insert(KEYS[3], "http://127.0.0.1:8085".into());
        let worker = Config::read(&settings).unwrap().unwrap();
        assert!(matches!(worker.role, Role::Subscribe { .. }));
        assert_eq!(worker.emulator.as_deref(), Some("http://127.0.0.1:8085"));
    }
}
