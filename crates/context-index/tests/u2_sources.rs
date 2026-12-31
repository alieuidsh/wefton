use wefton_context_index::{
    InsertOutcome, Labels, MAX_LABELS, MAX_SOURCE_BYTES, MAX_SOURCES, SetError, Source,
    SourceError, SourceId, SourceKind, SourceSet,
};
fn make(kind: SourceKind, bytes: &[u8], pairs: &[(&str, &str)]) -> Result<Source, String> {
    let labels = Labels::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
    )
    .map_err(|e| format!("{e:?}"))?;
    Source::new(kind, bytes.to_vec(), labels).map_err(|e| format!("{e:?}"))
}
fn insert(set: &mut SourceSet, source: Source) -> Result<InsertOutcome, String> {
    set.insert(source).map_err(|e| format!("{e:?}"))
}
#[test]
fn u2_hash_and_counts() -> Result<(), String> {
    for (bytes, lines) in [
        (&b""[..], 0),
        (&b"x"[..], 1),
        (&b"x\n"[..], 1),
        (&b"x\n\n"[..], 2),
        (&b"\n"[..], 1),
        (&b"a\r\nb"[..], 2),
        (&b"a1\na2\na3\na4\n"[..], 4),
        ("快取\n".as_bytes(), 1),
    ] {
        let source = make(SourceKind::Message, bytes, &[])?;
        assert_eq!(source.line_count(), lines);
        assert_eq!(source.byte_len(), bytes.len() as u64);
        assert_eq!(source.bytes(), bytes);
        assert_eq!(source.id(), SourceId::of_bytes(bytes));
        assert_eq!(SourceId::from_hex(&source.id().to_hex()), Some(source.id()));
    }
    assert_eq!(
        SourceId::of_bytes(b"a1\na2\na3\na4\n").to_hex(),
        "6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb"
    );
    assert_eq!(
        SourceId::of_bytes("快取\n".as_bytes()).to_hex(),
        "4155a02ed310ea61048e6072ccb2fcf4e5a42a3dab69b03ca6e1e5b2e0503682"
    );
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_eq!(SourceId::of_bytes(b"").to_hex(), empty);
    assert_eq!(SourceId::from_hex(&empty.to_uppercase()), None);
    Ok(())
}
#[test]
fn u2_dedupe_merge() -> Result<(), String> {
    let a = make(
        SourceKind::Decision,
        b"same\n",
        &[("topic", "cache"), ("lang", "en")],
    )?;
    let b = make(
        SourceKind::Message,
        b"same\n",
        &[("topic", "cache"), ("owner", "a")],
    )?;
    assert_eq!(
        a.id().to_hex(),
        "a6328afc76e9db71da297ebff4b0d3e7a7eb3b01d917c05a6573fef121b6ecb6"
    );
    let mut forward = SourceSet::new();
    let mut reverse = SourceSet::new();
    assert_eq!(insert(&mut forward, a.clone())?, InsertOutcome::Added);
    assert_eq!(insert(&mut reverse, b.clone())?, InsertOutcome::Added);
    let merged = InsertOutcome::Merged {
        kind_conflict: true,
        labels_dropped: 0,
    };
    assert_eq!(insert(&mut forward, b)?, merged);
    assert_eq!(insert(&mut reverse, a.clone())?, merged);
    assert_eq!(forward, reverse);
    assert_eq!(forward.len(), 1);
    let kept = forward.get(&a.id()).ok_or("missing source")?;
    assert_eq!(kept.kind(), &SourceKind::Message);
    assert_eq!(
        kept.labels().pairs(),
        &[
            ("lang".into(), "en".into()),
            ("owner".into(), "a".into()),
            ("topic".into(), "cache".into())
        ]
    );
    let labels = Labels::new((1..=16).map(|n| (format!("k{n:02}"), "v".into())).collect())
        .map_err(|e| format!("{e:?}"))?;
    let first =
        Source::new(SourceKind::Message, b"v".to_vec(), labels).map_err(|e| format!("{e:?}"))?;
    let second = make(SourceKind::Message, b"v", &[("k17", "v")])?;
    let id = first.id();
    let mut set = SourceSet::new();
    insert(&mut set, first)?;
    assert_eq!(
        insert(&mut set, second)?,
        InsertOutcome::Merged {
            kind_conflict: false,
            labels_dropped: 1
        }
    );
    let pairs = set.get(&id).ok_or("missing source")?.labels().pairs();
    assert_eq!(pairs.len(), MAX_LABELS);
    for n in 1..=16 {
        assert!(pairs.contains(&(format!("k{n:02}"), "v".into())));
    }
    Ok(())
}
#[test]
fn u2_set_order_independent() -> Result<(), String> {
    let sources = [
        make(SourceKind::Message, b"a", &[])?,
        make(SourceKind::Decision, b"b", &[])?,
        make(SourceKind::Report, b"c", &[])?,
    ];
    let mut expected = SourceSet::new();
    for source in &sources {
        insert(&mut expected, source.clone())?;
    }
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut set = SourceSet::new();
        for index in order {
            let source = sources.get(index).ok_or("bad test index")?;
            insert(&mut set, source.clone())?;
        }
        assert_eq!(set, expected);
        assert!(set.iter().map(Source::id).is_sorted());
    }
    Ok(())
}
#[test]
fn u2_too_large() -> Result<(), String> {
    let max = usize::try_from(MAX_SOURCE_BYTES).map_err(|e| e.to_string())?;
    let large = vec![0; max + 1];
    let labels = Labels::default();
    assert_eq!(
        Source::new(SourceKind::Message, large, labels),
        Err(SourceError::TooLarge {
            len: MAX_SOURCE_BYTES + 1,
            max: MAX_SOURCE_BYTES
        })
    );
    let source = Source::new(SourceKind::Message, vec![0; max], Labels::default())
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(source.byte_len(), MAX_SOURCE_BYTES);
    let called = std::cell::Cell::new(false);
    let result = Labels::new(vec![("Bad Key".into(), "v".into())]).and_then(|labels| {
        called.set(true);
        Source::new(SourceKind::Message, vec![0; max + 1], labels)
    });
    assert_eq!(result, Err(SourceError::BadLabelKey));
    assert!(!called.get());
    Ok(())
}
#[test]
fn u2_set_full() -> Result<(), String> {
    let max = u32::try_from(MAX_SOURCES).map_err(|e| e.to_string())?;
    let mut forward = SourceSet::new();
    let mut reverse = SourceSet::new();
    for n in 0..max {
        let source = make(SourceKind::Message, &n.to_be_bytes(), &[])?;
        assert_eq!(insert(&mut forward, source)?, InsertOutcome::Added);
        let reverse_n = max - n;
        let source = make(SourceKind::Message, &reverse_n.to_be_bytes(), &[])?;
        assert_eq!(insert(&mut reverse, source)?, InsertOutcome::Added);
    }
    assert_eq!(forward.len(), MAX_SOURCES);
    assert_eq!(reverse.len(), MAX_SOURCES);
    let forward_before = forward.clone();
    let reverse_before = reverse.clone();
    let extra = make(SourceKind::Message, &max.to_be_bytes(), &[])?;
    assert_eq!(
        forward.insert(extra),
        Err(SetError::Full { max: MAX_SOURCES })
    );
    let extra = make(SourceKind::Message, &0_u32.to_be_bytes(), &[])?;
    assert_eq!(
        reverse.insert(extra),
        Err(SetError::Full { max: MAX_SOURCES })
    );
    assert_eq!(forward, forward_before);
    assert_eq!(reverse, reverse_before);
    assert_ne!(forward, reverse);
    assert_eq!(
        insert(
            &mut forward,
            make(SourceKind::Message, &0_u32.to_be_bytes(), &[])?
        )?,
        InsertOutcome::Merged {
            kind_conflict: false,
            labels_dropped: 0
        }
    );
    assert_eq!(forward, forward_before);
    assert_eq!(SetError::Full { max: MAX_SOURCES }.code(), "full");
    Ok(())
}
