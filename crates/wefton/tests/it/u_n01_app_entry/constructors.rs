pub(super) fn app_constructor_order() -> bool {
    let table = crate::app_entry::registered_constructors();
    let labels = table.map(|(label, _constructor)| label);
    labels
        == [
            "Encoding",
            "Agents",
            "Plugins",
            "Messages",
            "Projects",
            "Service",
            "Models",
            "Usage",
            "Setup",
            "Signin",
            "Sessions",
            "Lifecycle",
            "Isolation",
            "Maintenance",
            "Review",
        ]
}

pub(super) fn app_uniform_special_entries() -> bool {
    let table = crate::app_entry::registered_constructors();
    table[14].0 == "Review"
}
