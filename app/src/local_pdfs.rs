//! Local PDFs copied into the library.
//!
//! Unlike downloaded papers, whose PDFs live in the cache and can be fetched
//! again, a local import may be the only copy the user has. Both the PDF and
//! its record therefore live under the library directory
//! (`<library>/local-pdfs/`), never in the PDF cache.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::library::ReadingPosition;
use crate::paper::{Paper, PaperId};
use crate::pdf;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct LocalPdf {
    pub(crate) paper: Paper,
    pub(crate) pages: usize,
    /// File name the PDF was imported from, for display.
    pub(crate) source_name: String,
    #[serde(default)]
    pub(crate) position: ReadingPosition,
}

/// A validated import candidate, before the user confirms.
#[derive(Clone, Debug)]
pub(crate) struct LocalPdfCandidate {
    pub(crate) source: PathBuf,
    pub(crate) digest: String,
    pub(crate) title: String,
    pub(crate) authors: Vec<String>,
    pub(crate) pages: usize,
    pub(crate) source_name: String,
}

impl LocalPdfCandidate {
    pub(crate) fn id(&self) -> PaperId {
        PaperId::local(&self.digest).expect("candidate digest is a blake3 hex digest")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LocalPdfStore {
    directory: PathBuf,
}

impl LocalPdfStore {
    pub(crate) fn new(library: &Path) -> Self {
        Self {
            directory: library.join("local-pdfs"),
        }
    }

    pub(crate) fn pdf_path(&self, id: &PaperId) -> Option<PathBuf> {
        let PaperId::Local { local_digest } = id else {
            return None;
        };
        PaperId::local(local_digest)?;
        Some(self.directory.join(format!("{local_digest}.pdf")))
    }

    fn record_path(&self, digest: &str) -> PathBuf {
        self.directory.join(format!("{digest}.json"))
    }

    /// All imported local PDFs, newest record first is not tracked; order by
    /// title so the list is stable.
    pub(crate) fn load(&self) -> io::Result<Vec<LocalPdf>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut records = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            // A damaged record must not hide the rest of the section.
            if let Ok(bytes) = fs::read(&path)
                && let Ok(record) = serde_json::from_slice::<LocalPdf>(&bytes)
                && record.paper.id.is_local()
            {
                records.push(record);
            }
        }
        records.sort_by(|a, b| {
            a.paper
                .title
                .to_lowercase()
                .cmp(&b.paper.title.to_lowercase())
                .then_with(|| a.paper.id.cmp(&b.paper.id))
        });
        Ok(records)
    }

    pub(crate) fn contains(&self, digest: &str) -> bool {
        self.record_path(digest).exists()
    }

    /// Folder the import browser was last in, so reopening it resumes there.
    pub(crate) fn last_browse_dir(&self) -> Option<PathBuf> {
        let text = fs::read_to_string(self.directory.join("browse-dir.txt")).ok()?;
        let path = PathBuf::from(text.trim());
        path.is_dir().then_some(path)
    }

    pub(crate) fn remember_browse_dir(&self, dir: &Path) {
        if fs::create_dir_all(&self.directory).is_ok() {
            let _ = fs::write(
                self.directory.join("browse-dir.txt"),
                dir.display().to_string(),
            );
        }
    }

    /// Validate a source file and read its metadata without copying it.
    pub(crate) fn inspect(source: &Path) -> io::Result<LocalPdfCandidate> {
        let metadata = pdf::inspect_local_pdf(source)?;
        let digest = pdf::local_pdf_digest(source)?;
        let source_name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "PDF".into());
        let title = clean(&metadata.title).unwrap_or_else(|| {
            source
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .filter(|stem| !stem.trim().is_empty())
                .unwrap_or_else(|| source_name.clone())
        });
        let authors = clean(&metadata.author).into_iter().collect();
        Ok(LocalPdfCandidate {
            source: source.to_owned(),
            digest,
            title,
            authors,
            pages: metadata.pages,
            source_name,
        })
    }

    /// Copy the candidate into the library. Returns the record and whether it
    /// already existed (same contents imported before).
    pub(crate) fn import(&self, candidate: &LocalPdfCandidate) -> io::Result<(LocalPdf, bool)> {
        fs::create_dir_all(&self.directory)?;
        if let Some(existing) = self.read_record(&candidate.digest)? {
            return Ok((existing, true));
        }

        let record = LocalPdf {
            paper: Paper {
                id: candidate.id(),
                title: candidate.title.clone(),
                authors: candidate.authors.clone(),
                summary: String::new(),
                categories: Vec::new(),
                pdf_url: String::new(),
                pdf_check_failed: false,
                published_at: None,
                publication: None,
            },
            pages: candidate.pages,
            source_name: candidate.source_name.clone(),
            position: ReadingPosition::default(),
        };

        // Publish the PDF first, then the record that points at it, so a
        // crash never leaves a record without its file.
        let pdf_path = self
            .pdf_path(&record.paper.id)
            .expect("local id names a library PDF");
        if !pdf_path.exists() {
            let mut staged = NamedTempFile::new_in(&self.directory)?;
            let mut source = pdf::open_pdf_file(&candidate.source)?;
            io::copy(&mut source, &mut staged)?;
            staged.flush()?;
            // The source may have changed since inspection; only keep the
            // copy if it is still the file that was reviewed.
            if pdf::local_pdf_digest(staged.path())? != candidate.digest {
                return Err(io::Error::other(
                    "The file changed while importing. Review it again.",
                ));
            }
            match staged.persist_noclobber(&pdf_path) {
                Ok(_) => {}
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.error),
            }
        }
        self.write_record(&record)?;
        Ok((record, false))
    }

    /// Remove the library copy and its record. The original file the PDF was
    /// imported from is never touched.
    pub(crate) fn remove(&self, id: &PaperId) -> io::Result<()> {
        let PaperId::Local { local_digest } = id else {
            return Ok(());
        };
        if PaperId::local(local_digest).is_none() {
            return Ok(());
        }
        for path in [
            self.record_path(local_digest),
            self.directory.join(format!("{local_digest}.pdf")),
        ] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) fn position(&self, id: &PaperId) -> Option<ReadingPosition> {
        let PaperId::Local { local_digest } = id else {
            return None;
        };
        self.read_record(local_digest)
            .ok()
            .flatten()
            .map(|record| record.position)
    }

    pub(crate) fn update_position(&self, id: &PaperId, position: ReadingPosition) {
        let PaperId::Local { local_digest } = id else {
            return;
        };
        if let Ok(Some(mut record)) = self.read_record(local_digest)
            && record.position != position
        {
            record.position = position;
            let _ = self.write_record(&record);
        }
    }

    fn read_record(&self, digest: &str) -> io::Result<Option<LocalPdf>> {
        match fs::read(self.record_path(digest)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write_record(&self, record: &LocalPdf) -> io::Result<()> {
        let PaperId::Local { local_digest } = &record.paper.id else {
            return Err(io::Error::other("Not a local PDF"));
        };
        fs::create_dir_all(&self.directory)?;
        let mut staged = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(&mut staged, record)?;
        staged.flush()?;
        staged
            .persist(self.record_path(local_digest))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

fn clean(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_pdf() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("website/static/papers/0006368.pdf")
    }

    #[test]
    fn import_copies_into_library_and_deduplicates_by_digest() {
        let library = tempfile::tempdir().unwrap();
        let store = LocalPdfStore::new(library.path());
        let candidate = LocalPdfStore::inspect(&fixture_pdf()).unwrap();
        assert_eq!(candidate.pages, 12);
        assert!(!candidate.title.is_empty());

        let (record, existed) = store.import(&candidate).unwrap();
        assert!(!existed);
        let copied = store.pdf_path(&record.paper.id).unwrap();
        assert!(copied.starts_with(library.path().join("local-pdfs")));
        assert_eq!(
            pdf::local_pdf_digest(&copied).unwrap(),
            candidate.digest,
            "library copy is byte-identical"
        );

        let (again, existed) = store.import(&candidate).unwrap();
        assert!(existed);
        assert_eq!(again.paper.id, record.paper.id);
        assert_eq!(store.load().unwrap().len(), 1);
    }

    #[test]
    fn remove_deletes_library_copy_and_record_only() {
        let library = tempfile::tempdir().unwrap();
        let source_dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("paper.pdf");
        fs::copy(fixture_pdf(), &source).unwrap();

        let store = LocalPdfStore::new(library.path());
        let candidate = LocalPdfStore::inspect(&source).unwrap();
        let (record, _) = store.import(&candidate).unwrap();
        store.remove(&record.paper.id).unwrap();

        assert!(store.load().unwrap().is_empty());
        assert!(!store.pdf_path(&record.paper.id).unwrap().exists());
        assert!(source.exists(), "original file is untouched");
    }

    #[test]
    fn inspect_rejects_non_pdf_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("note.pdf");
        fs::write(&text, b"not a pdf at all").unwrap();
        assert!(LocalPdfStore::inspect(&text).is_err());
        assert!(LocalPdfStore::inspect(&dir.path().join("missing.pdf")).is_err());
        assert!(LocalPdfStore::inspect(dir.path()).is_err());
    }

    #[test]
    fn inspect_falls_back_to_the_file_name_without_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("my-paper.pdf");
        // Minimal one-page PDF with no Info dictionary.
        fs::write(
            &source,
            b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
              2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
              3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\n\
              trailer<</Root 1 0 R>>\n%%EOF\n",
        )
        .unwrap();
        let candidate = LocalPdfStore::inspect(&source).unwrap();
        assert_eq!(candidate.title, "my-paper");
        assert!(candidate.authors.is_empty());
        assert_eq!(candidate.pages, 1);
    }

    #[test]
    fn inspect_rejects_password_protected_pdfs() {
        let dir = tempfile::tempdir().unwrap();
        let encrypted = dir.path().join("encrypted.pdf");
        let status = std::process::Command::new("mutool")
            .args(["clean", "-E", "aes-256", "-U", "user", "-O", "owner"])
            .arg(fixture_pdf())
            .arg(&encrypted)
            .status()
            .unwrap();
        assert!(status.success());
        let error = LocalPdfStore::inspect(&encrypted).unwrap_err();
        assert!(error.to_string().contains("password"), "{error}");
    }

    #[test]
    fn position_round_trips_through_the_record() {
        let library = tempfile::tempdir().unwrap();
        let store = LocalPdfStore::new(library.path());
        let candidate = LocalPdfStore::inspect(&fixture_pdf()).unwrap();
        let (record, _) = store.import(&candidate).unwrap();
        let position = ReadingPosition {
            page: 4,
            pdf_scroll_row: 2,
            pdf_scroll_page_rows: 40,
        };
        store.update_position(&record.paper.id, position);
        assert_eq!(store.position(&record.paper.id), Some(position));
    }
}
