//! Reuse only a completed transcript from another local project. The marker
//! holds two fingerprints, never speech, paths, or a second copy of the text.
//! Deleting a project also removes its entry. A miss always runs Whisper.
use crate::domain::Transcript;
use crate::store::Store;
use ring::digest::{self, Context, SHA256};
use std::io::Read;
use std::path::Path;
use tokio_util::sync::CancellationToken;

const MARKER: &str = "transcript.sha256";

fn hash_file(path: &Path, cancel: &CancellationToken) -> Option<digest::Digest> {
    let mut file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut hash = Context::new(&SHA256);
    let mut buf = vec![0; 256 * 1024];
    while !cancel.is_cancelled() {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            return Some(hash.finish());
        }
        hash.update(&buf[..n]);
    }
    None
}

/// Hash the exact WAV handed to Whisper, its weights and executable. File
/// names and mtimes alone cannot distinguish an in-place replacement.
pub async fn transcript_key(
    wav: &Path,
    model: &Path,
    bin: &Path,
    language: &str,
    preset: Option<&str>,
    threads: usize,
    cancel: &CancellationToken,
) -> Option<String> {
    let files = [wav.to_owned(), model.to_owned(), bin.to_owned()];
    let cancel = cancel.clone();
    // Bump this version whenever decoding, alignment or parsing changes.
    let options = format!("transcript-v2/{language}/{preset:?}/{threads}");
    tokio::task::spawn_blocking(move || {
        let mut hash = Context::new(&SHA256);
        hash.update(options.as_bytes());
        for path in files {
            hash.update(hash_file(&path, &cancel)?.as_ref());
        }
        Some(hex(hash.finish()))
    })
    .await
    .ok()
    .flatten()
}

fn hex(value: digest::Digest) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for b in value.as_ref() {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

pub async fn remember(
    store: &Store,
    id: &str,
    key: &str,
    transcript: &Transcript,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(transcript)?;
    let checksum = hex(digest::digest(&SHA256, &bytes));
    crate::util::atomic_write_bytes(
        &store.project_dir(id).join(MARKER),
        format!("{key}\n{checksum}").as_bytes(),
    )
    .await
}

pub async fn lookup(store: &Store, key: &str, cancel: &CancellationToken) -> Option<Transcript> {
    for id in store.project_ids().await {
        if cancel.is_cancelled() {
            return None;
        }
        if !crate::util::is_short_id(&id) {
            continue;
        }
        let Ok(marker) = tokio::fs::read_to_string(store.project_dir(&id).join(MARKER)).await
        else {
            continue;
        };
        let Some((stored_key, checksum)) = marker.split_once('\n') else {
            continue;
        };
        if key != stored_key {
            continue;
        }
        let Ok(bytes) = tokio::fs::read(store.transcript_path(&id)).await else {
            continue;
        };
        if hex(digest::digest(&SHA256, &bytes)) != checksum {
            continue;
        }
        if let Ok(t) = serde_json::from_slice::<Transcript>(&bytes) {
            if !t.words.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn key_follows_bytes_and_resolved_options() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ["wav", "model", "bin"].map(|name| dir.join(name));
        for path in &paths {
            std::fs::write(path, b"same").unwrap();
        }
        let cancel = CancellationToken::new();
        let key = |lang, preset, threads| {
            transcript_key(
                &paths[0], &paths[1], &paths[2], lang, preset, threads, &cancel,
            )
        };
        let first = key("en", Some("base"), 4).await.unwrap();
        for path in &paths {
            std::fs::write(path, b"diff").unwrap();
            assert_ne!(key("en", Some("base"), 4).await.unwrap(), first);
            std::fs::write(path, b"same").unwrap();
        }
        assert_eq!(key("en", Some("base"), 4).await.unwrap(), first);
        assert_ne!(key("auto", Some("base"), 4).await.unwrap(), first);
        assert_ne!(key("en", None, 4).await.unwrap(), first);
        assert_ne!(key("en", Some("base"), 8).await.unwrap(), first);
        cancel.cancel();
        assert!(key("en", Some("base"), 4).await.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn reuse_requires_matching_marker_and_intact_project_transcript() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = Store::new(&dir);
        let id = "123abcdef0";
        store.create_dirs(id).await.unwrap();
        let cancel = CancellationToken::new();
        let mut t = Transcript {
            language: "en".into(),
            avg_confidence: 0.95,
            sentences: vec![],
            words: vec![crate::domain::Word {
                text: "Hello".into(),
                start_ms: 0,
                end_ms: 200,
                p: 0.95,
            }],
        };
        store.save_transcript(id, &t).await.unwrap();
        assert!(lookup(&store, "key", &cancel).await.is_none());
        remember(&store, id, "key", &t).await.unwrap();
        assert!(lookup(&store, "different", &cancel).await.is_none());
        let found = lookup(&store, "key", &cancel).await.unwrap();
        assert_eq!(found.words[0].text, "Hello");
        t.words[0].text = "Changed".into();
        store.save_transcript(id, &t).await.unwrap();
        assert!(lookup(&store, "key", &cancel).await.is_none());
        std::fs::remove_dir_all(dir).unwrap();
        assert!(lookup(&store, "key", &cancel).await.is_none());
    }
}
