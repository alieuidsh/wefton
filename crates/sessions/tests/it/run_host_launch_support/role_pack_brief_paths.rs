//! Which brief-named files a role pack lists, and from which tree.

use super::*;

fn brief_naming(rig: &Rig, brief: &str) {
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert("text".into(), JsonValue::String(brief.into()));
            }
            Ok(None)
        })
        .unwrap();
}

fn seed_file(rig: &Rig, path: &str, body: &[u8]) {
    rig.fs
        .probe_paths
        .lock()
        .unwrap()
        .insert(path.into(), false);
    rig.fs
        .files
        .lock()
        .unwrap()
        .insert(path.into(), body.to_vec());
}

#[test]
fn brief_paths_keep_leading_dots_and_accept_backslashes() {
    let rig = rig();
    brief_naming(
        &rig,
        "See ./docs/guide.md, .github/ci.yml and crates\\notes.md.",
    );
    for path in [
        "/fixture/work/docs/guide.md",
        "/fixture/work/.github/ci.yml",
        "/fixture/work/crates/notes.md",
    ] {
        seed_file(&rig, path, b"body");
    }
    let text = run(&rig, "run1", true);
    for path in ["docs/guide.md", ".github/ci.yml", "crates/notes.md"] {
        let line = format!("{path} - related file, 4 bytes");
        assert!(text.contains(&line), "missing {line}: {text}");
    }
}

#[test]
fn reviewer_brief_files_come_from_the_review_copy() {
    let rig = review_rig();
    brief_naming(&rig, "Check crates/spec-auth.md please");
    let copy = format!("{}/crates/spec-auth.md", review_copy_dir());
    seed_file(&rig, "/worker/tree/crates/spec-auth.md", b"live tree words");
    seed_file(&rig, &copy, b"review copy words");
    let text = run(&rig, "run1", false);
    assert!(text.contains("review copy words"), "{text}");
    assert!(!text.contains("live tree words"), "{text}");
}
