#[test]
fn changed_text_has_traditional_chinese() {
    let cases = [
        (
            include_str!("../../src/app_entry/runtime_factories.rs"),
            "Codex requires verified outer bubblewrap isolation",
        ),
        (
            include_str!("../../src/backup_command.rs"),
            "Backup restore failed",
        ),
        (
            include_str!("../../src/backup_command.rs"),
            "Backup creation failed",
        ),
        // Language ruling: reviewer-prompt lines in
        // review_directives.rs are model-read, hence English only; they
        // are deliberately absent from this bilingual list.
    ];
    for (source, needle) in cases {
        let line = source
            .lines()
            .find(|line| line.contains(needle))
            .expect(needle);
        let translated = line.split_once(" / ").expect(needle).1;
        assert!(
            translated
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{needle}"
        );
    }
}
