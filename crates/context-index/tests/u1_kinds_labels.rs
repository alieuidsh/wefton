use wefton_context_index::{Labels, SourceError, SourceKind};

#[test]
fn u1_kind_names() -> Result<(), SourceError> {
    for name in ["message", "", "Ab"] {
        assert_eq!(SourceKind::other(name), Err(SourceError::BadKindName));
    }
    let custom = SourceKind::other("ci_log")?;
    assert_eq!(custom.to_text(), "other:ci_log");
    assert_eq!(SourceKind::parse("other:ci_log"), Ok(custom.clone()));
    let kinds = [
        SourceKind::Message,
        SourceKind::CommandOutput,
        SourceKind::FilePart,
        SourceKind::Decision,
        SourceKind::Report,
        SourceKind::other("a")?,
        SourceKind::other("b")?,
        custom,
    ];
    for kind in &kinds {
        assert_eq!(SourceKind::parse(&kind.to_text()), Ok(kind.clone()));
    }
    assert!(SourceKind::Message < SourceKind::Report);
    assert!(SourceKind::Report < SourceKind::other("a")?);
    assert!(SourceKind::other("a")? < SourceKind::other("b")?);
    for name in [
        "command_output",
        "file_part",
        "decision",
        "report",
        "é",
        "a.b",
    ] {
        assert_eq!(SourceKind::other(name), Err(SourceError::BadKindName));
    }
    assert_eq!(
        SourceKind::other(&"a".repeat(33)),
        Err(SourceError::BadKindName)
    );
    assert_eq!(
        SourceKind::parse("other:message"),
        Err(SourceError::BadKindName)
    );
    assert_eq!(SourceKind::parse("other:"), Err(SourceError::BadKindName));
    assert_eq!(SourceKind::parse("unknown"), Err(SourceError::BadKindName));
    assert_eq!(SourceError::BadKindName.code(), "bad_kind_name");
    Ok(())
}

#[test]
fn u1_label_caps_and_errors() -> Result<(), SourceError> {
    let pairs: Vec<_> = (1..=17).map(|n| (format!("k{n:02}"), "v".into())).collect();
    assert_eq!(
        Labels::new(pairs),
        Err(SourceError::TooManyLabels { count: 17, max: 16 })
    );
    assert_eq!(
        Labels::new(vec![("Bad Key".into(), "v".into())]),
        Err(SourceError::BadLabelKey)
    );
    assert_eq!(
        Labels::new(vec![("key".into(), "a\tb".into())]),
        Err(SourceError::BadLabelValue)
    );
    assert_eq!(
        Labels::new(vec![("key".into(), "a".repeat(129))]),
        Err(SourceError::BadLabelValue)
    );
    let labels = Labels::new(vec![
        ("topic".into(), "cache".into()),
        ("lang".into(), "en".into()),
        ("owner".into(), "a".into()),
        ("topic".into(), "cache".into()),
        ("owner".into(), "b".into()),
    ])?;
    assert_eq!(
        labels.pairs(),
        &[
            ("lang".into(), "en".into()),
            ("owner".into(), "a".into()),
            ("owner".into(), "b".into()),
            ("topic".into(), "cache".into()),
        ]
    );
    assert!(labels.contains("topic", "cache"));
    assert!(!labels.contains("topic", "en"));
    assert_eq!(
        Labels::new(vec![("bad key".into(), "a\tb".into())]),
        Err(SourceError::BadLabelKey)
    );
    assert_eq!(
        Labels::new(vec![
            ("valid".into(), "\t".into()),
            ("Bad Key".into(), "v".into())
        ]),
        Err(SourceError::BadLabelKey)
    );
    assert_eq!(
        Labels::new(vec![("Bad Key".into(), "\t".into()); 17]),
        Err(SourceError::TooManyLabels { count: 17, max: 16 })
    );
    assert_eq!(SourceError::BadLabelKey.code(), "bad_label_key");
    assert_eq!(SourceError::BadLabelValue.code(), "bad_label_value");
    assert_eq!(
        SourceError::TooManyLabels { count: 17, max: 16 }.code(),
        "too_many_labels"
    );
    assert_eq!(SourceError::TooLarge { len: 1, max: 0 }.code(), "too_large");
    Ok(())
}
