//! Downloads the explicitly selected, pinned voice models into app-private storage.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct ModelFile<'a> {
    directory: &'a str,
    name: &'a str,
    url: &'a str,
    size: u64,
    sha256: &'a str,
}

const MODELS: &[ModelFile<'static>] = &[
    ModelFile {
        directory: "",
        name: "silero_vad_v4.onnx",
        url: "https://raw.githubusercontent.com/snakers4/silero-vad/v4.0/files/silero_vad.onnx",
        size: 1_807_522,
        sha256: "a35ebf52fd3ce5f1469b2a36158dba761bc47b973ea3382b3186ca15b1f5af28",
    },
    ModelFile {
        directory: "parakeet",
        name: "encoder-model.int8.onnx",
        url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/2b137ccbd5ba5421c1e1391a227af0ab94a9beb5/encoder-model.int8.onnx",
        size: 636_386_400,
        sha256: "e8d4ad9e39f32d3fa75d7b688bd125fb9e4e471f84ef633254d8407982c80642",
    },
    ModelFile {
        directory: "parakeet",
        name: "decoder_joint-model.int8.onnx",
        url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/2b137ccbd5ba5421c1e1391a227af0ab94a9beb5/decoder_joint-model.int8.onnx",
        size: 23_543_873,
        sha256: "d72f8bc415771d70a03ce0bc5cb4d585ea1affb38d6c8177b44552915e5863b6",
    },
    ModelFile {
        directory: "parakeet",
        name: "nemo128.onnx",
        url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/2b137ccbd5ba5421c1e1391a227af0ab94a9beb5/nemo128.onnx",
        size: 138_778,
        sha256: "52a876971ab68a567d3654ae5790234601146ca2808381204e00fdc5b99a3c07",
    },
    ModelFile {
        directory: "parakeet",
        name: "vocab.txt",
        url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/2b137ccbd5ba5421c1e1391a227af0ab94a9beb5/vocab.txt",
        size: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    },
    ModelFile {
        directory: "",
        name: "en_US-ljspeech-medium.onnx",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/97f2183611472245675bc257b5849a85ad0e853e/en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx",
        size: 63_531_379,
        sha256: "6f52a751e2349abe7a76735eb09dc1875298c77ea2342ffd2fef79ff81b87f22",
    },
    ModelFile {
        directory: "",
        name: "en_US-ljspeech-medium.onnx.json",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/97f2183611472245675bc257b5849a85ad0e853e/en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx.json",
        size: 4_972,
        sha256: "141d612cc0a95ed7efc1ca936b845c2364967f2e9217c5dbfcf69fc4d6c65860",
    },
];

#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub vad: PathBuf,
    pub stt: PathBuf,
    pub tts: PathBuf,
}

impl ModelPaths {
    fn at(root: &Path) -> Self {
        Self {
            vad: root.join("silero_vad_v4.onnx"),
            stt: root.join("parakeet"),
            tts: root.join("en_US-ljspeech-medium.onnx"),
        }
    }
}

pub fn model_directory() -> Result<PathBuf> {
    let path = crate::voice_config::VoiceConfig::path()?;
    Ok(path.parent().context("voice settings have no parent directory")?.join("voice-models"))
}

pub async fn install(
    client: &reqwest::Client,
    root: &Path,
    progress: impl Fn(String),
) -> Result<ModelPaths> {
    for (index, model) in MODELS.iter().enumerate() {
        progress(format!("Checking voice model {}/{}: {}", index + 1, MODELS.len(), model.name));
        download_file(client, root, model, &progress).await
            .with_context(|| format!("install voice model {}", model.name))?;
    }
    Ok(ModelPaths::at(root))
}

async fn valid_file(path: &Path, model: &ModelFile<'_>) -> Result<bool> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
    };
    if file.metadata().await?.len() != model.size {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        let count = file.read(&mut buf).await?;
        if count == 0 { break; }
        hash.update(&buf[..count]);
    }
    Ok(format!("{:x}", hash.finalize()) == model.sha256)
}

struct TemporaryFile {
    path: PathBuf,
    file: Option<tokio::fs::File>,
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        self.file.take();
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "could not remove incomplete voice model download");
            }
        }
    }
}

async fn download_file(
    client: &reqwest::Client,
    root: &Path,
    model: &ModelFile<'_>,
    progress: &impl Fn(String),
) -> Result<()> {
    let directory = root.join(model.directory);
    tokio::fs::create_dir_all(&directory).await.context("create model directory")?;
    let destination = directory.join(model.name);
    if valid_file(&destination, model).await? { return Ok(()); }
    let path = directory.join(format!(".voice-model-{}.tmp", uuid::Uuid::new_v4()));
    let file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path).await?;
    let mut temporary = TemporaryFile { path, file: Some(file) };
    let mut response = client.get(model.url).send().await.map_err(reqwest::Error::without_url)?
        .error_for_status().map_err(reqwest::Error::without_url)?;
    if response.content_length().is_some_and(|size| size != model.size) {
        bail!("model download has an unexpected size");
    }
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut last_update = 0u64;
    while let Some(bytes) = response.chunk().await.map_err(reqwest::Error::without_url)? {
        count = count.checked_add(bytes.len() as u64).context("model download size overflow")?;
        if count > model.size { bail!("model download exceeds expected size"); }
        hash.update(&bytes);
        temporary.file.as_mut().expect("download file is open").write_all(&bytes).await?;
        if count.saturating_sub(last_update) >= 4 * 1024 * 1024 {
            progress(format!("Downloading {}: {} / {} MiB", model.name, count / 1_048_576, model.size / 1_048_576));
            last_update = count;
        }
    }
    if count != model.size || format!("{:x}", hash.finalize()) != model.sha256 {
        bail!("model download failed size or SHA-256 verification");
    }
    let file = temporary.file.take().expect("download file is open");
    file.sync_all().await?;
    drop(file);
    if let Err(error) = tokio::fs::rename(&temporary.path, &destination).await {
        if !valid_file(&destination, model).await? {
            return Err(error).context("save verified voice model");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn test_directory() -> PathBuf {
        std::env::temp_dir().join(format!("zoram-model-test-{}", uuid::Uuid::new_v4()))
    }

    async fn serve(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            socket.read(&mut request).await.unwrap();
            socket.write_all(&response).await.unwrap();
        });
        (format!("http://{address}/model"), task)
    }

    #[tokio::test]
    async fn verified_download_is_reused_and_invalid_replacement_is_rejected() {
        let root = test_directory();
        let body = b"model";
        let checksum = format!("{:x}", Sha256::digest(body));
        let (url, server) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nmodel".to_vec()).await;
        let model = ModelFile { directory: "", name: "test.onnx", url: &url, size: 5, sha256: &checksum };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        download_file(&client, &root, &model, &|_| {}).await.unwrap();
        server.await.unwrap();
        assert_eq!(tokio::fs::read(root.join("test.onnx")).await.unwrap(), body);
        download_file(&client, &root, &model, &|_| {}).await.unwrap();

        tokio::fs::write(root.join("test.onnx"), b"stale").await.unwrap();
        let (bad_url, server) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwrong".to_vec()).await;
        let bad_model = ModelFile { url: &bad_url, ..model };
        assert!(download_file(&client, &root, &bad_model, &|_| {}).await.is_err());
        server.await.unwrap();
        assert_eq!(tokio::fs::read(root.join("test.onnx")).await.unwrap(), b"stale");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn oversized_and_cancelled_downloads_remove_temporary_files() {
        let root = test_directory();
        let checksum = format!("{:x}", Sha256::digest(b"model"));
        let (url, server) = serve(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nmodel-extra".to_vec()).await;
        let model = ModelFile { directory: "", name: "test.onnx", url: &url, size: 5, sha256: &checksum };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(download_file(&client, &root, &model, &|_| {}).await.is_err());
        server.await.unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            socket.read(&mut request).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nmo").await.unwrap();
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        let download_root = root.clone();
        let task = tokio::spawn(async move {
            let url = format!("http://{address}/model");
            let model = ModelFile { directory: "", name: "test.onnx", url: &url, size: 5, sha256: &checksum };
            download_file(&client, &download_root, &model, &|_| {}).await
        });
        started_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        server.abort();
        let _ = server.await;
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires ZORAM_VOICE_TEST_DIR and network access to the official Silero model"]
    async fn pinned_manifest_installs_verified_fixture_and_official_silero() {
        let fixtures = PathBuf::from(std::env::var_os("ZORAM_VOICE_TEST_DIR").expect("fixture directory"));
        let root = test_directory();
        for model in MODELS.iter().skip(1) {
            let directory = root.join(model.directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::hard_link(fixtures.join(model.directory).join(model.name), directory.join(model.name)).unwrap();
        }
        let client = reqwest::Client::new();
        let paths = install(&client, &root, |_| {}).await.unwrap();
        assert_eq!(paths.vad, root.join("silero_vad_v4.onnx"));
        assert_eq!(paths.stt, root.join("parakeet"));
        assert_eq!(paths.tts, root.join("en_US-ljspeech-medium.onnx"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
