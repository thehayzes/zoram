//! Two plain-text documents ATom reads and writes itself: the user's
//! preferences and a short list of important things to remember. They live in
//! the user's data directory, so app updates never touch them.

use anyhow::{Context, Result};
use directories::ProjectDirs;
use std::path::PathBuf;

/// Largest a document may grow; keeps every request small.
pub const MAX_CHARS: usize = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doc {
    Preferences,
    Memory,
}

impl Doc {
    pub fn file(self) -> &'static str {
        match self {
            Doc::Preferences => "preferences.md",
            Doc::Memory => "memory.md",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Doc::Preferences => "User preferences",
            Doc::Memory => "Memory",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Notes {
    dir: PathBuf,
}

impl Notes {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The per-user data directory, e.g. `~/.local/share/atom` or `%APPDATA%\atom\data`.
    pub fn default_dir() -> Option<PathBuf> {
        #[cfg(target_os = "android")]
        { crate::android::data_dir() }
        #[cfg(not(target_os = "android"))]
        { ProjectDirs::from("", "", "atom").map(|d| d.data_dir().to_path_buf()) }
    }

    pub fn path(&self, doc: Doc) -> PathBuf {
        self.dir.join(doc.file())
    }

    pub fn read(&self, doc: Doc) -> String {
        std::fs::read_to_string(self.path(doc)).unwrap_or_default()
    }

    /// Adds one entry as a new bullet at the end.
    pub fn append(&self, doc: Doc, entry: &str) -> Result<()> {
        let entry = entry.trim();
        anyhow::ensure!(!entry.is_empty(), "the entry is empty");
        let mut text = self.read(doc);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let entry = entry.replace('\n', " ");
        text.push_str(&format!("- {entry}\n"));
        self.write(doc, &text)
    }

    /// Replaces the whole document (used to reorganise or remove entries).
    pub fn rewrite(&self, doc: Doc, content: &str) -> Result<()> {
        let mut text = content.trim().to_owned();
        if !text.is_empty() {
            text.push('\n');
        }
        self.write(doc, &text)
    }

    fn write(&self, doc: Doc, text: &str) -> Result<()> {
        anyhow::ensure!(
            text.chars().count() <= MAX_CHARS,
            "the {} document would exceed {MAX_CHARS} characters; rewrite it shorter, keeping only what matters",
            doc.title().to_lowercase()
        );
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        let path = self.path(doc);
        // Write to a temporary file first so a crash never leaves a half-written document.
        let temp = path.with_extension("md.tmp");
        std::fs::write(&temp, text).with_context(|| format!("writing {}", temp.display()))?;
        std::fs::rename(&temp, &path).with_context(|| format!("saving {}", path.display()))
    }

    /// Text appended to the system prompt: how to use the documents, and their contents.
    pub fn prompt(&self) -> String {
        let mut out = String::from(
            "\n\nYou keep two documents that persist across conversations and app updates.\n\
             - Preferences: when the user tells you something they prefer (how to address them, \
             tone, formats, habits), save it right away with the preferences tools, without being asked.\n\
             - Memory: save only important, lasting facts worth recalling later (people, plans, \
             decisions, setup details). Do not log routine activity, small talk or things you did.\n\
             Check the documents below first so you never save duplicates; use the rewrite tools \
             to correct or remove outdated entries. Do not mention saving unless it matters.",
        );
        for doc in [Doc::Preferences, Doc::Memory] {
            let text = self.read(doc);
            out.push_str(&format!("\n\n## {}\n", doc.title()));
            out.push_str(if text.trim().is_empty() { "(empty)" } else { text.trim_end() });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_notes() -> Notes {
        Notes::new(std::env::temp_dir().join(format!("atom-notes-{}", uuid::Uuid::new_v4())))
    }

    #[test]
    fn appends_rewrites_and_persists() {
        let notes = temp_notes();
        assert_eq!(notes.read(Doc::Memory), "");
        notes.append(Doc::Memory, "Dog is called Rex").unwrap();
        notes.append(Doc::Memory, "Prefers\nmetric").unwrap();
        assert_eq!(notes.read(Doc::Memory), "- Dog is called Rex\n- Prefers metric\n");
        assert_eq!(notes.read(Doc::Preferences), "");

        notes.rewrite(Doc::Memory, "- Dog is called Max").unwrap();
        // A new instance (as after an app restart) sees the same file.
        assert_eq!(Notes::new(notes.dir.clone()).read(Doc::Memory), "- Dog is called Max\n");
        assert!(notes.prompt().contains("- Dog is called Max"));
        let _ = std::fs::remove_dir_all(&notes.dir);
    }

    #[test]
    fn refuses_empty_and_oversized_entries() {
        let notes = temp_notes();
        assert!(notes.append(Doc::Preferences, "  ").is_err());
        assert!(notes.rewrite(Doc::Preferences, &"x".repeat(MAX_CHARS + 1)).is_err());
        assert_eq!(notes.read(Doc::Preferences), "");
        let _ = std::fs::remove_dir_all(&notes.dir);
    }
}
