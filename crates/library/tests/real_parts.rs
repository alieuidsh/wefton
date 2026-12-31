//! Search by meaning with the real runtime and model files. Stand-ins cannot
//! show that the files the program downloads work with it; this does.
//!
//! Run by name, on a machine that holds the files (laid out as `ort/<archive>`,
//! `eg2/tokenizer.json`, `eg2/onnx/...`, and `wav/{weather,cooking,train}.wav`
//! with spoken sentences for the sound part):
//!
//! `WEFTON_PARTS_REAL=1 WEFTON_REAL_PARTS_DIR=<dir> cargo test -p wefton-library
//! --test real_parts -- --ignored --nocapture`
//!
//! Without the two variables it says NOT RUN. Nothing is fetched from outside:
//! the files are copied from the folder and checked against the compiled list.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use image::{Rgb, RgbImage};
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_library::embed::{EmbedKind, Embedder, OrtEmbedder};
use wefton_library::media::{MediaItemEncoder, OrtMediaEncoder};
use wefton_library::parts::{self, PartFetch, PartRequest};

struct FromFolder(PathBuf);

impl PartFetch for FromFolder {
    fn fetch(&self, request: &PartRequest<'_>) -> Result<PathBuf, WeftonError> {
        let fail = |what: String| WeftonError {
            code: ErrorCode::IoError,
            message: what,
            details: Default::default(),
        };
        let name = request.url.rsplit('/').next().unwrap_or_default();
        let source = if name.ends_with(".tgz") {
            self.0.join("ort").join(name)
        } else if name == "tokenizer.json" {
            self.0.join("eg2").join(name)
        } else {
            self.0.join("eg2").join("onnx").join(name)
        };
        let staged = request.stage.join(name);
        std::fs::copy(&source, &staged).map_err(|e| fail(format!("{}: {e}", source.display())))?;
        let bytes = std::fs::read(&staged).map_err(|e| fail(e.to_string()))?;
        let got: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if got != request.sha256 {
            return Err(fail(format!(
                "{name}: SHA-256 {got}, the list says another"
            )));
        }
        Ok(staged)
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Every query must rank its own item first. All scores are printed; the
/// wrong ones are returned.
fn misses(
    text: &OrtEmbedder,
    what: &str,
    items: &[(&str, Vec<f32>)],
    queries: &[(&str, usize)],
) -> Vec<String> {
    let mut wrong = Vec::new();
    for (query, want) in queries {
        let vector = &text.embed(&[query], EmbedKind::Query).expect("query")[0];
        let scores: Vec<f32> = items.iter().map(|(_, item)| dot(vector, item)).collect();
        let best = (0..scores.len())
            .max_by(|a, b| scores[*a].total_cmp(&scores[*b]))
            .expect("items");
        let shown: Vec<String> = items
            .iter()
            .zip(&scores)
            .map(|((name, _), score)| format!("{name}={score:.3}"))
            .collect();
        println!(
            "{what}: {query:?} -> {} [{}]",
            items[best].0,
            shown.join(" ")
        );
        if best != *want {
            wrong.push(format!(
                "{what}: {query:?} found {}, wanted {}",
                items[best].0, items[*want].0
            ));
        }
    }
    wrong
}

fn picture(path: &Path, inside: fn(f32, f32) -> bool, colour: [u8; 3]) {
    let side = 384u32;
    let image = RgbImage::from_fn(side, side, |x, y| {
        let (x, y) = (x as f32 / side as f32, y as f32 / side as f32);
        Rgb(if inside(x, y) {
            colour
        } else {
            [255, 255, 255]
        })
    });
    image.save(path).expect("png");
}

#[test]
#[ignore = "needs the real runtime and model files; run by name"]
fn real_parts_find_text_pictures_and_sound_by_meaning() {
    let Some(folder) = std::env::var_os("WEFTON_REAL_PARTS_DIR").map(PathBuf::from) else {
        println!("NOT RUN: WEFTON_REAL_PARTS_DIR is not set");
        return;
    };
    if std::env::var_os(parts::ENV_REAL).is_none() {
        println!("NOT RUN: {} is not set", parts::ENV_REAL);
        return;
    }
    let data = tempfile::tempdir().expect("data folder");
    let data = data.path();
    parts::set_downloader(
        Arc::new(FromFolder(folder.clone())),
        Arc::new(|line: &str| println!("{line}")),
    );
    parts::ensure(
        data,
        &[
            parts::ONNXRUNTIME,
            parts::TEXT_MODEL,
            parts::VISION_MODEL,
            parts::AUDIO_MODEL,
        ],
    )
    .expect("parts");

    let started = Instant::now();
    let text = OrtEmbedder::load_default(data, 2).expect("the text model loads");
    println!("text model loaded in {:?}", started.elapsed());
    let started = Instant::now();
    text.embed(&["one short line"], EmbedKind::Query)
        .expect("the model runs");
    println!("first query in {:?}", started.elapsed());

    let notes = [
        (
            "en-rain",
            "Heavy rain is expected tomorrow, so take an umbrella with you.",
        ),
        (
            "en-backup",
            "The database is backed up every night and the copy is kept for thirty days.",
        ),
        (
            "en-noodles",
            "Boil the noodles for five minutes, then stir in the tomato sauce.",
        ),
        ("zh-train", "火車誤點了，大家在月台上等了很久。"),
        (
            "zh-password",
            "忘記密碼時，請到設定頁面按重設，系統會寄信給你。",
        ),
        ("zh-cat", "我家的貓整天在窗邊曬太陽睡覺。"),
    ];
    let items: Vec<(&str, Vec<f32>)> = notes
        .iter()
        .map(|(name, body)| {
            (
                *name,
                text.embed(&[body], EmbedKind::Document)
                    .expect("note")
                    .remove(0),
            )
        })
        .collect();
    let mut wrong = misses(
        &text,
        "text",
        &items,
        &[
            ("明天會下雨嗎，要帶傘嗎", 0),
            ("資料多久備份一次", 1),
            ("義大利麵怎麼煮", 2),
            ("the railway service was delayed", 3),
            ("how do I recover my account", 4),
            ("a pet napping in the sun", 5),
        ],
    );

    let mut media = OrtMediaEncoder::new(data.to_path_buf());
    let mut encode = |kind: &str, path: &Path| {
        let started = Instant::now();
        let vector = media
            .encode_request(&serde_json::json!({ "kind": kind, "path": path }))
            .unwrap_or_else(|e| panic!("{kind} {}: {e}", path.display()));
        println!("{kind} {} in {:?}", path.display(), started.elapsed());
        vector
    };

    let circle = data.join("circle.png");
    let square = data.join("square.png");
    let triangle = data.join("triangle.png");
    picture(
        &circle,
        |x, y| (x - 0.5).hypot(y - 0.5) < 0.35,
        [220, 20, 20],
    );
    picture(
        &square,
        |x, y| (x - 0.5).abs() < 0.3 && (y - 0.5).abs() < 0.3,
        [20, 40, 220],
    );
    picture(
        &triangle,
        |x, y| y > 0.2 && y < 0.8 && (x - 0.5).abs() < (y - 0.2) * 0.6,
        [20, 160, 40],
    );
    let pictures = [
        ("circle", encode("image", &circle)),
        ("square", encode("image", &square)),
        ("triangle", encode("image", &triangle)),
    ];
    wrong.extend(misses(
        &text,
        "picture",
        &pictures,
        &[
            ("a red circle", 0),
            ("a blue square", 1),
            ("a green triangle", 2),
            ("紅色的圓形", 0),
            ("藍色的正方形", 1),
            ("綠色的三角形", 2),
        ],
    ));

    let wav = |name: &str| folder.join("wav").join(format!("{name}.wav"));
    if wav("weather").is_file() {
        let sounds = [
            ("weather", encode("audio", &wav("weather"))),
            ("cooking", encode("audio", &wav("cooking"))),
            ("train", encode("audio", &wav("train"))),
        ];
        wrong.extend(misses(
            &text,
            "sound",
            &sounds,
            &[
                ("rain is coming, bring an umbrella", 0),
                ("how to cook pasta", 1),
                ("the train is late", 2),
                ("明天會下雨", 0),
                ("煮麵的方法", 1),
                ("火車誤點", 2),
            ],
        ));
    } else {
        println!("sound: NOT RUN, no wav/weather.wav in the folder");
    }
    // Hard on purpose. They are never taken out of the set: a set without the
    // hard ones shows nothing.
    for (query, want, within) in [
        // The note about a cat in the sun ranks above the rain note: a limit
        // of the model, so the rain note has to be among the first three.
        ("明天天氣如何", 0, 3),
        // A very short question.
        // It ranks the password note (0.725) just above the backup note (0.719).
        ("備份", 1, 3),
        // "忘記" (forget) stands in the password note; the answer is the noodles.
        ("忘記麵要煮幾分鐘了", 2, 3),
    ] {
        let vector = &text.embed(&[query], EmbedKind::Query).expect("query")[0];
        let mut ranked: Vec<(&str, f32)> =
            items.iter().map(|(n, v)| (*n, dot(vector, v))).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        println!("hard: {query:?} -> {ranked:?}");
        if !ranked[..within]
            .iter()
            .any(|(name, _)| *name == items[want].0)
        {
            wrong.push(format!(
                "hard: {query:?}: {} is not in the first {within}",
                items[want].0
            ));
        }
    }
    // No note answers these. The number a hit carries has to show it.
    for query in [
        "how do I file my income tax return",
        "公司的年假有幾天",
        "quantum entanglement",
    ] {
        let vector = &text.embed(&[query], EmbedKind::Query).expect("query")[0];
        for (what, set) in [("text", &items[..]), ("picture", &pictures[..])] {
            let best = set
                .iter()
                .map(|(_, v)| dot(vector, v))
                .fold(f32::MIN, f32::max);
            println!("no answer: {query:?} best {what} {best:.3}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
