//! ACCEPTANCE:
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rusqlite::{Connection, params};
use std::io::Cursor;
use std::time::Duration;
use wefton_library::media::{
    ChildLaunchSpec, IMAGE_MAX_SOFT_TOKENS, MediaIndex, index_media, media_error_bilingual,
    preprocess_image_bytes, preprocess_wav_bytes, video_sample_timestamps_secs,
};
use wefton_library::{AddRequest, Registry};

const DDL: &str = "
PRAGMA foreign_keys=ON;
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    ord INTEGER NOT NULL,
    heading_path TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL,
    meta TEXT NOT NULL DEFAULT '{}',
    UNIQUE(path, ord)
);
";

fn gradient_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            img.put_pixel(x, y, Rgb([(x % 256) as u8, (y % 256) as u8, 128]));
        }
    }
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

fn synth_wav(sample_rate: u32, channels: u16, seconds: usize) -> Vec<u8> {
    let frames = sample_rate as usize * seconds;
    let data_bytes = frames * usize::from(channels) * 2;
    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = channels * 2;
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for i in 0..frames {
        let t = (i as f64) / f64::from(sample_rate);
        let sample = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 16000.0) as i16;
        for _ in 0..channels {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }
    out
}

#[test]
fn image_and_wav_preprocessors_enforce_shapes_and_reject_corrupt() {
    for (w, h) in [(640, 480), (300, 900)] {
        let png = gradient_png(w, h);
        let prep = preprocess_image_bytes(&png).unwrap();
        assert!(prep.soft_tokens <= IMAGE_MAX_SOFT_TOKENS as usize);
        assert_eq!(prep.pixel_values.len(), prep.patches * 768);
        assert_eq!(prep.pixel_position_ids.len(), prep.patches);
        assert!(prep.pixel_values.iter().all(|v| (0.0..=1.0).contains(v)));
    }
    assert_eq!(
        preprocess_image_bytes(b"not an image"),
        Err("corrupt-image")
    );

    let wav = synth_wav(44_100, 2, 3);
    let audio = preprocess_wav_bytes(&wav).unwrap();
    assert_eq!(audio.sample_rate, 16_000);
    assert!((audio.samples.len() as i64 - 48_000).abs() <= 4);
    assert_eq!(preprocess_wav_bytes(b"badwav"), Err("corrupt-wav"));
}

// Use a real subprocess and binary stdio on both platforms. On Windows,
// python3.exe can be an App Execution Alias that exits without running Python.
#[cfg(windows)]
fn media_worker(item_timeout: Duration) -> ChildLaunchSpec {
    let script = r#"
$ErrorActionPreference = 'Stop'
$reader = [IO.BinaryReader]::new([Console]::OpenStandardInput())
$writer = [IO.BinaryWriter]::new([Console]::OpenStandardOutput())
while ($true) {
    try { $size = [Net.IPAddress]::NetworkToHostOrder($reader.ReadInt32()) }
    catch [IO.EndOfStreamException] { break }
    $req = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($size)) | ConvertFrom-Json
    if (![IO.Path]::IsPathRooted($req.path) -or ![IO.File]::Exists($req.path)) { exit 2 }
    $vec = switch ($req.rel_path) {
        'hang.png'  { [void]$reader.ReadByte() }
        'crash.png' { exit 42 }
        'bad.png'   { exit 7 }
        'red.png'   { 1,0,0,0 }
        'photo.png' { 1,0,0,0 }
        'blue.png'  { 0,1,0,0 }
        'good.png'  { 0,1,0,0 }
        'tone.wav'  { 0,1,0,0 }
        'clip.mp4'  { if (($req.meta | ConvertFrom-Json).t_s -eq 0) { 0.6,0.8,0,0 } else { 0.9,0.4,0,0 } }
        default     { exit 3 }
    }
    $reply = [Text.Encoding]::UTF8.GetBytes((@{ vector = $vec } | ConvertTo-Json -Compress))
    $writer.Write([Net.IPAddress]::HostToNetworkOrder($reply.Length))
    $writer.Write($reply)
    $writer.Flush()
}
"#;
    ChildLaunchSpec {
        program: "powershell.exe".into(),
        args: ["-NoProfile", "-NonInteractive", "-Command", script]
            .map(String::from)
            .into(),
        envs: vec![],
        item_timeout,
    }
}

#[cfg(not(windows))]
fn media_worker(item_timeout: Duration) -> ChildLaunchSpec {
    let script = r#"
import sys, struct, json, os
while True:
    hdr = sys.stdin.buffer.read(4)
    if len(hdr) < 4:
        break
    n = struct.unpack(">I", hdr)[0]
    req = json.loads(sys.stdin.buffer.read(n).decode())
    assert os.path.isabs(req["path"]) and os.path.isfile(req["path"]), req["path"]
    p = req["rel_path"]
    if p == "hang.png":
        sys.stdin.buffer.read(1)
    elif p == "crash.png":
        sys.exit(42)
    elif p == "bad.png":
        sys.exit(7)
    elif p in ("red.png", "photo.png"):
        vec = [1.0, 0.0, 0.0, 0.0]
    elif p in ("blue.png", "good.png", "tone.wav"):
        vec = [0.0, 1.0, 0.0, 0.0]
    elif p == "clip.mp4" and json.loads(req["meta"])["t_s"] == 0:
        vec = [0.6, 0.8, 0.0, 0.0]
    elif p == "clip.mp4":
        vec = [0.9, 0.4, 0.0, 0.0]
    else:
        sys.exit(3)
    out = json.dumps({"vector": vec}).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(out)) + out)
    sys.stdout.buffer.flush()
"#;
    ChildLaunchSpec {
        program: "python3".into(),
        args: vec!["-u".into(), "-c".into(), script.into()],
        envs: vec![],
        item_timeout,
    }
}

#[test]
fn media_child_lifecycle_timeout_crash_recovery_and_best_row_per_video() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("media-root");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("red.png"), gradient_png(64, 64)).unwrap();
    std::fs::write(root.join("hang.png"), gradient_png(64, 64)).unwrap();
    std::fs::write(root.join("crash.png"), gradient_png(64, 64)).unwrap();
    std::fs::write(root.join("blue.png"), gradient_png(64, 64)).unwrap();
    std::fs::write(root.join("clip.mp4"), b"video-fixture").unwrap();
    std::fs::write(root.join("song.mp3"), b"mp3-fixture").unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("mlib".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();

    let db_path = data.join("libraries/mlib/library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(DDL).unwrap();

    let add_chunk = |id: i64, path: &str, ord: i64, meta: &str| {
        let hash = format!("h-{path}");
        conn.execute(
            "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, ?2, 10, 1)",
            params![path, hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES (?1, ?2, ?3, '', 1, 1, ?4, ?2, ?5)",
            params![id, path, ord, hash, meta],
        )
        .unwrap();
    };
    add_chunk(1, "red.png", 0, r#"{"kind":"image"}"#);
    add_chunk(2, "hang.png", 0, r#"{"kind":"image"}"#);
    add_chunk(3, "crash.png", 0, r#"{"kind":"image"}"#);
    add_chunk(4, "blue.png", 0, r#"{"kind":"image"}"#);
    add_chunk(5, "clip.mp4", 0, r#"{"kind":"video_frame","t_s":0}"#);
    add_chunk(6, "clip.mp4", 1, r#"{"kind":"video_frame","t_s":2}"#);
    add_chunk(7, "song.mp3", 0, r#"{"kind":"audio"}"#);

    // The timeout includes interpreter startup and restarts after failed items.
    let spec = media_worker(if cfg!(windows) {
        Duration::from_secs(5)
    } else {
        Duration::from_secs(3)
    });

    let stats = index_media(&reg, "mlib", &writer(&conn), &spec, 100).unwrap();
    assert_eq!(stats.embedded, 4, "{stats:?}");
    assert!(
        stats
            .skipped
            .contains(&("hang.png".into(), "timeout".into())),
        "{stats:?}"
    );
    assert!(
        stats
            .skipped
            .contains(&("crash.png".into(), "child-crash".into())),
        "{stats:?}"
    );
    assert!(
        stats
            .skipped
            .contains(&("song.mp3".into(), "unsupported".into())),
        "{stats:?}"
    );

    let idx = MediaIndex::load(&conn).unwrap();
    assert_eq!(idx.len(), 4);
    let hits = idx.search(&[1.0, 0.0, 0.0, 0.0], 10);
    assert_eq!(
        hits.len(),
        3,
        "video clip must collapse to 1 best row: {hits:?}"
    );
    assert_eq!(hits[0].path, "red.png");
    assert_eq!(hits[1].path, "clip.mp4");
    assert_eq!(hits[1].chunk_id, 6);

    conn.execute("DELETE FROM files WHERE path='red.png'", [])
        .unwrap();
    let idx_after_del = MediaIndex::load(&conn).unwrap();
    assert_eq!(idx_after_del.len(), 3);
}

#[test]
fn log_mel_spectrogram_placeholder_expansion_and_child_loop_refusal() {
    use wefton_library::media::{
        AUDIO_PLACEHOLDER_TOKEN_ID, IMAGE_PLACEHOLDER_TOKEN_ID, MEL_BINS, OrtMediaEncoder,
        build_placeholder_token_ids, compute_log_mel_spectrogram, preprocess_wav_bytes, read_frame,
        run_media_child_loop, write_frame,
    };

    let wav = synth_wav(44_100, 2, 3);
    let prep = preprocess_wav_bytes(&wav).unwrap();
    let mel = compute_log_mel_spectrogram(&prep);
    assert_eq!(mel.n_mels, MEL_BINS);
    assert!(mel.frames >= 250, "frames={}", mel.frames);
    assert_eq!(mel.values.len(), mel.frames * MEL_BINS);
    assert_eq!(mel.attention_mask.len(), mel.frames);
    assert!(mel.values.iter().all(|v| v.is_finite()));
    assert!(mel.attention_mask.iter().all(|&m| m));

    let (img_ids, img_mask) = build_placeholder_token_ids(IMAGE_PLACEHOLDER_TOKEN_ID, 12).unwrap();
    // Start and end marks around the soft tokens, inside BOS and EOS.
    assert_eq!(img_ids.ncols(), 16);
    assert_eq!(img_mask.ncols(), 16);
    assert_eq!(
        [
            img_ids[[0, 0]],
            img_ids[[0, 1]],
            img_ids[[0, 14]],
            img_ids[[0, 15]]
        ],
        [2, 255_999, 258_882, 1]
    );
    assert_eq!(
        img_ids
            .iter()
            .filter(|&&t| t == IMAGE_PLACEHOLDER_TOKEN_ID)
            .count(),
        12
    );
    let (aud_ids, _) = build_placeholder_token_ids(AUDIO_PLACEHOLDER_TOKEN_ID, 8).unwrap();
    assert_eq!(
        aud_ids
            .iter()
            .filter(|&&t| t == AUDIO_PLACEHOLDER_TOKEN_ID)
            .count(),
        8
    );
    assert!(build_placeholder_token_ids(IMAGE_PLACEHOLDER_TOKEN_ID, 0).is_err());

    let tmp = tempfile::tempdir().unwrap();
    let png_path = tmp.path().join("red.png");
    std::fs::write(&png_path, gradient_png(64, 64)).unwrap();

    let mut enc = OrtMediaEncoder::new(tmp.path().join("data"));
    let mut in_buf = Vec::new();
    write_frame(
        &mut in_buf,
        &serde_json::json!({"kind": "image", "path": png_path.to_string_lossy()}),
    )
    .unwrap();
    let mut out_buf = Vec::new();
    run_media_child_loop(&mut in_buf.as_slice(), &mut out_buf, &mut enc).unwrap();
    let reply = read_frame(&mut out_buf.as_slice()).unwrap().unwrap();
    let err_msg = reply["error"].as_str().unwrap_or("");
    let detail = reply["message"].as_str().unwrap_or("");
    assert!(
        err_msg == "model-unavailable" && detail.contains("媒體模型不可用"),
        "expected stable model-unavailable code with bilingual detail, got {reply}"
    );
}

#[test]
fn media_ingest_indexes_image_audio_video_and_cascades_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("photo.png"), gradient_png(96, 96)).unwrap();
    std::fs::write(root.join("tone.wav"), synth_wav(16_000, 2, 1)).unwrap();
    std::fs::write(root.join("clip.mp4"), b"fake-mp4-header").unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("medingest".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let idx = reg.index("medingest").unwrap();
    assert_eq!(idx.json()["files_scanned"], 3);

    let conn = Connection::open(data.join("libraries/medingest/library.db")).unwrap();
    let img_meta: String = conn
        .query_row("SELECT meta FROM chunks WHERE path='photo.png'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(img_meta.contains("\"image\""), "{img_meta}");
    let wav_meta: String = conn
        .query_row("SELECT meta FROM chunks WHERE path='tone.wav'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(wav_meta.contains("\"audio\""), "{wav_meta}");
    let vid_count: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE path='clip.mp4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        vid_count >= 16,
        "expected video frame chunks, got {vid_count}"
    );

    std::fs::remove_file(root.join("photo.png")).unwrap();
    reg.index("medingest").unwrap();
    let img_after: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE path='photo.png'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(img_after, 0);
}

#[test]
fn wav_truncated_chunk_returns_corrupt_not_panic() {
    // Chunk header at EOF: fmt data would start at index 44 of a 44-byte file.
    // Old code indexed bytes[data_start] and panicked; must return a stable skip.
    let mut b = vec![0u8; 44];
    b[0..4].copy_from_slice(b"RIFF");
    b[8..12].copy_from_slice(b"WAVE");
    b[12..16].copy_from_slice(b"JUNK");
    b[16..20].copy_from_slice(&16u32.to_le_bytes());
    b[36..40].copy_from_slice(b"fmt ");
    b[40..44].copy_from_slice(&16u32.to_le_bytes());
    assert_eq!(preprocess_wav_bytes(&b), Err("corrupt-wav"));

    // Declared data size beyond EOF is truncation, not a silent short read.
    let mut good = synth_wav(16_000, 1, 1);
    let data_len = good.len();
    // Corrupt the RIFF size + data chunk size to claim 1s extra audio.
    let extra = 16_000u32 * 2;
    let riff_size = u32::from_le_bytes(good[4..8].try_into().unwrap()) + extra;
    good[4..8].copy_from_slice(&riff_size.to_le_bytes());
    let data_size_pos = data_len - (16_000 * 2) - 4;
    let data_size =
        u32::from_le_bytes(good[data_size_pos..data_size_pos + 4].try_into().unwrap()) + extra;
    good[data_size_pos..data_size_pos + 4].copy_from_slice(&data_size.to_le_bytes());
    assert_eq!(preprocess_wav_bytes(&good), Err("corrupt-wav"));

    // Absurd declared rate cannot blow up the resampler allocation.
    let mut rate = synth_wav(16_000, 1, 1);
    rate[24..28].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(preprocess_wav_bytes(&rate), Err("unsupported"));
}

#[test]
fn media_queue_failed_first_item_does_not_starve_second() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("bad.png"), b"not an image").unwrap();
    std::fs::write(root.join("good.png"), gradient_png(32, 32)).unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("starve".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let db_path = data.join("libraries/starve/library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(DDL).unwrap();
    for (id, path) in [(1i64, "bad.png"), (2i64, "good.png")] {
        let hash = format!("h-{path}");
        conn.execute(
            "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, ?2, 10, 1)",
            params![path, hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES (?1, ?2, 0, '', 1, 1, ?3, ?2, '{}')",
            params![id, path, hash],
        )
        .unwrap();
    }
    let spec = media_worker(Duration::from_secs(10));
    let first = index_media(&reg, "starve", &writer(&conn), &spec, 1).unwrap();
    assert_eq!(first.embedded, 0, "{first:?}");
    assert!(
        first
            .skipped
            .contains(&("bad.png".into(), "child-crash".into())),
        "{first:?}"
    );
    // Second call must make progress on good.png, not retry bad.png forever.
    let second = index_media(&reg, "starve", &writer(&conn), &spec, 1).unwrap();
    assert_eq!(second.embedded, 1, "{second:?}");
    let idx = MediaIndex::load(&conn).unwrap();
    let hits = idx.search(&[0.0, 1.0, 0.0, 0.0], 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "good.png");
    // Idempotent third run embeds nothing new and duplicates no rows.
    let third = index_media(&reg, "starve", &writer(&conn), &spec, 100).unwrap();
    assert_eq!(third.embedded, 0, "{third:?}");
    let count: i64 = conn
        .query_row("SELECT count(*) FROM media_vectors", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn media_index_pauses_when_memory_is_short_and_continues_later() {
    use wefton_library::embed::{clear_available_memory_for_test, set_available_memory_for_test};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("good.png"), gradient_png(32, 32)).unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("pausem".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let db_path = data.join("libraries/pausem/library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(DDL).unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES ('good.png', 'h', 10, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
         VALUES (1, 'good.png', 0, '', 1, 1, 'h', 'good.png', '{}')",
        [],
    )
    .unwrap();
    let spec = media_worker(Duration::from_secs(10));
    set_available_memory_for_test(Some(100));
    let paused = index_media(&reg, "pausem", &writer(&conn), &spec, 100).unwrap();
    clear_available_memory_for_test();
    assert!(paused.paused, "{paused:?}");
    assert_eq!(paused.embedded, 0, "{paused:?}");
    assert_eq!(paused.remaining, 1, "{paused:?}");
    let done = index_media(&reg, "pausem", &writer(&conn), &spec, 100).unwrap();
    assert!(!done.paused, "{done:?}");
    assert_eq!(done.embedded, 1, "{done:?}");
}

#[test]
fn log_mel_spectrogram_has_signal_dependent_golden_values() {
    use wefton_library::media::compute_log_mel_spectrogram;
    let wav = synth_wav(44_100, 2, 3);
    let prep = preprocess_wav_bytes(&wav).unwrap();
    let mel = compute_log_mel_spectrogram(&prep);
    assert_eq!(mel.frames, 299, "frames={}", mel.frames);
    // Deterministic across runs.
    let mel2 = compute_log_mel_spectrogram(&prep);
    assert_eq!(mel.values, mel2.values);
    // Not a constant floor: tone energy varies across mel bins.
    let min = mel.values.iter().copied().fold(f32::INFINITY, f32::min);
    let max = mel.values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(max - min > 1.0, "min={min} max={max}");
    // Golden sample: first frame, bins 20..24 of the 440 Hz fixture.
    let golden = [-0.5848f32, 2.4170, 3.3618, 3.3618];
    let base = 20;
    for (i, want) in golden.iter().enumerate() {
        assert!(
            (mel.values[base + i] - want).abs() < 0.05,
            "bin {}: got {} want {want}",
            base + i,
            mel.values[base + i]
        );
    }
    // Silence differs from tone: zeroing features must fail this test.
    let mut silent = prep.clone();
    silent.samples.fill(0.0);
    let mel_silence = compute_log_mel_spectrogram(&silent);
    assert_eq!(mel_silence.frames, mel.frames);
    let diff_bins = mel
        .values
        .iter()
        .zip(mel_silence.values.iter())
        .filter(|(a, b)| (*a - *b).abs() > 0.5)
        .count();
    assert!(
        diff_bins > mel.values.len() / 8,
        "tone vs silence differ in only {diff_bins} bins"
    );
}

/// One byte in the middle changed, the size the same and the time of writing
/// set back: the receipt still does not fit, so the bytes are read again.
#[test]
fn a_part_changed_in_place_with_its_time_set_back_is_set_aside() {
    use sha2::{Digest, Sha256};
    use std::io::{Seek as _, SeekFrom, Write as _};
    use wefton_library::parts::{Checked, check_file};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("weights.bin");
    let body = vec![7_u8; 300_000];
    let pin: String = Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(&path, &body).unwrap();
    let check = || check_file(&path, body.len() as u64, &pin).unwrap();
    assert!(matches!(check(), Checked::Good(_)));
    assert!(matches!(check(), Checked::Good(_)), "by the receipt");
    let written = std::fs::metadata(&path).unwrap().modified().unwrap();
    // Past the clock step of the file system.
    std::thread::sleep(Duration::from_millis(30));
    let mut file = std::fs::File::options().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(150_000)).unwrap();
    file.write_all(&[8]).unwrap();
    file.set_modified(written).unwrap();
    drop(file);
    assert!(matches!(check(), Checked::Damaged));
    assert!(!path.exists() && tmp.path().join("weights.bin.damaged").is_file());
    assert!(matches!(check(), Checked::Missing));
}

#[test]
fn media_error_codes_all_have_bilingual_text_and_video_midpoint() {
    for code in [
        "timeout",
        "child-crash",
        "child-error",
        "corrupt-image",
        "corrupt-wav",
        "unsupported",
        "no-ffmpeg",
    ] {
        let (en, zh) = media_error_bilingual(code);
        assert!(!en.is_empty() && !zh.is_empty(), "{code}");
        assert_ne!(en, zh, "{code}");
    }
    let (en, _) = media_error_bilingual("something-new");
    assert!(!en.is_empty());

    let none_times = video_sample_timestamps_secs(None);
    assert_eq!(none_times.len(), 16);
    let five = video_sample_timestamps_secs(Some(5));
    assert!(five.contains(&2), "{five:?}");
    assert!(five.iter().all(|&t| t == 0 || t <= 5), "{five:?}");
}

#[test]
fn media_ingest_round_trip_vectors_are_searchable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("photo.png"), gradient_png(48, 48)).unwrap();
    std::fs::write(root.join("tone.wav"), synth_wav(16_000, 1, 1)).unwrap();

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("roundtrip".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("roundtrip").unwrap();
    let spec = media_worker(Duration::from_secs(30));
    let db_path = data.join("libraries/roundtrip/library.db");
    let conn = Connection::open(&db_path).unwrap();
    let stats = index_media(&reg, "roundtrip", &writer(&conn), &spec, 100).unwrap();
    assert!(stats.embedded >= 2, "{stats:?}");
    let idx = MediaIndex::load(&conn).unwrap();
    let photo = idx.search(&[1.0, 0.0, 0.0, 0.0], 5);
    assert!(
        !photo.is_empty() && photo[0].path.ends_with("photo.png"),
        "{photo:?}"
    );
    let tone = idx.search(&[0.0, 1.0, 0.0, 0.0], 5);
    assert!(
        !tone.is_empty() && tone[0].path.ends_with("tone.wav"),
        "{tone:?}"
    );
}

/// Every text is far from every question; the media rows of the stand-in
/// child are what can match.
struct FarText;

impl wefton_library::embed::Embedder for FarText {
    fn embed(
        &self,
        texts: &[&str],
        kind: wefton_library::embed::EmbedKind,
    ) -> Result<Vec<Vec<f32>>, wefton_foundation::core_error::WeftonError> {
        let vector = match kind {
            wefton_library::embed::EmbedKind::Query => vec![1.0, 0.0, 0.0, 0.0],
            wefton_library::embed::EmbedKind::Document => vec![0.0, 0.0, 1.0, 0.0],
        };
        Ok(vec![vector; texts.len()])
    }
}

#[test]
fn a_media_hit_keeps_the_score_of_its_content_not_of_its_file_name() {
    use wefton_library::search::{FindMode, HybridFindRequest};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("photo.png"), gradient_png(48, 48)).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("media".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("media").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/media/library.db")).unwrap();
    index_media(
        &reg,
        "media",
        &writer(&conn),
        &media_worker(Duration::from_secs(30)),
        10,
    )
    .unwrap();
    wefton_library::embed::embed_missing(&writer(&conn), &FarText, 10).unwrap();
    let mut request = HybridFindRequest::new("zzz");
    request.mode = FindMode::Vector;
    let found = reg
        .hybrid_find(
            &wefton_library::keyword::Fts5Backend::new(|text| {
                text.split_whitespace().map(str::to_owned).collect()
            }),
            Some(&FarText),
            None,
            &request,
        )
        .unwrap();
    assert!(found.hits[0].similarity.unwrap() > 0.99, "{:?}", found.hits);
}

/// Rows made the way an earlier build made them are never scored, and the
/// next index makes them again.
#[test]
fn media_rows_of_another_recipe_are_not_scored_and_are_made_again() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("photo.png"), gradient_png(48, 48)).unwrap();
    std::fs::write(root.join("tone.wav"), synth_wav(16_000, 1, 1)).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("old".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("old").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/old/library.db")).unwrap();
    let spec = media_worker(Duration::from_secs(30));
    assert_eq!(
        index_media(&reg, "old", &writer(&conn), &spec, 10)
            .unwrap()
            .embedded,
        2
    );
    // The same rows as an earlier build left them: each points at the other
    // question, so a row that is still scored answers wrongly.
    conn.execute(
        "UPDATE media_vectors SET recipe = replace(recipe, 'proc-v2', 'proc-v1')",
        [],
    )
    .unwrap();
    assert!(MediaIndex::load(&conn).unwrap().is_empty(), "never mixed");
    let stats = index_media(&reg, "old", &writer(&conn), &spec, 1).unwrap();
    assert_eq!((stats.embedded, stats.remaining), (1, 1), "{stats:?}");
    assert_eq!(MediaIndex::load(&conn).unwrap().len(), 1);
    let stats = index_media(&reg, "old", &writer(&conn), &spec, 10).unwrap();
    assert_eq!((stats.embedded, stats.remaining), (1, 0), "{stats:?}");
    let index = MediaIndex::load(&conn).unwrap();
    assert!(
        index.search(&[1.0, 0.0, 0.0, 0.0], 1)[0]
            .path
            .ends_with("photo.png")
    );
    assert!(
        index.search(&[0.0, 1.0, 0.0, 0.0], 1)[0]
            .path
            .ends_with("tone.wav")
    );
}

/// The wrong file cannot be moved away: it is still never used.
#[cfg(unix)]
#[test]
fn a_damaged_part_that_cannot_be_set_aside_is_not_used() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("fixed");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("weights.bin");
    std::fs::write(&path, b"other bytes").unwrap();
    let pin = "0".repeat(64);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let checked = wefton_library::parts::check_file(&path, 11, &pin);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Root writes there anyway; then the file is moved. Never is it good.
    assert!(
        !matches!(checked, Ok(wefton_library::parts::Checked::Good(_))),
        "{checked:?}"
    );
}

/// Three passing failures do not lose a picture whose old row is no longer
/// scored: it is counted, named, and made after a day or on request.
#[test]
fn a_failing_file_stays_counted_and_named_and_is_tried_again() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("photo.png"), gradient_png(48, 48)).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("lost".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("lost").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/lost/library.db")).unwrap();
    let good = media_worker(Duration::from_secs(30));
    index_media(&reg, "lost", &writer(&conn), &good, 10).unwrap();
    conn.execute("UPDATE media_vectors SET recipe = 'old-recipe'", [])
        .unwrap();
    // A child that ends before it answers.
    let mut crashing = good.clone();
    crashing.args = vec!["-c".into(), "raise SystemExit(42)".into()];
    for _ in 0..3 {
        let stats = index_media(&reg, "lost", &writer(&conn), &crashing, 10).unwrap();
        assert_eq!((stats.skipped.len(), stats.remaining), (1, 1), "{stats:?}");
    }
    let named = wefton_library::media::failed_media(&conn).unwrap();
    assert_eq!(named, [("photo.png".to_owned(), "child-crash".to_owned())]);
    // Left alone for now, and still counted.
    let stats = index_media(&reg, "lost", &writer(&conn), &good, 10).unwrap();
    assert_eq!((stats.embedded, stats.remaining), (0, 1), "{stats:?}");
    // A day later the next run makes it.
    conn.execute(
        "UPDATE media_failures SET updated_at = updated_at - 86401",
        [],
    )
    .unwrap();
    let stats = index_media(&reg, "lost", &writer(&conn), &good, 10).unwrap();
    assert_eq!((stats.embedded, stats.remaining), (1, 0), "{stats:?}");
    assert!(
        wefton_library::media::failed_media(&conn)
            .unwrap()
            .is_empty()
    );
    let left: i64 = conn
        .query_row("SELECT count(*) FROM media_failures", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0, "a success clears the count");
    // Failures under an earlier recipe do not count against this one.
    conn.execute_batch(
        "UPDATE media_vectors SET recipe = 'old-recipe'; \
         INSERT INTO media_failures(content, kind, recipe, attempts, last_reason, updated_at) \
         SELECT content_hash, 'image', 'older-recipe', 3, 'child-crash', 9999999999 FROM files;",
    )
    .unwrap();
    let stats = index_media(&reg, "lost", &writer(&conn), &good, 10).unwrap();
    assert_eq!((stats.embedded, stats.remaining), (1, 0), "{stats:?}");
}

#[cfg(not(windows))]
fn logging_video_worker(log: &std::path::Path, fail_from_ts: Option<u64>) -> ChildLaunchSpec {
    let script = r#"
import sys, struct, json, os
log_path = sys.argv[1]
fail_from = None if sys.argv[2] == "" else int(sys.argv[2])
while True:
    hdr = sys.stdin.buffer.read(4)
    if len(hdr) < 4:
        break
    n = struct.unpack(">I", hdr)[0]
    req = json.loads(sys.stdin.buffer.read(n).decode())
    p = req["rel_path"]
    t_s = json.loads(req["meta"]).get("t_s", 0)
    with open(log_path, "a") as f:
        f.write(f"{p}:{t_s}\n")
    if p == "bad.mp4":
        sys.exit(42)
    if p == "partial.mp4" and fail_from is not None and t_s >= fail_from:
        sys.exit(42)
    out = json.dumps({"vector": [1.0, 0.0, 0.0, 0.0]}).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(out)) + out)
    sys.stdout.buffer.flush()
"#;
    ChildLaunchSpec {
        program: "python3".into(),
        args: vec![
            "-u".into(),
            "-c".into(),
            script.into(),
            log.to_string_lossy().into_owned(),
            fail_from_ts.map(|t| t.to_string()).unwrap_or_default(),
        ],
        envs: vec![],
        item_timeout: Duration::from_secs(30),
    }
}

#[cfg(windows)]
fn logging_video_worker(log: &std::path::Path, fail_from_ts: Option<u64>) -> ChildLaunchSpec {
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$log = '{log}'
$failFrom = '{fail_from}'
$reader = [IO.BinaryReader]::new([Console]::OpenStandardInput())
$writer = [IO.BinaryWriter]::new([Console]::OpenStandardOutput())
while ($true) {{
    try {{ $size = [Net.IPAddress]::NetworkToHostOrder($reader.ReadInt32()) }}
    catch [IO.EndOfStreamException] {{ break }}
    $req = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($size)) | ConvertFrom-Json
    $p = $req.rel_path
    $t = ($req.meta | ConvertFrom-Json).t_s
    if ($null -eq $t) {{ $t = 0 }}
    Add-Content -Path $log -Value "$($p):$($t)"
    if ($p -eq 'bad.mp4') {{ exit 42 }}
    if ($p -eq 'partial.mp4' -and $failFrom -ne '' -and [int]$t -ge [int]$failFrom) {{ exit 42 }}
    $reply = [Text.Encoding]::UTF8.GetBytes((@{{ vector = @(1,0,0,0) }} | ConvertTo-Json -Compress))
    $writer.Write([Net.IPAddress]::HostToNetworkOrder($reply.Length))
    $writer.Write($reply)
    $writer.Flush()
}}
"#,
        log = log.to_string_lossy().replace('\'', "''"),
        fail_from = fail_from_ts.map(|t| t.to_string()).unwrap_or_default(),
    );
    ChildLaunchSpec {
        program: "powershell.exe".into(),
        args: ["-NoProfile", "-NonInteractive", "-Command", &script]
            .map(String::from)
            .into(),
        envs: vec![],
        item_timeout: Duration::from_secs(30),
    }
}

/// One bad 16-frame video counts as one file failure per run: its remaining
/// frames wait, the good picture behind it finishes in the first run, the file
/// is parked and named once after three runs, and `--retry-failed` brings it
/// back. A video that dies after some frames succeed keeps the finished ones.
#[test]
fn a_bad_video_counts_as_one_file_and_keeps_finished_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("bad.mp4"), b"bad-video-bytes").unwrap();
    std::fs::write(root.join("good.png"), gradient_png(48, 48)).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("vid".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("vid").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/vid/library.db")).unwrap();
    let frames: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE path = 'bad.mp4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(frames, 16);

    let log = tmp.path().join("calls.log");
    let worker = logging_video_worker(&log, None);
    let calls = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    // Run 1: bad.mp4 tried once, good.png done right away.
    let s1 = index_media(&reg, "vid", &writer(&conn), &worker, 100).unwrap();
    assert_eq!(s1.embedded, 1, "{s1:?}");
    assert_eq!(
        s1.skipped,
        [("bad.mp4".to_owned(), "child-crash".to_owned())]
    );
    assert_eq!(s1.remaining, 16, "{s1:?}");
    let c1 = calls();
    assert_eq!(
        c1.iter().filter(|l| l.starts_with("bad.mp4:")).count(),
        1,
        "{c1:?}"
    );
    assert_eq!(
        c1.iter().filter(|l| l.starts_with("good.png:")).count(),
        1,
        "{c1:?}"
    );
    assert!(
        wefton_library::media::failed_media(&conn)
            .unwrap()
            .is_empty()
    );

    // Runs 2 and 3: one try per run; parked and named once after run 3.
    for run in 2..=3 {
        let s = index_media(&reg, "vid", &writer(&conn), &worker, 100).unwrap();
        assert_eq!(s.embedded, 0, "run {run}: {s:?}");
        assert_eq!(
            s.skipped,
            [("bad.mp4".to_owned(), "child-crash".to_owned())]
        );
        assert_eq!(s.remaining, 16, "run {run}: {s:?}");
        let c = calls();
        assert_eq!(
            c.iter().filter(|l| l.starts_with("bad.mp4:")).count(),
            run,
            "{c:?}"
        );
    }
    assert_eq!(
        wefton_library::media::failed_media(&conn).unwrap(),
        [("bad.mp4".to_owned(), "child-crash".to_owned())]
    );

    // Parked: fourth run does not call the child for bad.mp4.
    let s4 = index_media(&reg, "vid", &writer(&conn), &worker, 100).unwrap();
    assert_eq!(
        (s4.embedded, s4.skipped.len(), s4.remaining),
        (0, 0, 16),
        "{s4:?}"
    );
    assert_eq!(
        calls().iter().filter(|l| l.starts_with("bad.mp4:")).count(),
        3
    );

    // --retry-failed brings it back for one try per run.
    wefton_library::media::forget_media_failures(&reg, "vid").unwrap();
    assert!(
        wefton_library::media::failed_media(&conn)
            .unwrap()
            .is_empty()
    );
    let s5 = index_media(&reg, "vid", &writer(&conn), &worker, 100).unwrap();
    assert_eq!(
        s5.skipped,
        [("bad.mp4".to_owned(), "child-crash".to_owned())]
    );
    assert_eq!(s5.remaining, 16, "{s5:?}");
    assert_eq!(
        calls().iter().filter(|l| l.starts_with("bad.mp4:")).count(),
        4
    );

    // A video where one frame fails keeps the frames that already succeeded.
    let p_root = tmp.path().join("partial-root");
    std::fs::create_dir_all(&p_root).unwrap();
    std::fs::write(p_root.join("partial.mp4"), b"partial-video-bytes").unwrap();
    reg.add(AddRequest {
        root: p_root,
        scope: "global".into(),
        id: Some("part".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("part").unwrap();
    let p_conn = Connection::open(tmp.path().join("data/libraries/part/library.db")).unwrap();
    let p_log = tmp.path().join("partial.log");
    let failing = logging_video_worker(&p_log, Some(4));
    let ps1 = index_media(&reg, "part", &writer(&p_conn), &failing, 100).unwrap();
    assert_eq!(ps1.embedded, 2, "{ps1:?}");
    assert_eq!(
        ps1.skipped,
        [("partial.mp4".to_owned(), "child-crash".to_owned())]
    );
    assert_eq!(ps1.remaining, 14, "{ps1:?}");
    assert_eq!(MediaIndex::load(&p_conn).unwrap().len(), 2);

    // Subsequent runs still keep those 2 finished frames and park after 3.
    for _ in 2..=3 {
        let ps = index_media(&reg, "part", &writer(&p_conn), &failing, 100).unwrap();
        assert_eq!((ps.embedded, ps.remaining), (0, 14), "{ps:?}");
        assert_eq!(MediaIndex::load(&p_conn).unwrap().len(), 2);
    }
    assert_eq!(
        wefton_library::media::failed_media(&p_conn).unwrap(),
        [("partial.mp4".to_owned(), "child-crash".to_owned())]
    );

    // Once the child succeeds after retry, the remaining 14 frames finish and clear the ledger.
    wefton_library::media::forget_media_failures(&reg, "part").unwrap();
    let healed = logging_video_worker(&p_log, None);
    let ps4 = index_media(&reg, "part", &writer(&p_conn), &healed, 100).unwrap();
    assert_eq!(
        (ps4.embedded, ps4.skipped.len(), ps4.remaining),
        (14, 0, 0),
        "{ps4:?}"
    );
    assert_eq!(MediaIndex::load(&p_conn).unwrap().len(), 16);
    assert!(
        wefton_library::media::failed_media(&p_conn)
            .unwrap()
            .is_empty()
    );
}

#[cfg(not(windows))]
fn kind_aware_worker(log: &std::path::Path) -> ChildLaunchSpec {
    let script = r#"
import sys, struct, json
log_path = sys.argv[1]
while True:
    hdr = sys.stdin.buffer.read(4)
    if len(hdr) < 4:
        break
    n = struct.unpack(">I", hdr)[0]
    req = json.loads(sys.stdin.buffer.read(n).decode())
    p = req["rel_path"]
    kind = req["kind"]
    with open(log_path, "a") as f:
        f.write(f"{p}:{kind}\n")
    if kind == "image":
        out = json.dumps({"error": "corrupt-image"}).encode()
    else:
        out = json.dumps({"vector": [1.0, 0.0, 0.0, 0.0]}).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(out)) + out)
    sys.stdout.buffer.flush()
"#;
    ChildLaunchSpec {
        program: "python3".into(),
        args: vec![
            "-u".into(),
            "-c".into(),
            script.into(),
            log.to_string_lossy().into_owned(),
        ],
        envs: vec![],
        item_timeout: Duration::from_secs(30),
    }
}

#[cfg(windows)]
fn kind_aware_worker(log: &std::path::Path) -> ChildLaunchSpec {
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$log = '{log}'
$reader = [IO.BinaryReader]::new([Console]::OpenStandardInput())
$writer = [IO.BinaryWriter]::new([Console]::OpenStandardOutput())
while ($true) {{
    try {{ $size = [Net.IPAddress]::NetworkToHostOrder($reader.ReadInt32()) }}
    catch [IO.EndOfStreamException] {{ break }}
    $req = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($size)) | ConvertFrom-Json
    Add-Content -Path $log -Value "$($req.rel_path):$($req.kind)"
    if ($req.kind -eq 'image') {{
        $reply = [Text.Encoding]::UTF8.GetBytes((@{{ error = 'corrupt-image' }} | ConvertTo-Json -Compress))
    }} else {{
        $reply = [Text.Encoding]::UTF8.GetBytes((@{{ vector = @(1,0,0,0) }} | ConvertTo-Json -Compress))
    }}
    $writer.Write([Net.IPAddress]::HostToNetworkOrder($reply.Length))
    $writer.Write($reply)
    $writer.Flush()
}}
"#,
        log = log.to_string_lossy().replace('\'', "''"),
    );
    ChildLaunchSpec {
        program: "powershell.exe".into(),
        args: ["-NoProfile", "-NonInteractive", "-Command", &script]
            .map(String::from)
            .into(),
        envs: vec![],
        item_timeout: Duration::from_secs(30),
    }
}

/// Identical bytes stored as a picture and as a video have different decoders,
/// so an image failure must never skip, park, or name the video.
#[test]
fn same_bytes_as_picture_and_video_do_not_share_failures() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let shared_bytes = b"identical-mp4-like-bytes-for-both-files";
    std::fs::write(root.join("a.png"), shared_bytes).unwrap();
    std::fs::write(root.join("b.mp4"), shared_bytes).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("same".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("same").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/same/library.db")).unwrap();
    let hashes: Vec<String> = conn
        .prepare("SELECT content_hash FROM files ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(hashes.len(), 2);
    assert_eq!(hashes[0], hashes[1], "fixture must share content_hash");

    let log = tmp.path().join("kind-calls.log");
    let worker = kind_aware_worker(&log);
    let stats = index_media(&reg, "same", &writer(&conn), &worker, 100).unwrap();
    assert_eq!(stats.embedded, 16, "{stats:?}");
    assert_eq!(
        stats.skipped,
        [("a.png".to_owned(), "corrupt-image".to_owned())],
        "{stats:?}"
    );
    assert_eq!(stats.remaining, 1, "{stats:?}");
    assert_eq!(
        wefton_library::media::failed_media(&conn).unwrap(),
        [("a.png".to_owned(), "corrupt-image".to_owned())]
    );
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(calls.iter().filter(|l| *l == "a.png:image").count(), 1);
    assert_eq!(calls.iter().filter(|l| *l == "b.mp4:video").count(), 16);
}

/// With a run limit equal to the bad video's frame count, skipping the rest of
/// the failed video's frames leaves budget for the good picture behind it.
#[test]
fn limit_is_filled_after_failed_file_frames_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("bad.mp4"), b"bad-video-bytes-limit").unwrap();
    std::fs::write(root.join("good.png"), gradient_png(48, 48)).unwrap();
    let reg = Registry::new(tmp.path().join("data"));
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("lim".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("lim").unwrap();
    let conn = Connection::open(tmp.path().join("data/libraries/lim/library.db")).unwrap();
    let log = tmp.path().join("limit-calls.log");
    let worker = logging_video_worker(&log, None);
    let stats = index_media(&reg, "lim", &writer(&conn), &worker, 16).unwrap();
    assert_eq!(stats.embedded, 1, "{stats:?}");
    assert_eq!(
        stats.skipped,
        [("bad.mp4".to_owned(), "child-crash".to_owned())],
        "{stats:?}"
    );
    assert_eq!(stats.remaining, 16, "{stats:?}");
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        calls.iter().filter(|l| l.starts_with("bad.mp4:")).count(),
        1,
        "{calls:?}"
    );
    assert_eq!(
        calls.iter().filter(|l| l.starts_with("good.png:")).count(),
        1,
        "{calls:?}"
    );
}

/// Two overlapping media indexers with a crashing reader must record every
/// failure (three failures = parked, not two), and a waiter behind an active
/// lock must wait briefly and report who holds it.
#[cfg(not(windows))]
#[test]
fn two_index_runs_at_once_count_three_crashes_not_two() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("crash.png"), gradient_png(48, 48)).unwrap();
    let data = tmp.path().join("data");
    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root,
        scope: "global".into(),
        id: Some("race".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index("race").unwrap();
    let db_path = data.join("libraries/race/library.db");

    // A worker that announces arrival, waits briefly so two unlocked runs
    // both snapshot attempts=0 before either fails, then exits 42.
    let marker = tmp.path().join("arrived");
    let script = r#"
import sys, struct, time, os
hdr = sys.stdin.buffer.read(4)
if len(hdr) == 4:
    n = struct.unpack(">I", hdr)[0]
    sys.stdin.buffer.read(n)
marker = sys.argv[1]
with open(marker, "a") as f:
    f.write("1\n")
deadline = time.time() + 0.35
while time.time() < deadline:
    with open(marker) as f:
        if len(f.readlines()) >= 2:
            break
    time.sleep(0.01)
sys.exit(42)
"#;
    let spec = ChildLaunchSpec {
        program: "python3".into(),
        args: vec![
            "-u".into(),
            "-c".into(),
            script.into(),
            marker.to_string_lossy().into_owned(),
        ],
        envs: vec![],
        item_timeout: Duration::from_secs(30),
    };

    // Part 1: two concurrent index_media_if_any calls serialize via index.lock.
    let r1 = Registry::new(data.clone());
    let r2 = Registry::new(data.clone());
    let s1 = spec.clone();
    let s2 = spec.clone();
    let t1 =
        std::thread::spawn(move || wefton_library::media::index_media_if_any(&r1, "race", &s1, 10));
    let t2 =
        std::thread::spawn(move || wefton_library::media::index_media_if_any(&r2, "race", &s2, 10));
    let o1 = t1.join().unwrap().unwrap().unwrap();
    let o2 = t2.join().unwrap().unwrap().unwrap();
    assert_eq!((o1.skipped.len(), o2.skipped.len()), (1, 1));
    let conn = Connection::open(&db_path).unwrap();
    let attempts_after_2: i64 = conn
        .query_row("SELECT attempts FROM media_failures", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        attempts_after_2, 2,
        "two overlapping crashes must count as 2"
    );
    assert!(
        wefton_library::media::failed_media(&conn)
            .unwrap()
            .is_empty()
    );
    // Third crash parks it.
    let c3 = Connection::open(&db_path).unwrap();
    index_media(&reg, "race", &writer(&c3), &spec, 10).unwrap();
    assert_eq!(
        wefton_library::media::failed_media(&conn).unwrap(),
        [("crash.png".to_owned(), "child-crash".to_owned())]
    );

    // Part 2: atomic SQL increment even when two direct index_media calls
    // snapshot attempts=0 concurrently without holding index.lock.
    conn.execute("DELETE FROM media_failures", []).unwrap();
    let _ = std::fs::remove_file(&marker);
    let r1 = Registry::new(data.clone());
    let r2 = Registry::new(data.clone());
    let s1 = spec.clone();
    let s2 = spec.clone();
    let d1 = db_path.clone();
    let d2 = db_path.clone();
    let t1 = std::thread::spawn(move || {
        let c = Connection::open(&d1).unwrap();
        let _ = c.busy_timeout(Duration::from_secs(5));
        index_media(&r1, "race", &writer(&c), &s1, 10)
    });
    let t2 = std::thread::spawn(move || {
        let c = Connection::open(&d2).unwrap();
        let _ = c.busy_timeout(Duration::from_secs(5));
        index_media(&r2, "race", &writer(&c), &s2, 10)
    });
    t1.join().unwrap().unwrap();
    t2.join().unwrap().unwrap();
    let attempts_direct: i64 = conn
        .query_row("SELECT attempts FROM media_failures", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        attempts_direct, 2,
        "concurrent snapshots must not lose a failure increment"
    );

    // Part 3: holding index.lock makes index_media_if_any wait briefly and
    // return Conflict naming the holder.
    let lock_path = data.join("libraries/race/index.lock");
    let mut lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    use std::io::Write as _;
    write!(lock_file, "pid=424242").unwrap();
    lock_file.flush().unwrap();
    lock_file.try_lock().unwrap();
    let started = std::time::Instant::now();
    let err = wefton_library::media::index_media_if_any(&reg, "race", &spec, 10).unwrap_err();
    assert_eq!(err.code, wefton_foundation::core_error::ErrorCode::Conflict);
    assert!(
        err.message.contains("424242"),
        "expected holder pid in conflict message: {}",
        err.message
    );
    assert!(
        err.message.contains("run indexing again") && err.message.contains("再次執行索引"),
        "expected retry instructions in both languages: {}",
        err.message
    );
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "expected bounded wait before conflict, got {:?}",
        started.elapsed()
    );
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    assert_eq!(path.file_name().unwrap(), "library.db");
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}
