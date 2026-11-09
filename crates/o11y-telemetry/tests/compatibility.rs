use o11y_telemetry::{
    IdentityError, Logs, Metrics, Traces, annotations_identity, descriptor_identity,
    otlp::{
        common::v1::{AnyValue, KeyValue, any_value::Value},
        metrics::v1::{metric::Data, number_data_point},
    },
    series_identity,
};
use prost::Message;
const LOGS: &[u8] = include_bytes!("../../../fixtures/otel/logs.pb");
const METRICS: &[u8] = include_bytes!("../../../fixtures/otel/metrics.pb");
const TRACES: &[u8] = include_bytes!("../../../fixtures/otel/traces.pb");

#[test]
fn independent_protoc_logs_preserve_typed_nested_body_and_context() {
    let request = Logs::decode(LOGS.to_vec()).unwrap();
    let (c, log) = request.records().next().unwrap();
    assert_eq!(
        c.resource_schema_url,
        "https://opentelemetry.io/schemas/1.30.0"
    );
    assert_eq!(
        c.scope_schema_url,
        "https://opentelemetry.io/schemas/1.29.0"
    );
    assert_eq!(c.resource.unwrap().dropped_attributes_count, 2);
    assert_eq!(c.scope.unwrap().name, "fixture");
    assert_eq!(log.time_unix_nano, 1_700_000_000_000_000_001);
    assert_eq!(log.observed_time_unix_nano, 1_700_000_000_000_000_009);
    assert_eq!(
        (log.severity_number, log.severity_text.as_str()),
        (17, "ERROR")
    );
    assert_eq!(
        (log.trace_id.as_slice(), log.span_id.as_slice()),
        (b"0123456789abcdef".as_slice(), b"12345678".as_slice())
    );
    assert_eq!(log.attributes.len(), 2); // Duplicate keys preserved in source.
    let Some(Value::KvlistValue(map)) = log.body.as_ref().unwrap().value.as_ref() else {
        panic!("typed map")
    };
    let Some(Value::ArrayValue(array)) = map.values[0].value.as_ref().unwrap().value.as_ref()
    else {
        panic!("typed array")
    };
    assert!(matches!(
        array.values[0].value,
        Some(Value::IntValue(i64::MAX))
    ));
    assert!(matches!(
        array.values[1].value,
        Some(Value::IntValue(i64::MIN))
    ));
    assert_eq!(
        array.values[2].value,
        Some(Value::BytesValue(b"\0\xffbinary".to_vec()))
    );
    assert_eq!(
        array.values[3].value,
        Some(Value::StringValue("\0binary".into()))
    );
    for (index, expected) in [(4, f64::INFINITY), (5, f64::NEG_INFINITY)] {
        assert_eq!(
            array.values[index].value,
            Some(Value::DoubleValue(expected))
        );
    }
    assert!(matches!(array.values[6].value, Some(Value::DoubleValue(v)) if v.is_nan()));
    assert_eq!(array.values[7].value, Some(Value::BoolValue(false)));
    assert_eq!(array.values[8].value, None);
    let again = Logs::decode(request.message().encode_to_vec()).unwrap();
    let Some(Value::KvlistValue(map)) = again
        .records()
        .next()
        .unwrap()
        .1
        .body
        .as_ref()
        .unwrap()
        .value
        .as_ref()
    else {
        panic!()
    };
    assert_eq!(map.values.len(), 1);
    assert_eq!(request.raw(), LOGS);
}

#[test]
fn independent_protoc_spans_keep_events_links_status_and_flags() {
    let r = Traces::decode(TRACES.to_vec()).unwrap();
    let (c, s) = r.spans().next().unwrap();
    assert_eq!(
        (c.resource_schema_url, c.scope_schema_url),
        ("resource-schema", "scope-schema")
    );
    assert_eq!(s.parent_span_id, b"abcdefgh");
    assert_eq!(s.end_time_unix_nano - s.start_time_unix_nano, 100);
    assert_eq!(
        (
            s.kind,
            s.flags,
            s.dropped_events_count,
            s.dropped_links_count
        ),
        (2, 257, 2, 3)
    );
    assert_eq!(s.events[0].name, "exception");
    assert_eq!(s.events[0].time_unix_nano, 1_700_000_000_000_000_050);
    assert_eq!(s.links[0].trace_id, b"fedcba9876543210");
    assert_eq!(s.links[0].flags, 257);
    assert_eq!(s.status.as_ref().unwrap().code, 2);
    assert_eq!(
        Traces::decode(r.message().encode_to_vec())
            .unwrap()
            .message(),
        r.message()
    );
}

#[test]
fn independent_protoc_metrics_keep_all_point_families_and_retries() {
    let r = Metrics::decode(METRICS.to_vec()).unwrap();
    let metrics: Vec<_> = r.metrics().collect();
    assert_eq!(metrics.len(), 5);
    let Data::Gauge(g) = metrics[0].1.data.as_ref().unwrap() else {
        panic!()
    };
    assert_eq!(g.data_points[0].flags, 1);
    assert_eq!(
        g.data_points[0].value,
        Some(number_data_point::Value::AsDouble(f64::NEG_INFINITY))
    );
    let Data::Sum(s) = metrics[1].1.data.as_ref().unwrap() else {
        panic!()
    };
    assert_eq!((s.aggregation_temporality, s.is_monotonic), (1, true));
    assert_eq!(s.data_points.len(), 3); // Retry and late interval remain separate.
    assert_eq!(
        s.data_points[0].value,
        Some(number_data_point::Value::AsInt(9_007_199_254_740_993))
    );
    assert_eq!(s.data_points[2].time_unix_nano, 100);
    assert_eq!(s.data_points[0].exemplars[0].trace_id, b"0123456789abcdef");
    assert_eq!(
        s.data_points[0].exemplars[0].filtered_attributes[0].key,
        "sample"
    );
    assert_eq!(
        series_identity(metrics[1].0, metrics[1].1, &s.data_points[0].attributes).unwrap(),
        series_identity(metrics[1].0, metrics[1].1, &s.data_points[1].attributes).unwrap()
    );
    let Data::Histogram(h) = metrics[2].1.data.as_ref().unwrap() else {
        panic!()
    };
    assert_eq!(h.aggregation_temporality, 2);
    let p = &h.data_points[0];
    assert_eq!(
        (&p.explicit_bounds, &p.bucket_counts),
        (&vec![1., 2.], &vec![1, 2, 3])
    );
    assert_eq!(
        (p.count, p.sum, p.min, p.max),
        (6, Some(10.), Some(0.), Some(4.))
    );
    assert_eq!(h.data_points[1].sum, None); // Missing != present zero.
    assert_eq!(h.data_points[1].start_time_unix_nano, 400); // Reset retained.
    let Data::ExponentialHistogram(h) = metrics[3].1.data.as_ref().unwrap() else {
        panic!()
    };
    let p = &h.data_points[0];
    assert_eq!((p.scale, p.zero_count, p.zero_threshold), (-2, 1, 0.001));
    assert_eq!(p.positive.as_ref().unwrap().offset, -3);
    assert_eq!(p.negative.as_ref().unwrap().bucket_counts, vec![4]);
    let Data::Summary(h) = metrics[4].1.data.as_ref().unwrap() else {
        panic!()
    };
    assert_eq!((h.data_points[0].count, h.data_points[0].sum), (3, 12.));
    assert_eq!(h.data_points[0].quantile_values[1].quantile, 0.99);
    assert_eq!(h.data_points[0].quantile_values[1].value, 8.);
    assert_eq!(
        Metrics::decode(r.message().encode_to_vec())
            .unwrap()
            .message(),
        r.message()
    );
}

#[test]
fn identities_are_typed_unambiguous_and_conflicts_are_explicit() {
    let r = Metrics::decode(METRICS.to_vec()).unwrap();
    let (c, m) = r.metrics().nth(1).unwrap();
    let attr = |v| {
        vec![KeyValue {
            key: "x".into(),
            key_strindex: 0,
            value: Some(AnyValue { value: Some(v) }),
        }]
    };
    let int = attr(Value::IntValue(1));
    let baseline = series_identity(c, m, &int).unwrap();
    for v in [
        Value::StringValue("1".into()),
        Value::BytesValue(b"1".to_vec()),
        Value::DoubleValue(1.),
        Value::BoolValue(true),
    ] {
        assert_ne!(baseline, series_identity(c, m, &attr(v)).unwrap());
    }
    assert_ne!(
        series_identity(c, m, &attr(Value::DoubleValue(0.))).unwrap(),
        series_identity(c, m, &attr(Value::DoubleValue(-0.))).unwrap()
    );
    let mut duplicate = int.clone();
    duplicate.extend(int);
    assert_eq!(
        series_identity(c, m, &duplicate),
        Err(IdentityError::DuplicateKey("x".into()))
    );
    let mut other = m.clone();
    other.description = "new wording".into();
    assert_eq!(
        series_identity(c, m, &[]).unwrap(),
        series_identity(c, &other, &[]).unwrap()
    );
    assert_ne!(
        annotations_identity(m).unwrap(),
        annotations_identity(&other).unwrap()
    );
    let Some(Data::Sum(s)) = other.data.as_mut() else {
        panic!()
    };
    s.aggregation_temporality = 2;
    assert_ne!(
        series_identity(c, m, &[]).unwrap(),
        series_identity(c, &other, &[]).unwrap()
    );
    let Some(Data::Sum(s)) = other.data.as_mut() else {
        panic!()
    };
    s.aggregation_temporality = 1;
    s.is_monotonic = false;
    assert_ne!(
        series_identity(c, m, &[]).unwrap(),
        series_identity(c, &other, &[]).unwrap()
    );
}

#[test]
fn unknown_wire_fields_survive_only_in_retained_bytes_and_invalid_wire_is_rejected() {
    let mut bytes = METRICS.to_vec();
    bytes.extend_from_slice(&[0xa0, 0x06, 0x07]); // Unknown field 100 = 7.
    let r = Metrics::decode(bytes.clone()).unwrap();
    assert_eq!(r.raw(), bytes);
    assert!(!r.message().encode_to_vec().ends_with(&[0xa0, 0x06, 0x07]));
    assert!(Logs::decode(vec![0x0a, 0xff]).is_err());
}

#[test]
fn canonical_key_has_stable_independent_golden_encoding() {
    use o11y_telemetry::{
        Context,
        otlp::metrics::v1::{Gauge, Metric},
    };
    let metric = Metric {
        name: "n".into(),
        unit: "1".into(),
        data: Some(Data::Gauge(Gauge::default())),
        ..Default::default()
    };
    let c = Context {
        resource: None,
        scope: None,
        resource_schema_url: "",
        scope_schema_url: "",
    };
    let attributes = vec![KeyValue {
        key: "x".into(),
        value: Some(AnyValue {
            value: Some(Value::IntValue(1)),
        }),
        ..Default::default()
    }];
    // Independent layout: empty resource map, empty scope name/version/map,
    // name n, unit 1, Gauge tag 0, one label x with i64 tag 4 and value 1.
    let expected = "6f3131792f6f74656c2d7365726965732f763100000000000000000000000000000000000000000000000000000000000000000000000000000000016e000000000000000131000000000000000001000000000000000178040000000000000001";
    let actual: String = series_identity(c, &metric, &attributes)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn nested_maps_sort_but_arrays_do_not_and_unresolved_keys_fail() {
    use o11y_telemetry::otlp::common::v1::{ArrayValue, KeyValueList};
    let r = Metrics::decode(METRICS.to_vec()).unwrap();
    let (c, m) = r.metrics().nth(1).unwrap();
    let kv = |key: &str, v| KeyValue {
        key: key.into(),
        value: Some(AnyValue { value: Some(v) }),
        ..Default::default()
    };
    let a = kv("a", Value::IntValue(1));
    let b = kv("b", Value::IntValue(2));
    let map = |values| vec![kv("nested", Value::KvlistValue(KeyValueList { values }))];
    assert_eq!(
        series_identity(c, m, &map(vec![a.clone(), b.clone()])).unwrap(),
        series_identity(c, m, &map(vec![b.clone(), a.clone()])).unwrap()
    );
    assert!(matches!(
        series_identity(c, m, &map(vec![a.clone(), a.clone()])),
        Err(IdentityError::DuplicateKey(_))
    ));
    let array = |values| vec![kv("nested", Value::ArrayValue(ArrayValue { values }))];
    assert_ne!(
        series_identity(
            c,
            m,
            &array(vec![a.value.clone().unwrap(), b.value.clone().unwrap()])
        )
        .unwrap(),
        series_identity(c, m, &array(vec![b.value.unwrap(), a.value.unwrap()])).unwrap()
    );
    assert_eq!(
        series_identity(
            c,
            m,
            &[KeyValue {
                key_strindex: 1,
                ..Default::default()
            }]
        ),
        Err(IdentityError::UnresolvedStringIndex)
    );
    assert_eq!(
        series_identity(c, m, &[kv("x", Value::StringValueStrindex(1))]),
        Err(IdentityError::UnresolvedStringIndex)
    );
}

#[test]
fn identifying_descriptors_exclude_annotations_and_extrinsic_point_properties() {
    let r = Metrics::decode(METRICS.to_vec()).unwrap();
    for (c, m) in r.metrics() {
        let original_key = series_identity(c, m, &[]).unwrap();
        let original_descriptor = descriptor_identity(m).unwrap();
        let mut changed = m.clone();
        changed.description.push_str(" more explanation");
        changed.metadata.clear();
        match changed.data.as_mut().unwrap() {
            Data::Gauge(g) => g.data_points[0].value = Some(number_data_point::Value::AsInt(42)),
            Data::Sum(s) => s.data_points[0].value = Some(number_data_point::Value::AsDouble(42.)),
            Data::Histogram(h) => h.data_points[0].explicit_bounds = vec![100., 200.],
            Data::ExponentialHistogram(h) => h.data_points[0].scale = 5,
            Data::Summary(s) => s.data_points[0].quantile_values[0].value = 999.,
        }
        assert_eq!(original_key, series_identity(c, &changed, &[]).unwrap());
        assert_eq!(original_descriptor, descriptor_identity(&changed).unwrap());
        changed.unit = "different-unit".into();
        assert_ne!(original_key, series_identity(c, &changed, &[]).unwrap());
        assert_ne!(original_descriptor, descriptor_identity(&changed).unwrap());
        changed.unit = m.unit.clone();
        changed.data = if matches!(m.data, Some(Data::Gauge(_))) {
            Some(Data::Summary(Default::default()))
        } else {
            Some(Data::Gauge(Default::default()))
        };
        assert_ne!(original_key, series_identity(c, &changed, &[]).unwrap());
        assert_ne!(original_descriptor, descriptor_identity(&changed).unwrap());
    }
}
