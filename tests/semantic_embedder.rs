//! The semantic-search seam (#784, plan #781): the opt-in `semantic` config section and the
//! deterministic fake embedder (below). No network, no model, no LogSeq.

use std::time::Duration;

use logseq_mcp_server::config::{Config, ConfigError, parse_config};
use logseq_mcp_server::semantic::config::{
    DEFAULT_BATCH_SIZE, DEFAULT_CONNECT_TIMEOUT_MS, DEFAULT_REQUEST_TIMEOUT_MS, MAX_BATCH_SIZE, MAX_DIMENSION, SemanticConfig,
};

fn config_with(section: &str) -> String {
    format!(r#"{{"authToken":"x","semantic":{section}}}"#)
}

fn parsed(section: &str) -> SemanticConfig {
    parse_config(&config_with(section)).unwrap().semantic.expect("a semantic section")
}

/// The field and the problem of a refused config.
fn refused(text: &str) -> (String, String) {
    match parse_config(text) {
        Err(ConfigError::Validation { field, problem }) => (field, problem),
        other => panic!("expected a validation error for {text}, got {other:?}"),
    }
}

fn refused_section(section: &str) -> (String, String) {
    refused(&config_with(section))
}

// ---- config ----

#[test]
fn no_semantic_section_is_none_and_the_rest_of_the_config_is_unchanged() {
    let config: Config = parse_config(r#"{"authToken":"x","timeoutMs":1500,"tips":false}"#).unwrap();
    assert_eq!(config.semantic, None);
    assert_eq!((config.timeout_ms, config.tips), (Some(1500), Some(false)));
}

#[test]
fn a_minimal_section_takes_every_default() {
    let semantic = parsed(r#"{"endpoint":"http://127.0.0.1:11434/","model":"my-model"}"#);
    assert_eq!(
        semantic,
        SemanticConfig {
            endpoint: "http://127.0.0.1:11434".into(),
            model: "my-model".into(),
            dimension: None,
            query_prefix: String::new(),
            document_prefix: String::new(),
            batch_size: DEFAULT_BATCH_SIZE,
            request_timeout: Duration::from_millis(DEFAULT_REQUEST_TIMEOUT_MS),
            connect_timeout: Duration::from_millis(DEFAULT_CONNECT_TIMEOUT_MS),
        }
    );
}

#[test]
fn a_full_section_parses_every_field_and_drops_unknown_keys() {
    let semantic = parsed(
        r#"{"endpoint":"http://localhost:9000","model":"m","dimension":768,"queryPrefix":"query: ","documentPrefix":"passage: ",
            "batchSize":8,"requestTimeoutMs":5000,"connectTimeoutMs":250,"extra":true}"#,
    );
    assert_eq!(semantic.dimension, Some(768));
    assert_eq!((semantic.query_prefix.as_str(), semantic.document_prefix.as_str()), ("query: ", "passage: "));
    assert_eq!(semantic.batch_size, 8);
    assert_eq!((semantic.request_timeout, semantic.connect_timeout), (Duration::from_millis(5000), Duration::from_millis(250)));
}

#[test]
fn a_whole_number_written_as_a_float_is_the_same_number() {
    let semantic = parsed(r#"{"endpoint":"http://h:1","model":"m","dimension":3.2e2,"batchSize":16.0}"#);
    assert_eq!((semantic.dimension, semantic.batch_size), (Some(320), 16));
}

#[test]
fn the_section_is_checked_after_every_older_field() {
    // A wrong older field is reported first, as it was before the section existed.
    let text = r#"{"authToken":"x","tips":"no","semantic":{}}"#;
    assert_eq!(refused(text), ("tips".into(), "must be a boolean".into()));
}

#[test]
fn a_section_that_is_not_an_object_is_refused_naming_it() {
    for wrong in ["null", "true", "7", r#""on""#, "[]"] {
        assert_eq!(refused_section(wrong), ("semantic".into(), "must be an object".into()), "semantic {wrong}");
    }
}

#[test]
fn half_a_config_is_refused_naming_the_missing_field() {
    assert_eq!(refused_section("{}"), ("semantic.endpoint".into(), "is required".into()));
    assert_eq!(refused_section(r#"{"model":"m"}"#), ("semantic.endpoint".into(), "is required".into()));
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1"}"#), ("semantic.model".into(), "is required".into()));
}

#[test]
fn a_bad_endpoint_is_refused_naming_the_field() {
    let invalid = "must be an absolute http or https URL, such as http://127.0.0.1:12315";
    for url in ["", "localhost:11434", "ftp://h", "http://", "not a url", "http://h:1/?x=1", "http://h:1/#f", " http://h:1"] {
        assert_eq!(refused_section(&format!(r#"{{"endpoint":"{url}","model":"m"}}"#)), ("semantic.endpoint".into(), invalid.into()), "endpoint {url:?}");
    }
    for wrong in ["null", "7", "true", "[]", "{}"] {
        assert_eq!(
            refused_section(&format!(r#"{{"endpoint":{wrong},"model":"m"}}"#)),
            ("semantic.endpoint".into(), "must be a string".into()),
            "endpoint {wrong}"
        );
    }
}

#[test]
fn a_bad_model_is_refused_naming_the_field() {
    let invalid = "must be a non-empty string without control characters";
    for model in [r#""""#, r#""   ""#, r#""a\nb""#] {
        assert_eq!(refused_section(&format!(r#"{{"endpoint":"http://h:1","model":{model}}}"#)), ("semantic.model".into(), invalid.into()), "model {model}");
    }
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1","model":7}"#), ("semantic.model".into(), "must be a string".into()));
}

#[test]
fn a_zero_or_oversized_or_wrongly_typed_dimension_is_refused() {
    let problem = "must be a whole number from 1 to 65536";
    let too_big = (MAX_DIMENSION + 1).to_string();
    for value in ["0", "-1", "1.5", "null", r#""768""#, "true", "[]", too_big.as_str(), "1e300"] {
        assert_eq!(
            refused_section(&format!(r#"{{"endpoint":"http://h:1","model":"m","dimension":{value}}}"#)),
            ("semantic.dimension".into(), problem.into()),
            "dimension {value}"
        );
    }
    assert_eq!(parsed(&format!(r#"{{"endpoint":"http://h:1","model":"m","dimension":{MAX_DIMENSION}}}"#)).dimension, Some(MAX_DIMENSION));
    assert_eq!(parsed(r#"{"endpoint":"http://h:1","model":"m","dimension":1}"#).dimension, Some(1));
}

#[test]
fn a_batch_size_of_zero_or_past_the_cap_is_refused() {
    let problem = "must be a whole number from 1 to 256";
    let too_big = (MAX_BATCH_SIZE + 1).to_string();
    for value in ["0", "-3", "2.5", "null", r#""32""#, too_big.as_str()] {
        assert_eq!(
            refused_section(&format!(r#"{{"endpoint":"http://h:1","model":"m","batchSize":{value}}}"#)),
            ("semantic.batchSize".into(), problem.into()),
            "batchSize {value}"
        );
    }
    assert_eq!(parsed(&format!(r#"{{"endpoint":"http://h:1","model":"m","batchSize":{MAX_BATCH_SIZE}}}"#)).batch_size, MAX_BATCH_SIZE);
    assert_eq!(parsed(r#"{"endpoint":"http://h:1","model":"m","batchSize":1}"#).batch_size, 1);
}

#[test]
fn a_bad_prefix_is_refused_and_an_empty_one_is_none() {
    let problem = "must be a string of at most 256 characters";
    let long = "x".repeat(257);
    for key in ["queryPrefix", "documentPrefix"] {
        for value in ["null", "7", "true", &format!("\"{long}\"")] {
            assert_eq!(
                refused_section(&format!(r#"{{"endpoint":"http://h:1","model":"m","{key}":{value}}}"#)),
                (format!("semantic.{key}"), problem.into()),
                "{key} {}",
                &value[..value.len().min(8)]
            );
        }
    }
    let at_the_limit = "x".repeat(256);
    assert_eq!(parsed(&format!(r#"{{"endpoint":"http://h:1","model":"m","queryPrefix":"{at_the_limit}"}}"#)).query_prefix, at_the_limit);
    assert_eq!(parsed(r#"{"endpoint":"http://h:1","model":"m","documentPrefix":""}"#).document_prefix, "");
}

#[test]
fn a_bad_timeout_is_refused_naming_its_own_field() {
    let whole = "must be a whole number of milliseconds, at least 1";
    let large = "must be at most 2147483647 milliseconds (about 24.8 days)";
    for key in ["requestTimeoutMs", "connectTimeoutMs"] {
        for value in ["0", "-5", "1500.5", "null", r#""5000""#] {
            assert_eq!(
                refused_section(&format!(r#"{{"endpoint":"http://h:1","model":"m","{key}":{value}}}"#)),
                (format!("semantic.{key}"), whole.into()),
                "{key} {value}"
            );
        }
        assert_eq!(
            refused_section(&format!(r#"{{"endpoint":"http://h:1","model":"m","{key}":2147483648}}"#)),
            (format!("semantic.{key}"), large.into())
        );
    }
}

#[test]
fn the_first_wrong_field_is_reported_in_a_fixed_order() {
    // endpoint, model, dimension, prefixes, batchSize, then the timeouts.
    let all_wrong = r#"{"endpoint":7,"model":7,"dimension":0,"queryPrefix":7,"batchSize":0,"requestTimeoutMs":0}"#;
    assert_eq!(refused_section(all_wrong).0, "semantic.endpoint");
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1","model":7,"dimension":0}"#).0, "semantic.model");
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1","model":"m","dimension":0,"queryPrefix":7}"#).0, "semantic.dimension");
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1","model":"m","queryPrefix":7,"batchSize":0}"#).0, "semantic.queryPrefix");
    assert_eq!(refused_section(r#"{"endpoint":"http://h:1","model":"m","batchSize":0,"requestTimeoutMs":0}"#).0, "semantic.batchSize");
}

#[test]
fn a_refusal_never_shows_a_value_from_the_file() {
    const SECRET: &str = "s3cret-value-to-find";
    for section in [
        format!(r#"{{"endpoint":"{SECRET}","model":"m"}}"#),
        format!(r#"{{"endpoint":"http://h:1","model":"{SECRET}\u0007"}}"#),
        format!(r#"{{"endpoint":"http://h:1","model":"m","dimension":"{SECRET}"}}"#),
        format!(r#"{{"endpoint":"http://h:1","model":"m","queryPrefix":["{SECRET}"]}}"#),
        format!(r#"{{"endpoint":"http://h:1","model":"m","batchSize":"{SECRET}"}}"#),
        format!(r#"{{"endpoint":"http://h:1","model":"m","requestTimeoutMs":"{SECRET}"}}"#),
        format!(r#""{SECRET}""#),
    ] {
        let message = parse_config(&config_with(&section)).unwrap_err().to_string();
        assert!(message.starts_with("Configuration validation failed: semantic"), "{message}");
        assert!(!message.contains(SECRET), "{message}");
    }
}
