use serde_json::json;

use super::*;
use crate::otlp::common::v1::{KeyValueList, any_value::Value::*};

fn any(value: any_value::Value) -> AnyValue {
    AnyValue { value: Some(value) }
}

#[test]
fn typed_json_preserves_precise_and_nested_otlp_values() {
    let record = LogRecord {
        time_unix_nano: u64::MAX,
        observed_time_unix_nano: (1 << 53) + 1,
        severity_number: 42,
        flags: 255,
        dropped_attributes_count: 3,
        trace_id: vec![0, 0x0a, 0xff],
        span_id: vec![0x19, 0xb3],
        event_name: "checkout".into(),
        body: Some(any(KvlistValue(KeyValueList {
            values: vec![KeyValue {
                key: "nested".into(),
                value: Some(any(ArrayValue(crate::otlp::common::v1::ArrayValue {
                    values: vec![
                        any(IntValue(i64::MIN)),
                        any(BytesValue(vec![0xff, 0x00])),
                        any(DoubleValue(f64::NAN)),
                        any(DoubleValue(f64::INFINITY)),
                        any(DoubleValue(f64::NEG_INFINITY)),
                        any(DoubleValue(1.5)),
                        any(BoolValue(false)),
                        any(StringValue("".into())),
                        AnyValue::default(),
                        any(StringValueStrindex(7)),
                    ],
                }))),
                key_strindex: 0,
            }],
        }))),
        ..Default::default()
    };
    let resource = Resource {
        attributes: vec![KeyValue {
            key: "service.name".into(),
            value: Some(any(StringValue("checkout".into()))),
            key_strindex: 0,
        }],
        dropped_attributes_count: 5,
        entity_refs: vec![EntityRef {
            schema_url: "urn:resource".into(),
            r#type: "service".into(),
            id_keys: vec!["service.name".into()],
            description_keys: vec![],
        }],
    };
    let scope = InstrumentationScope {
        name: "scope".into(),
        version: "1.2.3".into(),
        attributes: vec![KeyValue {
            key: String::new(),
            value: None,
            key_strindex: 9,
        }],
        dropped_attributes_count: 6,
    };
    let payload = decode_log_payload_json(
        &record.encode_to_vec(),
        Some(&resource.encode_to_vec()),
        Some(&scope.encode_to_vec()),
    )
    .unwrap();
    assert_eq!(payload.record["timeUnixNano"], "18446744073709551615");
    assert_eq!(payload.record["observedTimeUnixNano"], "9007199254740993");
    assert_eq!(payload.record["severityNumber"], 42);
    assert_eq!(payload.record["flags"], 255);
    assert_eq!(payload.record["droppedAttributesCount"], 3);
    assert_eq!(payload.record["traceId"], "000aff");
    assert_eq!(payload.record["spanId"], "19b3");
    assert_eq!(payload.record["eventName"], "checkout");
    assert_eq!(
        payload.record["body"],
        json!({
            "kvlistValue": {
                "values": [{
                    "key": "nested",
                    "value": {
                        "arrayValue": {
                            "values": [
                                {"intValue": "-9223372036854775808"},
                                {"bytesValue": "/wA="},
                                {"doubleValue": "NaN"},
                                {"doubleValue": "Infinity"},
                                {"doubleValue": "-Infinity"},
                                {"doubleValue": 1.5},
                                {"boolValue": false},
                                {"stringValue": ""},
                                {},
                                {"stringValueStrindex": 7}
                            ]
                        }
                    }
                }]
            }
        }),
    );
    let resource = payload.resource.unwrap();
    assert_eq!(resource["entityRefs"][0]["idKeys"], json!(["service.name"]));
    assert_eq!(resource["droppedAttributesCount"], 5);
    assert_eq!(
        resource["attributes"][0]["value"]["stringValue"],
        "checkout"
    );
    let scope = payload.scope.unwrap();
    assert_eq!(scope["name"], "scope");
    assert_eq!(scope["version"], "1.2.3");
    assert_eq!(scope["droppedAttributesCount"], 6);
    assert_eq!(scope["attributes"][0]["keyStrindex"], 9);
    assert!(scope["attributes"][0].get("value").is_none());
}

#[test]
fn nested_values_and_repeated_fields_are_bounded_before_json_materialization() {
    let nested = (0..=MAX_VALUE_DEPTH).fold(AnyValue::default(), |value, _| {
        any(ArrayValue(crate::otlp::common::v1::ArrayValue {
            values: vec![value],
        }))
    });
    for body in [
        nested,
        any(ArrayValue(crate::otlp::common::v1::ArrayValue {
            values: vec![AnyValue::default(); MAX_ITEMS + 1],
        })),
    ] {
        let record = LogRecord {
            body: Some(body),
            ..Default::default()
        };
        assert!(matches!(
            decode_log_payload_json(&record.encode_to_vec(), None, None),
            Err(LogPayloadJsonError::StructureLimit)
        ));
    }
}
