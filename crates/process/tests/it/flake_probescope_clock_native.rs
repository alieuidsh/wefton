//! ACCEPTANCE:

#[cfg(target_os = "linux")]
#[test]
fn clock_native_baseline_is_coherent() {
    use wefton_execution_ports::clock::ClockPort;
    use wefton_process::clock::NativeClock;

    let sample = ClockPort::paired_sample(&NativeClock).unwrap();
    let boot = ClockPort::boot_identity(&NativeClock).unwrap();
    assert_eq!(sample.source, "LinuxBoottimeMonotonic");
    assert_eq!(
        sample.evidence,
        wefton_contracts::platform_records::ClockEvidence::Verified
    );
    assert!(!boot.is_empty());
    assert_eq!(sample.boot_identity, boot);
    assert!(sample.total_ms_incl_suspend >= sample.awake_ms);
}
