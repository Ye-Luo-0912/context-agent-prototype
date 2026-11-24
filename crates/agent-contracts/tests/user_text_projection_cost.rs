use agent_contracts::{
    ContentDigest, ContextHints, ContextUserTextProjectionCost, MAX_USER_TEXT_PROJECTION_COSTS,
    USER_INPUT_MAX_BYTES, projected_user_text_tokens, tokens,
};
use serde_json::{Value, json};

fn original() -> String {
    format!(
        "{}\n精确尾注：保留原始来源。",
        "original-user-source; ".repeat(160)
    )
}

fn price(original: &str) -> ContextUserTextProjectionCost {
    ContextUserTextProjectionCost::for_projection(original, "user_text_reference={}").unwrap()
}

fn hints_json(costs: Value) -> Value {
    json!({"user_text_projection_costs":costs})
}

#[test]
fn constructor_binds_exact_bytes_and_reserves_the_render_frame() {
    let original = original();
    let reference = "user_text_reference={\"witness\":\"same-request-user\"}";
    let cost = ContextUserTextProjectionCost::for_projection(&original, reference).unwrap();
    assert_eq!(
        cost.content_sha256,
        ContentDigest::sha256_bytes(original.as_bytes())
    );
    assert_eq!(cost.original_content_bytes, original.len());
    assert_eq!(cost.original_tokens, tokens::approx_tokens(&original));
    assert_eq!(cost.projected_tokens, tokens::approx_tokens(reference) + 64);
    assert_eq!(
        projected_user_text_tokens(std::slice::from_ref(&cost), &original),
        Some(cost.projected_tokens)
    );

    assert!(ContextUserTextProjectionCost::for_projection(&"x".repeat(1023), "ref").is_none());
    assert!(ContextUserTextProjectionCost::for_projection(&"x".repeat(1024), "ref").is_some());
    assert!(
        ContextUserTextProjectionCost::for_projection(&"x".repeat(USER_INPUT_MAX_BYTES), "ref")
            .is_some()
    );
    assert!(
        ContextUserTextProjectionCost::for_projection(&"x".repeat(USER_INPUT_MAX_BYTES + 1), "ref")
            .is_none()
    );
    assert!(ContextUserTextProjectionCost::for_projection(&original, &original).is_none());
}

#[test]
fn user_price_and_hint_serde_round_trip_without_copying_source_text() {
    let original = original();
    let cost = price(&original);
    let encoded = serde_json::to_value(&cost).unwrap();
    assert_eq!(encoded.as_object().unwrap().len(), 4);
    assert_eq!(encoded["content_sha256"], cost.content_sha256.to_string());
    assert!(!serde_json::to_string(&cost).unwrap().contains(&original));
    assert_eq!(
        serde_json::from_value::<ContextUserTextProjectionCost>(encoded).unwrap(),
        cost
    );

    let hints = ContextHints {
        user_text_projection_costs: vec![cost.clone()],
        ..Default::default()
    };
    let decoded: ContextHints =
        serde_json::from_value(serde_json::to_value(hints).unwrap()).unwrap();
    assert_eq!(decoded.user_text_projection_costs, vec![cost]);
}

#[test]
fn old_hint_payloads_default_to_no_user_prices_and_empty_prices_are_omitted() {
    let old: ContextHints = serde_json::from_value(json!({})).unwrap();
    assert!(old.user_text_projection_costs.is_empty());
    let serialized = serde_json::to_value(ContextHints::default()).unwrap();
    assert!(serialized.get("user_text_projection_costs").is_none());
    let explicit: ContextHints = serde_json::from_value(hints_json(json!([]))).unwrap();
    assert!(explicit.user_text_projection_costs.is_empty());
}

#[test]
fn exact_matching_rejects_same_length_changed_text_bytes_raw_accounting_and_digest() {
    let original = original();
    let valid = price(&original);
    let mut changed = original.clone();
    changed.replace_range(0..1, "O");
    assert_eq!(changed.len(), original.len());
    assert_eq!(tokens::approx_tokens(&changed), valid.original_tokens);
    assert_eq!(
        projected_user_text_tokens(std::slice::from_ref(&valid), &changed),
        None
    );
    assert_eq!(
        projected_user_text_tokens(std::slice::from_ref(&valid), &format!("{original}\n")),
        None
    );

    for field in ["bytes", "raw", "digest"] {
        let mut bad = valid.clone();
        match field {
            "bytes" => bad.original_content_bytes += 1,
            "raw" => bad.original_tokens += 1,
            "digest" => bad.content_sha256 = ContentDigest::sha256_bytes(changed.as_bytes()),
            _ => unreachable!(),
        }
        assert_eq!(
            projected_user_text_tokens(&[bad], &original),
            None,
            "{field}"
        );
    }
}

#[test]
fn conflicting_valid_prices_choose_maximum_and_ignore_invalid_rows() {
    let original = original();
    let low = price(&original);
    let mut high = low.clone();
    high.projected_tokens += 100;
    let mut invalid = low.clone();
    invalid.projected_tokens = invalid.original_tokens;
    let costs = vec![invalid, low.clone(), high.clone()];
    assert_eq!(
        projected_user_text_tokens(&costs, &original),
        Some(high.projected_tokens)
    );
    let mut reversed = costs;
    reversed.reverse();
    assert_eq!(
        projected_user_text_tokens(&reversed, &original),
        Some(high.projected_tokens)
    );
    assert_eq!(
        projected_user_text_tokens(std::slice::from_ref(&low), &original),
        Some(low.projected_tokens)
    );
    assert_eq!(projected_user_text_tokens(&[], &original), None);
}

#[test]
fn hint_collections_accept_64_and_reject_65_in_serde_and_direct_matching() {
    let original = original();
    let cost = price(&original);
    let costs = vec![cost.clone(); MAX_USER_TEXT_PROJECTION_COSTS];
    let decoded: ContextHints = serde_json::from_value(hints_json(json!(costs))).unwrap();
    assert_eq!(decoded.user_text_projection_costs.len(), 64);
    assert_eq!(
        projected_user_text_tokens(&decoded.user_text_projection_costs, &original),
        Some(cost.projected_tokens)
    );
    let oversized = vec![cost; MAX_USER_TEXT_PROJECTION_COSTS + 1];
    assert!(serde_json::from_value::<ContextHints>(hints_json(json!(oversized))).is_err());
    assert_eq!(projected_user_text_tokens(&oversized, &original), None);
}

#[test]
fn bounded_hint_deserialization_and_matching_reject_invalid_numeric_prices() {
    let original = original();
    let valid = price(&original);
    for case in 0..7 {
        let mut invalid = valid.clone();
        match case {
            0 => invalid.original_content_bytes = 1023,
            1 => invalid.original_content_bytes = USER_INPUT_MAX_BYTES + 1,
            2 => invalid.original_tokens = 0,
            3 => invalid.original_tokens = invalid.original_content_bytes + 1,
            4 => invalid.projected_tokens = 63,
            5 => invalid.projected_tokens = invalid.original_tokens,
            6 => invalid.projected_tokens = usize::MAX,
            _ => unreachable!(),
        }
        assert!(
            serde_json::from_value::<ContextHints>(hints_json(json!([invalid.clone()]))).is_err(),
            "case {case}"
        );
        assert_eq!(
            projected_user_text_tokens(&[invalid], &original),
            None,
            "case {case}"
        );
    }
}

#[test]
fn standalone_cost_serde_rejects_malformed_schema_and_digest() {
    let valid = serde_json::to_value(price(&original())).unwrap();
    for case in 0..7 {
        let mut malformed = valid.clone();
        match case {
            0 => malformed["source_body"] = json!("must not add a new source channel"),
            1 => {
                malformed.as_object_mut().unwrap().remove("original_tokens");
            }
            2 => malformed["content_sha256"] = json!("abc"),
            3 => malformed["content_sha256"] = json!("G".repeat(64)),
            4 => malformed["original_tokens"] = json!(-1),
            5 => malformed["projected_tokens"] = json!("100"),
            6 => malformed["original_content_bytes"] = Value::Null,
            _ => unreachable!(),
        }
        assert!(
            serde_json::from_value::<ContextUserTextProjectionCost>(malformed.clone()).is_err(),
            "case {case}"
        );
        assert!(
            serde_json::from_value::<ContextHints>(hints_json(json!([malformed]))).is_err(),
            "case {case}"
        );
    }
    assert!(serde_json::from_value::<ContextHints>(hints_json(Value::Null)).is_err());
}
