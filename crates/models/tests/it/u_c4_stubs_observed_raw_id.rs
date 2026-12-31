#[test]
fn stub_observed_raw_id_signature_matches_sheet() {
    type ObservedRawId = fn(
        &dyn wefton_state_ports::store::StatePorts,
        &str,
        &str,
        &str,
        Option<&str>,
    )
        -> Result<Option<String>, wefton_foundation::core_error::WeftonError>;

    let f: ObservedRawId = wefton_models::models_catalog::observed_raw_id;
    let g: ObservedRawId = wefton_models::models_catalog::observed_raw_id;
    assert_eq!(f as usize, g as usize);
}
