use super::*;

#[test]
fn real_iso_required_effort_from_flag() {
    lifecycle("flag_effort")
}

#[test]
fn real_iso_required_effort_from_policy() {
    lifecycle("policy_effort")
}

pub(super) fn counts(data: &Path) -> [usize; 3] {
    let mut services = compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let result =
        ["agents", "tasks", "runs"].map(|table| store.list(table, &|_| true).unwrap().len());
    close(&mut services);
    result
}

fn policy(data: &Path, effort: &str) {
    let mut services = compose(data);
    let store = services.state_inputs().unwrap().state.store();
    let _ = store.delete("model-policy", "policy", None);
    let assignment = object([("model", text("m-a")), ("effort", text(effort))]);
    let roles = object([("worker", assignment.clone()), ("leader", assignment)]);
    put(
        store,
        "model-policy",
        "policy",
        [("assignments", object([("unverified.demo", roles)]))],
    );
    close(&mut services);
}

pub(super) fn preflight(
    data: &Path,
    mut args: Vec<&str>,
    call: impl Fn(&[&str]) -> std::process::Output,
    from_policy: bool,
) {
    args.drain(12..14);
    let before = counts(data);
    let check = |reason: &str, source: &str| {
        let out = call(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(reason) && err.contains(source),
            "{out:?}"
        );
        assert_eq!(counts(data), before);
    };
    check("effort_required", "low");
    if from_policy {
        policy(data, "medium");
        check("effort_not_supported", "policy");
        policy(data, "low");
    }
}
