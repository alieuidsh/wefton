use wefton_context_index::{
    BundleError, BundleOptions, Labels, Lang, RefRange, Reference, Source, SourceId, SourceKind,
    SourceSet, Summary, build_bundle,
};

fn fixture(text: String) -> Result<(SourceSet, Summary), String> {
    let mut set = SourceSet::new();
    for (kind, bytes) in [
        (SourceKind::FilePart, b"a1\na2\na3\na4\n".as_slice()),
        (SourceKind::CommandOutput, b"b1\nb2\nb3\nb4\nb5\n"),
        (SourceKind::Message, b"c1\n"),
    ] {
        let source = Source::new(kind, bytes.to_vec(), Labels::default())
            .map_err(|error| format!("{error:?}"))?;
        set.insert(source).map_err(|error| format!("{error:?}"))?;
    }
    let a = SourceId::of_bytes(b"a1\na2\na3\na4\n");
    let b = SourceId::of_bytes(b"b1\nb2\nb3\nb4\nb5\n");
    let c = SourceId::of_bytes(b"c1\n");
    let r = Reference::with_range;
    let refs = vec![
        r(a, RefRange::Lines { first: 1, last: 2 }),
        r(b, RefRange::Lines { first: 2, last: 2 }),
        r(a, RefRange::Bytes { first: 6, last: 11 }),
        r(
            b,
            RefRange::Bytes {
                first: 10,
                last: 12,
            },
        ),
        Reference::whole(SourceId::of_bytes(b"zzz")),
        r(c, RefRange::Lines { first: 2, last: 3 }),
    ];
    let summary = Summary::new(text, refs).map_err(|e| format!("{e:?}"))?;
    Ok((set, summary))
}

fn options(cap_bytes: u32, lang: Lang) -> BundleOptions {
    BundleOptions { cap_bytes, lang }
}
#[test]
fn u13_under_cap() -> Result<(), String> {
    let (set, summary) = fixture("Cache fixed.\nOpen: tests for b.\n".into())?;
    for (lang, expected) in [(Lang::En, EN), (Lang::ZhHant, ZH)] {
        let bundle =
            build_bundle(&summary, &set, &options(8000, lang)).map_err(|e| format!("{e:?}"))?;
        assert_eq!(bundle.rendered(), expected);
        assert_eq!(bundle.rendered().len(), expected.len());
        assert_eq!(bundle.summary_bytes_total(), 32);
        assert_eq!(bundle.summary_bytes_shown(), 32);
        assert_eq!(bundle.coverage_lines_omitted(), 0);
        assert_eq!(bundle.references(), summary.refs());
    }
    assert_eq!(EN.len(), 936);
    assert_eq!(ZH.len(), 920);
    Ok(())
}
#[test]
fn u13_over_cap() -> Result<(), String> {
    let (set, summary) = fixture("Long summary line.\n".repeat(40))?;
    for (cap, shown) in [(1200, 258), (1500, 558), (1000, 58)] {
        let bundle =
            build_bundle(&summary, &set, &options(cap, Lang::En)).map_err(|e| format!("{e:?}"))?;
        assert_eq!(bundle.summary_bytes_shown(), shown);
        assert_eq!(bundle.summary_bytes_total(), 760);
        assert_eq!(bundle.coverage_lines_omitted(), 0);
        assert_eq!(bundle.rendered().len(), cap as usize);
    }
    Ok(())
}
#[test]
fn u13_shed_and_error() -> Result<(), String> {
    let (set, original) = fixture(String::new())?;
    let refs = original.refs().iter().take(1).copied().collect();
    let summary =
        Summary::new(format!("{}\n", "S".repeat(50)), refs).map_err(|e| format!("{e:?}"))?;
    for (cap, p, d) in [
        (461, 51, 0),
        (447, 0, 0),
        (446, 42, 1),
        (332, 1, 2),
        (331, 0, 2),
        (239, 0, 3),
    ] {
        let bundle =
            build_bundle(&summary, &set, &options(cap, Lang::En)).map_err(|e| format!("{e:?}"))?;
        assert_eq!(bundle.summary_bytes_shown(), p);
        assert_eq!(bundle.coverage_lines_omitted(), d);
        if cap == 332 {
            assert_eq!(bundle.rendered(), SHED);
        }
    }
    assert_eq!(
        build_bundle(&summary, &set, &options(200, Lang::En)),
        Err(BundleError::ExceedsCap {
            required: 239,
            cap: 200
        })
    );
    assert_eq!(
        build_bundle(&summary, &set, &options(127, Lang::En)),
        Err(BundleError::CapOutOfRange { given: 127 })
    );
    Ok(())
}
#[test]
fn u13_char_boundary() -> Result<(), String> {
    let (set, summary) = fixture("快取".repeat(100))?;
    for (cap, shown) in [(950, 6), (1000, 57)] {
        let bundle =
            build_bundle(&summary, &set, &options(cap, Lang::En)).map_err(|e| format!("{e:?}"))?;
        assert_eq!(bundle.summary_bytes_shown(), shown);
    }
    for cap in 950..=1000 {
        let bundle =
            build_bundle(&summary, &set, &options(cap, Lang::En)).map_err(|e| format!("{e:?}"))?;
        assert_eq!(bundle.summary_bytes_shown() % 3, 0);
        assert!(bundle.summary_bytes_shown() < bundle.summary_bytes_total());
        assert!(bundle.rendered().len() <= cap as usize);
    }
    Ok(())
}
#[test]
fn u13_refs_always_kept() -> Result<(), String> {
    let (set, summary) = fixture("Cache fixed.\nOpen: tests for b.\n".into())?;
    assert_eq!(
        build_bundle(&summary, &set, &options(616, Lang::En)),
        Err(BundleError::ExceedsCap {
            required: 617,
            cap: 616,
        })
    );
    assert!(build_bundle(&summary, &set, &options(617, Lang::En)).is_ok());
    let threshold =
        build_bundle(&summary, &set, &options(617, Lang::En)).map_err(|e| format!("{e:?}"))?;
    assert_eq!(threshold.rendered().len(), 617);
    assert_eq!(threshold.summary_bytes_total(), 32);
    assert_eq!(threshold.summary_bytes_shown(), 0);
    assert_eq!(threshold.coverage_lines_omitted(), 4);
    assert!(
        threshold
            .rendered()
            .contains("[... summary cut, bytes omitted: 32]\n")
    );
    assert!(
        threshold
            .rendered()
            .ends_with("[... coverage lines omitted: 4]\n")
    );
    assert_eq!(threshold.references(), summary.refs());
    for cap in 128..=2000 {
        match build_bundle(&summary, &set, &options(cap, Lang::En)) {
            Ok(bundle) => {
                assert!(bundle.rendered().len() <= cap as usize);
                for reference in summary.refs() {
                    assert!(
                        bundle
                            .rendered()
                            .contains(&format!("- {}\n", reference.to_text()))
                    );
                }
            }
            Err(BundleError::ExceedsCap { .. }) => {}
            Err(error) => return Err(format!("{error:?}")),
        }
    }
    Ok(())
}
#[test]
fn u13_empty() -> Result<(), String> {
    let empty = Summary::new(String::new(), vec![]).map_err(|e| format!("{e:?}"))?;
    let result = build_bundle(&empty, &SourceSet::new(), &BundleOptions::default())
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        result.rendered(),
        concat!(
            "== handoff ==\nsummary:\n\nrefs (0):\n",
            "coverage: full=0 partial=0 none=0 unknown=0 out_of_bounds=0\n"
        )
    );
    let (set, _) = fixture(String::new())?;
    let result =
        build_bundle(&empty, &set, &options(150, Lang::En)).map_err(|e| format!("{e:?}"))?;
    assert_eq!(result.rendered(), EMPTY);
    assert_eq!(result.rendered().len(), 126);
    assert_eq!(result.summary_bytes_shown(), 0);
    assert_eq!(result.coverage_lines_omitted(), 3);
    Ok(())
}
const EN: &str = "== handoff ==\nsummary:\nCache fixed.\nOpen: tests for b.\n\nrefs (6):
- ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb#L1-2
- ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180#L2-2
- ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb#B6-11
- ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180#B10-12
- ref:17f165d5a5ba695f27c023a83aa2b3463e23810e360b7517127e90161eebabda
- ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f#L2-3
coverage: full=1 partial=1 none=1 unknown=1 out_of_bounds=1
partial ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180 \
uncovered L1-1 B6-9 B13-14
none ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f
unknown_source ref:17f165d5a5ba695f27c023a83aa2b3463e23810e360b7517127e90161eebabda
range_out_of_bounds ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f#L2-3
";
const ZH: &str = "== 交接 ==\n摘要：\nCache fixed.\nOpen: tests for b.\n\n引用 (6)：
- ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb#L1-2
- ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180#L2-2
- ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb#B6-11
- ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180#B10-12
- ref:17f165d5a5ba695f27c023a83aa2b3463e23810e360b7517127e90161eebabda
- ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f#L2-3
覆蓋：完整=1 部分=1 無=1 未知=1 越界=1
部分 ref:0b1b39c08dbbe069987e25eaa367fa5aa4fe955a3f8ac5ed6b8c794d24844180 \
未覆蓋 L1-1 B6-9 B13-14
無 ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f
未知來源 ref:17f165d5a5ba695f27c023a83aa2b3463e23810e360b7517127e90161eebabda
範圍越界 ref:1b35060c33bd673408add98a1e47d4b5e7916e529207c38100b39af08358444f#L2-3
";
const SHED: &str = "== handoff ==\nsummary:\nS\n[... summary cut, bytes omitted: 50]\nrefs (1):
- ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb#L1-2
coverage: full=0 partial=1 none=2 unknown=0 out_of_bounds=0
partial ref:6d8742cf3fcdfb468e9ff8df71e9baeaf88b08268a22e2f7e97abd423bb2c3eb uncovered L3-4
[... coverage lines omitted: 2]
";
const EMPTY: &str = "== handoff ==\nsummary:\n\nrefs (0):
coverage: full=0 partial=0 none=3 unknown=0 out_of_bounds=0
[... coverage lines omitted: 3]
";
