//! What `doctor` says about the optional parts: ready, off, or what is
//! missing with the one command that repairs it. "ready" only after the part
//! has really been loaded.

use serde_json::{Value, json};
use std::path::Path;
use wefton_library::embed::{self, EmbedKind, Embedder as _, OrtEmbedder};
use wefton_library::parts;

fn row(status: &str, en: &str, zh: &str, repair: Option<String>) -> Value {
    let mut row = json!({"status": status, "message": en, "message_zh_tw": zh});
    if let Some(repair) = repair {
        row["repair"] = repair.into();
    }
    row
}

/// The model is loaded and embeds one short text.
fn try_model(data: &Path) -> Result<(), (bool, String)> {
    std::panic::catch_unwind(|| {
        OrtEmbedder::load_default(data, embed::DEFAULT_INTRA_THREADS)
            .and_then(|model| model.embed(&["ok"], EmbedKind::Query))
            .map(|_| ())
            .map_err(|error| (embed::is_model_integrity(&error), error.message))
    })
    .unwrap_or_else(|_| Err((false, "the ONNX Runtime library cannot be used".to_owned())))
}

fn meaning(data: &Path) -> Value {
    const ON: &str = "wefton settings set search.meaning on --actor human:<name>";
    const FETCH: &str = "wefton library index <id>";
    let stored = parts::meaning(data);
    let present =
        embed::detect_onnxruntime_lib(data).is_some() && embed::detect_model_files(data).is_some();
    if stored == Some(false) || (stored.is_none() && !present) {
        let size = parts::text_parts_megabytes();
        return row(
            "off",
            &format!(
                "Search by meaning is off; words are searched. Its parts are about {size} MB."
            ),
            &format!("語意搜尋沒有開啟，目前比對字詞。元件約 {size} MB。"),
            Some(ON.to_owned()),
        );
    }
    if !present {
        return if parts::catalog::find(parts::TEXT_MODEL).is_some() {
            row(
                "missing",
                "Switched on; the ONNX Runtime library or the text model is not here yet.",
                "已開啟；ONNX Runtime 或文字模型還沒下載。",
                Some(FETCH.to_owned()),
            )
        } else {
            row(
                "missing",
                "Switched on, but there is no download for this kind of machine.",
                "已開啟，但這種機器沒有可下載的元件。",
                Some("wefton settings set search.meaning off --actor human:<name>".to_owned()),
            )
        };
    }
    match try_model(data) {
        Ok(()) => row(
            "ready",
            "Search by meaning loads and runs on the CPU. It needs about 0.5 GB of free memory, about 1.5 GB while pictures or sounds are indexed.",
            "語意搜尋可以載入，使用 CPU 執行。需要約 0.5 GB 可用記憶體；建立圖片或聲音索引時約 1.5 GB。",
            None,
        ),
        // Set aside already; the next index fetches it.
        Err((true, error)) => {
            let (en, zh) = error.split_once(" / ").unwrap_or((&error, &error));
            row("missing", en, zh, Some(FETCH.to_owned()))
        }
        Err((false, error)) => row(
            "missing",
            &format!("A part is here but does not run: {error}"),
            &format!("元件存在但無法執行：{error}"),
            Some(format!(
                "rm -r '{}' '{}'",
                data.join("models").join(embed::MODEL_DIR_NAME).display(),
                data.join("runtimes").join("onnxruntime").display()
            )),
        ),
    }
}

fn scans(data: &Path, reader: bool) -> Value {
    if !cfg!(feature = "pdf") {
        return row(
            "off",
            "This build does not read PDF files.",
            "這個版本不讀取 PDF。",
            None,
        );
    }
    if wefton_library::ingest::pdf_detect::pdfium_loads(data).is_err() {
        return row(
            "not_supported",
            "Scanned PDF pages are not read in this version.",
            "這個版本不讀取 PDF 的掃描頁面。",
            None,
        );
    }
    if !reader {
        return row(
            "missing",
            "Pages can be drawn, but no Codex or Muse runtime is set up to read them.",
            "可以轉出頁面影像，但尚未設定可讀頁面的 Codex 或 Muse。",
            Some("wefton setup".to_owned()),
        );
    }
    row(
        "ready",
        "Pages are drawn here and read by your own Codex or Muse sign-in.",
        "頁面在本機轉成影像，由你自己的 Codex 或 Muse 登入讀取。",
        None,
    )
}

/// Other software often sets this variable. When search by meaning does not
/// work, say that it is not the way to give wefton a library.
fn name_ignored_variable(mut meaning: Value, set: bool) -> Value {
    if set && meaning["status"] == "missing" {
        for (key, line) in [
            (
                "message",
                " ORT_DYLIB_PATH is set and is not used: wefton loads only the library it downloads.",
            ),
            (
                "message_zh_tw",
                "已設定的 ORT_DYLIB_PATH 不會使用：wefton 只載入自己下載的函式庫。",
            ),
        ] {
            meaning[key] = format!("{}{line}", meaning[key].as_str().unwrap_or_default()).into();
        }
    }
    meaning
}

/// The `parts` object of the doctor report.
pub fn report(data: &Path, registered: &[Value]) -> Value {
    let reader = registered.iter().any(|runtime| {
        runtime["id"]
            .as_str()
            .is_some_and(|id| id.contains("codex") || id.contains("muse"))
    });
    json!({
        "searchByMeaning": name_ignored_variable(
            meaning(data),
            std::env::var_os("ORT_DYLIB_PATH").is_some(),
        ),
        "scans": scans(data, reader),
        "npu": row(
            "not_supported",
            "NPU: not supported by this version; search by meaning runs on the CPU.",
            "NPU：這個版本不支援；語意搜尋使用 CPU。",
            None,
        ),
    })
}
