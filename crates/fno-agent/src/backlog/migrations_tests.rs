use super::*;

#[test]
fn model_tier_drains_same_band_pairs_and_refuses_divergent_ones() {
    let mut rows = vec![
        json!({"id": "x-a", "model_tier": "High"}),
        json!({"id": "x-b", "model_tier": "low", "difficulty": "low"}),
        json!({"id": "x-c", "model_tier": "junk", "difficulty": "medium"}),
    ];
    let receipt = migrate_model_tier(&mut rows, true).unwrap();
    assert_eq!(receipt["migrated"], json!(3));
    assert_eq!(rows[0]["difficulty"], json!("high"));
    assert!(rows.iter().all(|r| r.get("model_tier").is_none()));
    assert_eq!(rows[2]["difficulty"], json!("medium"));

    let mut divergent = vec![
        json!({"id": "x-d", "model_tier": "low", "difficulty": "high"}),
        json!({"id": "x-e", "model_tier": "junk"}),
    ];
    let err = migrate_model_tier(&mut divergent, false).unwrap_err();
    assert!(
        err.contains("x-d model_tier='low' difficulty='high'"),
        "{err}"
    );
    assert!(
        err.contains("x-e model_tier='junk' difficulty=None"),
        "{err}"
    );
}
