//! The optional parts: what each is, where it comes from, how big it is and
//! the SHA-256 it must have. Addresses, sizes and hashes are compiled in.

use serde::Deserialize;

/// Replaces the compiled list with a JSON file, for tests with a stand-in
/// server. Read in debug builds only, and only loopback addresses are taken.
pub const ENV_CATALOG: &str = "WEFTON_PARTS_CATALOG";

pub const ONNXRUNTIME: &str = "onnxruntime";
pub const TEXT_MODEL: &str = "text-model";
pub const VISION_MODEL: &str = "vision-model";
pub const AUDIO_MODEL: &str = "audio-model";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Member {
    /// Path inside the archive without its first folder, if it has one.
    pub from: String,
    /// File name in the destination folder.
    pub to: String,
    /// Size and SHA-256 of a member that the program loads; empty for a text
    /// that only lies beside it.
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PartFile {
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
    /// The one other host the address may send the request on to; a leading
    /// dot takes any host under that name.
    #[serde(default)]
    pub redirect: Option<String>,
    /// Destination below the data folder: the file itself, or the folder the
    /// archive members go to.
    pub dest: String,
    /// Not empty: the download is a gzip tar and only these members are kept.
    #[serde(default)]
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Part {
    pub key: String,
    pub name: String,
    pub files: Vec<PartFile>,
}

impl Part {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
}

/// How the text vector comes out of the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pooling {
    /// The model pools itself: one `[batch, dimension]` output.
    InModel,
}

/// One file of the embedding model: path in the publisher's repository and
/// below the model folder, size, SHA-256.
pub type ModelFile = (&'static str, u64, &'static str);

/// Everything that names the embedding model. Another model is another
/// record here (and another recipe string, so that vectors are made again).
pub struct EmbedModel {
    pub name: &'static str,
    pub licence: &'static str,
    /// Address the file paths are appended to, at a fixed revision.
    pub base_url: &'static str,
    pub redirect: &'static str,
    /// `<data>/models/<dir>/<revision>/`
    pub dir: &'static str,
    pub revision: &'static str,
    pub dimension: usize,
    pub pooling: Pooling,
    pub text: &'static [ModelFile],
    pub picture: &'static [ModelFile],
    pub sound: &'static [ModelFile],
}

pub const MODEL: EmbedModel = EmbedModel {
    name: "EmbeddingGemma 2",
    licence: "Apache-2.0",
    base_url: "https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/resolve/daa72c51243991dfcaf9f9137d2c573d8f7790c0",
    redirect: ".hf.co",
    dir: "embeddinggemma-2-q8",
    revision: "daa72c51",
    dimension: 768,
    pooling: Pooling::InModel,
    text: &[
        (
            "tokenizer.json",
            32_170_510,
            "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4",
        ),
        (
            "onnx/model_quantized.onnx_data",
            313_724_928,
            "278a7ff1248c3618e4bd11a607fc54f7bdc7778854230f3956d3f86bd9db4f3b",
        ),
        (
            "onnx/model_quantized.onnx",
            495_165,
            "d06edd601f851c633a2519304cbeb8dc6170d7ceb61b436625c17fb9b6e74953",
        ),
    ],
    picture: &[
        (
            "onnx/vision_encoder_quantized.onnx_data",
            195_228_672,
            "3dabd69c0a36e9a8771ad82030dde74daa5a0e02b7047a5d3f3382b1137bab89",
        ),
        (
            "onnx/vision_encoder_quantized.onnx",
            162_495,
            "bb0de2df53a2448a32dc7908a187c168c8afd514d4d6f674f7f46024875fa4e3",
        ),
    ],
    sound: &[
        (
            "onnx/audio_encoder_quantized.onnx_data",
            340_058_624,
            "aa6361d898e1f1d6303f8dd2b5fabf4fd3629e15fd709e9cb06ac5cb9416a030",
        ),
        (
            "onnx/audio_encoder_quantized.onnx",
            249_330,
            "04a9a9094ba76fb169e4c69be45a4b621580188654d6be59eab860eadcd42d3c",
        ),
    ],
};

const GITHUB_CDN: &str = "release-assets.githubusercontent.com";

fn model_part(key: &str, what: &str, files: &[ModelFile]) -> Part {
    let model = &MODEL;
    part(
        key,
        &format!("{} {what} ({})", model.name, model.licence),
        files
            .iter()
            .map(|(rel, bytes, sha256)| PartFile {
                url: format!("{}/{rel}", model.base_url),
                bytes: *bytes,
                sha256: (*sha256).to_owned(),
                redirect: Some(model.redirect.to_owned()),
                dest: format!("models/{}/{}/{rel}", model.dir, model.revision),
                members: Vec::new(),
            })
            .collect(),
    )
}

fn archive(url: &str, bytes: u64, sha256: &str, dest: &str, from: &str, to: &str) -> PartFile {
    PartFile {
        url: url.to_owned(),
        bytes,
        sha256: sha256.to_owned(),
        redirect: Some(GITHUB_CDN.to_owned()),
        dest: dest.to_owned(),
        members: vec![Member {
            from: from.to_owned(),
            to: to.to_owned(),
            bytes: 0,
            sha256: String::new(),
        }],
    }
}

/// The publisher's licence texts stay beside what they cover.
fn with_licences(mut file: PartFile) -> PartFile {
    for name in ["LICENSE", "ThirdPartyNotices.txt"] {
        file.members.push(Member {
            from: name.to_owned(),
            to: name.to_owned(),
            bytes: 0,
            sha256: String::new(),
        });
    }
    file
}

/// The pin of the archive's first member, the one that is loaded.
fn loaded(mut file: PartFile, bytes: u64, sha256: &str) -> PartFile {
    if let Some(member) = file.members.first_mut() {
        member.bytes = bytes;
        member.sha256 = sha256.to_owned();
    }
    file
}

fn part(key: &str, name: &str, files: Vec<PartFile>) -> Part {
    Part {
        key: key.to_owned(),
        name: name.to_owned(),
        files,
    }
}

/// The compiled list. Parts exist for Linux on x86_64 only.
fn builtin() -> Vec<Part> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Vec::new();
    }
    vec![
        part(
            ONNXRUNTIME,
            "ONNX Runtime 1.32.0 (MIT)",
            vec![with_licences(loaded(
                archive(
                    "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-linux-x64-1.32.0.tgz",
                    13_425_244,
                    "bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503",
                    "runtimes/onnxruntime/1.32.0/lib",
                    "lib/libonnxruntime.so.1.32.0",
                    "libonnxruntime.so",
                ),
                34_824_680,
                "4213d6d8c42ac4754865849cb139d31fc39127db6a326babf90bbc81a6eb52fc",
            ))],
        ),
        model_part(TEXT_MODEL, "text model and tokenizer", MODEL.text),
        model_part(VISION_MODEL, "picture model", MODEL.picture),
        model_part(AUDIO_MODEL, "sound model", MODEL.sound),
    ]
}

#[derive(Deserialize)]
struct Document {
    parts: Vec<Part>,
}

fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && std::path::Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// A stand-in list is taken whole or not at all.
fn stand_in(text: &str) -> Vec<Part> {
    let Ok(document) = serde_json::from_str::<Document>(text) else {
        return Vec::new();
    };
    let sound = document.parts.iter().flat_map(|p| &p.files).all(|f| {
        f.url.starts_with("http://127.0.0.1:")
            && safe_relative(&f.dest)
            && f.members.iter().all(|m| safe_relative(&m.to))
    });
    if sound { document.parts } else { Vec::new() }
}

pub fn catalog() -> Vec<Part> {
    if cfg!(debug_assertions)
        && let Some(path) = std::env::var_os(ENV_CATALOG)
    {
        return stand_in(&std::fs::read_to_string(path).unwrap_or_default());
    }
    builtin()
}

/// The part with this key, when this build has one for this machine.
pub fn find(key: &str) -> Option<Part> {
    catalog().into_iter().find(|p| p.key == key)
}

#[cfg(test)]
mod tests {
    /// A name that would leave the data folder refuses the whole stand-in
    /// list before anything is fetched; the compiled list has none.
    #[test]
    fn a_part_name_that_leaves_its_folder_is_refused() {
        let list = |dest: &str, to: &str| {
            format!(
                r#"{{"parts":[{{"key":"k","name":"n","files":[{{"url":"http://127.0.0.1:1/a","bytes":1,"sha256":"00","dest":"{dest}","members":[{{"from":"a","to":"{to}"}}]}}]}}]}}"#
            )
        };
        assert_eq!(super::stand_in(&list("models/a", "b")).len(), 1);
        for (dest, to) in [
            ("../a", "b"),
            ("/a", "b"),
            ("a", "../b"),
            ("a", "/b"),
            ("", "b"),
        ] {
            assert!(super::stand_in(&list(dest, to)).is_empty(), "{dest} {to}");
        }
        for file in super::builtin().iter().flat_map(|part| &part.files) {
            assert!(super::safe_relative(&file.dest), "{}", file.dest);
            assert!(file.members.iter().all(|m| super::safe_relative(&m.to)));
        }
    }
}
