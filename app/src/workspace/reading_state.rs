use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{library::ReadingPosition, page_graphics::ZoomState, paper::PaperId, paper_files};

/// Per-paper zoom and reading position, kept beside highlights and notes in
/// the library so every paper (saved, unsaved or local) reopens where the
/// reader left it. Positions use page-relative rows, not terminal cells.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct ReadingState {
    pub(super) zoom: ZoomState,
    #[serde(default)]
    pub(super) left_fraction: f64,
    pub(super) position: ReadingPosition,
}

fn path(directory: &Path, id: &PaperId) -> io::Result<std::path::PathBuf> {
    Ok(directory
        .join("reading-state")
        .join(format!("{}.json", paper_files::file_stem(id)?)))
}

/// A missing or damaged record means "no saved state", never a failed open.
pub(super) fn load(directory: Option<&Path>, id: &PaperId) -> Option<ReadingState> {
    let bytes = fs::read(path(directory?, id).ok()?).ok()?;
    let state: ReadingState = serde_json::from_slice(&bytes).ok()?;
    let valid = state.position.page >= 1
        && state.left_fraction.is_finite()
        && (0.0..=1.0).contains(&state.left_fraction);
    valid.then_some(state)
}

pub(super) fn save(directory: &Path, id: &PaperId, state: &ReadingState) -> io::Result<()> {
    let path = path(directory, id)?;
    let parent = path.parent().expect("reading-state directory");
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, state)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_state_round_trips_and_damage_falls_back() {
        let directory = tempfile::tempdir().unwrap();
        let id = PaperId::Arxiv {
            arxiv_id: "2401.00001".into(),
            version: std::num::NonZeroU32::new(1).unwrap(),
        };
        let state = ReadingState {
            zoom: ZoomState::FitTextWidth,
            left_fraction: 0.125,
            position: ReadingPosition {
                page: 3,
                pdf_scroll_row: 40,
                pdf_scroll_page_rows: 120,
            },
        };

        assert_eq!(load(Some(directory.path()), &id), None);
        save(directory.path(), &id, &state).unwrap();
        assert_eq!(load(Some(directory.path()), &id), Some(state));

        fs::write(path(directory.path(), &id).unwrap(), b"not json").unwrap();
        assert_eq!(load(Some(directory.path()), &id), None);
        assert_eq!(load(None, &id), None);
    }
}
