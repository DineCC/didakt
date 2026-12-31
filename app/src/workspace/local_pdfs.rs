//! The Local PDFs section: PDFs imported from local files, kept apart from
//! Saved papers. The files themselves are copied into the library (see
//! `crate::local_pdfs`); this module is only the list and import dialog.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    Frame,
    layout::{Constraint, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
};
use ratatui_textarea::TextArea;

use crate::local_pdfs::{LocalPdf, LocalPdfCandidate, LocalPdfStore};
use crate::paper::Paper;
use crate::theme;

use super::input::move_list_selection;
use super::projects::dialog::{edit_field, field, place_caret, value};
use super::sidebar::Destination;
use super::text::{align_caret, truncate};
use super::view;

pub(super) const TITLE: &str = "Local PDFs";
pub(super) const IMPORT_KEY: char = 'o';

pub(super) enum Action {
    Open(Paper),
    Import,
    Remove(LocalPdf),
}

#[derive(Default)]
pub(super) struct Section {
    store: Option<LocalPdfStore>,
    records: Vec<LocalPdf>,
    selected: usize,
    error: Option<String>,
    hits: RefCell<Vec<(usize, Rect)>>,
}

impl Section {
    pub(super) fn new(store: Option<LocalPdfStore>) -> Self {
        let mut section = Self {
            store,
            ..Self::default()
        };
        section.refresh();
        section
    }

    pub(super) fn store(&self) -> Option<&LocalPdfStore> {
        self.store.as_ref()
    }

    pub(super) fn count(&self) -> usize {
        self.records.len()
    }

    pub(super) fn paper(&self, id: &crate::paper::PaperId) -> Option<Paper> {
        self.records
            .iter()
            .find(|record| &record.paper.id == id)
            .map(|record| record.paper.clone())
    }

    pub(super) fn refresh(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        match store.load() {
            Ok(records) => {
                self.records = records;
                self.error = None;
            }
            Err(error) => self.error = Some(format!("Could not load local PDFs: {error}")),
        }
        self.selected = self.selected.min(self.records.len().saturating_sub(1));
    }

    pub(super) fn select(&mut self, id: &crate::paper::PaperId) {
        if let Some(index) = self
            .records
            .iter()
            .position(|record| &record.paper.id == id)
        {
            self.selected = index;
        }
    }

    fn selected_record(&self) -> Option<&LocalPdf> {
        self.records.get(self.selected)
    }

    pub(super) fn key(&mut self, key: KeyCode) -> Option<Action> {
        match key {
            KeyCode::Char(IMPORT_KEY) => Some(Action::Import),
            KeyCode::Enter => self
                .selected_record()
                .map(|record| Action::Open(record.paper.clone())),
            KeyCode::Char(super::keybindings::REMOVE_PAPER_KEY) => {
                self.selected_record().cloned().map(Action::Remove)
            }
            _ => {
                if !self.records.is_empty() {
                    self.selected = move_list_selection(key, self.selected, self.records.len(), 10);
                }
                None
            }
        }
    }

    pub(super) fn click(&mut self, point: Position) -> Option<Action> {
        let index = self
            .hits
            .borrow()
            .iter()
            .find(|(_, bounds)| bounds.contains(point))
            .map(|(index, _)| *index)?;
        let already = index == self.selected;
        self.selected = index;
        already.then(|| {
            self.selected_record()
                .map(|record| Action::Open(record.paper.clone()))
        })?
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, focused: bool) {
        self.hits.borrow_mut().clear();
        if area.is_empty() {
            return;
        }
        let heading =
            Destination::LocalPdfs.heading(Line::styled(TITLE, theme::title(focused)), area.width);
        frame.render_widget(heading, Rect { height: 1, ..area });
        let body = view::below_header(area, 2);
        if body.is_empty() {
            return;
        }

        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(error.as_str())
                    .style(theme::attention(true))
                    .wrap(Wrap { trim: false }),
                body,
            );
            return;
        }
        if self.records.is_empty() {
            let lines = vec![
                Line::styled("No local PDFs yet", theme::title(true)),
                Line::default(),
                Line::from(vec![
                    Span::styled("Press ", theme::muted()),
                    theme::keycap("o"),
                    Span::styled(" to import a PDF from this computer.", theme::muted()),
                ]),
                Line::styled(
                    "Imported PDFs are copied into the library and kept apart from Saved papers.",
                    theme::muted(),
                ),
            ];
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
            return;
        }

        let rows = usize::from(body.height) / 2;
        if rows == 0 {
            return;
        }
        let start = self.selected.saturating_sub(rows - 1).min(
            self.records
                .len()
                .saturating_sub(rows.min(self.records.len())),
        );
        for (offset, record) in self.records[start..].iter().take(rows).enumerate() {
            let index = start + offset;
            let bounds = Rect::new(body.x, body.y + (offset as u16) * 2, body.width, 2);
            self.hits.borrow_mut().push((index, bounds));
            let selected = index == self.selected;
            let style = if selected && focused {
                theme::title(true).bg(theme::SELECTION)
            } else if selected {
                theme::title(true)
            } else {
                theme::title(false)
            };
            if selected {
                frame
                    .buffer_mut()
                    .set_style(bounds, Style::new().bg(theme::SELECTION));
            }
            let width = usize::from(bounds.width);
            let title = truncate(&record.paper.title, width);
            let mut details = Vec::new();
            if !record.paper.authors.is_empty() {
                details.push(record.paper.authors.join(", "));
            }
            details.push(format!(
                "{} {}",
                record.pages,
                if record.pages == 1 { "page" } else { "pages" }
            ));
            details.push(record.source_name.clone());
            let secondary = Style::new()
                .fg(theme::METADATA)
                .remove_modifier(Modifier::BOLD);
            frame.render_widget(
                Paragraph::new(vec![
                    Line::styled(title, style),
                    Line::styled(truncate(&details.join("  ·  "), width), secondary),
                ]),
                bounds,
            );
        }
    }
}

enum Step {
    Browse,
    Path,
    Review {
        candidate: Box<LocalPdfCandidate>,
        already_imported: bool,
        from_browse: bool,
    },
}

pub(super) enum DialogOutcome {
    Close,
    Imported {
        record: Box<LocalPdf>,
        already_imported: bool,
    },
}

struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
}

/// Folders and PDFs in `dir`, folders first, each group sorted by name
/// (case-insensitive). Other files are hidden to keep the list scannable;
/// the dialog says so. Dotfiles are hidden unless `show_hidden`.
fn read_entries(dir: &Path, show_hidden: bool) -> std::io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        // Follow symlinks; skip anything unreadable or broken.
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let is_dir = metadata.is_dir();
        let is_pdf = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
        if !is_dir && !is_pdf {
            continue;
        }
        entries.push(Entry {
            name,
            path,
            is_dir,
            size: metadata.len(),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn display_dir(dir: &Path) -> String {
    if let Some(home) = std::env::home_dir() {
        if dir == home {
            return "~".into();
        }
        if let Ok(relative) = dir.strip_prefix(&home) {
            return format!("~/{}", relative.display());
        }
    }
    dir.display().to_string()
}

pub(super) struct Dialog {
    path: TextArea<'static>,
    step: Step,
    error: Option<String>,
    targets: Cell<(Rect, Rect, Rect)>, // path, submit, back
    first_column: Cell<usize>,
    dir: PathBuf,
    entries: Vec<Entry>,
    selected: usize,
    show_hidden: bool,
    filter: String,
    filtering: bool,
    hits: RefCell<Vec<(usize, Rect)>>,
}

impl Dialog {
    pub(super) fn new(store: Option<&LocalPdfStore>) -> Self {
        let start = store
            .and_then(|store| store.last_browse_dir())
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        Self::browse_at(start)
    }

    fn browse_at(dir: PathBuf) -> Self {
        let mut dialog = Self {
            path: field(""),
            step: Step::Browse,
            error: None,
            targets: Cell::default(),
            first_column: Cell::default(),
            dir,
            entries: Vec::new(),
            selected: 0,
            show_hidden: false,
            filter: String::new(),
            filtering: false,
            hits: RefCell::new(Vec::new()),
        };
        if let Err(error) = dialog.reload() {
            // Remembered folder may have become unreadable; fall back home.
            if let Some(home) = std::env::home_dir()
                && home != dialog.dir
            {
                dialog.dir = home;
                if dialog.reload().is_ok() {
                    return dialog;
                }
            }
            dialog.error = Some(error);
        }
        dialog
    }

    fn reload(&mut self) -> Result<(), String> {
        match read_entries(&self.dir, self.show_hidden) {
            Ok(entries) => {
                self.entries = entries;
                self.selected = self.selected.min(self.visible().len().saturating_sub(1));
                Ok(())
            }
            Err(error) => Err(format!("Cannot read {}: {error}", display_dir(&self.dir))),
        }
    }

    fn visible(&self) -> Vec<usize> {
        let filter = self.filter.to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| filter.is_empty() || entry.name.to_lowercase().contains(&filter))
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.visible()
            .get(self.selected)
            .map(|index| &self.entries[*index])
    }

    fn go_to(&mut self, dir: PathBuf, store: Option<&LocalPdfStore>) {
        let previous = std::mem::replace(&mut self.dir, dir);
        self.filter.clear();
        self.filtering = false;
        self.selected = 0;
        match self.reload() {
            Ok(()) => {
                self.error = None;
                if let Some(store) = store {
                    store.remember_browse_dir(&self.dir);
                }
            }
            Err(error) => {
                // Stay where we were, e.g. a folder without permission.
                self.dir = previous;
                let _ = self.reload();
                self.error = Some(error);
            }
        }
    }

    fn activate(&mut self, store: Option<&LocalPdfStore>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let (path, is_dir) = (entry.path.clone(), entry.is_dir);
        if is_dir {
            self.go_to(path, store);
        } else {
            self.review_path(path, store, true);
        }
    }

    pub(super) fn paste(&mut self, text: &str) -> bool {
        match self.step {
            Step::Review { .. } => false,
            Step::Browse | Step::Path => {
                if text.contains(char::is_control) {
                    self.error = Some("Use a single path without control characters".into());
                    return true;
                }
                // Pasting a path jumps straight to path entry.
                self.step = Step::Path;
                self.error = None;
                self.path = field(text.trim());
                align_caret(&mut self.path);
                true
            }
        }
    }

    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        store: Option<&LocalPdfStore>,
    ) -> Option<DialogOutcome> {
        match self.step {
            Step::Browse => self.browse_key(key, store),
            Step::Path => self.path_key(key, store),
            Step::Review { .. } => {
                if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
                    match key.code {
                        KeyCode::Esc => self.back_from_review(),
                        KeyCode::Char('y') => return self.import(store),
                        _ => {}
                    }
                }
                None
            }
        }
    }

    fn back_from_review(&mut self) {
        if let Step::Review { from_browse, .. } = self.step {
            self.step = if from_browse {
                Step::Browse
            } else {
                Step::Path
            };
            self.error = None;
        }
    }

    fn browse_key(
        &mut self,
        key: KeyEvent,
        store: Option<&LocalPdfStore>,
    ) -> Option<DialogOutcome> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.code == KeyCode::Char('l') && key.modifiers == KeyModifiers::CONTROL {
            self.step = Step::Path;
            self.error = None;
            return None;
        }
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return None;
        }
        let count = self.visible().len();
        match key.code {
            KeyCode::Esc => {
                if self.filtering || !self.filter.is_empty() {
                    self.filter.clear();
                    self.filtering = false;
                    self.selected = 0;
                    None
                } else {
                    Some(DialogOutcome::Close)
                }
            }
            KeyCode::Enter => {
                if self.filtering {
                    self.filtering = false;
                } else {
                    self.activate(store);
                }
                None
            }
            KeyCode::Char('/') if !self.filtering => {
                self.filtering = true;
                None
            }
            KeyCode::Backspace if self.filtering => {
                self.filter.pop();
                self.selected = 0;
                None
            }
            KeyCode::Backspace | KeyCode::Left => {
                if let Some(parent) = self.dir.parent().map(Path::to_owned) {
                    self.go_to(parent, store);
                }
                None
            }
            KeyCode::Char('h') if !self.filtering => {
                if let Some(parent) = self.dir.parent().map(Path::to_owned) {
                    self.go_to(parent, store);
                }
                None
            }
            KeyCode::Right => {
                if matches!(self.selected_entry(), Some(entry) if entry.is_dir) {
                    self.activate(store);
                }
                None
            }
            KeyCode::Char('l') if !self.filtering => {
                if matches!(self.selected_entry(), Some(entry) if entry.is_dir) {
                    self.activate(store);
                }
                None
            }
            KeyCode::Char('.') if !self.filtering => {
                self.show_hidden = !self.show_hidden;
                self.selected = 0;
                if let Err(error) = self.reload() {
                    self.error = Some(error);
                }
                None
            }
            KeyCode::Char(ch) if self.filtering => {
                self.filter.push(ch);
                self.selected = 0;
                None
            }
            _ => {
                if count > 0 {
                    self.selected = move_list_selection(key.code, self.selected, count, 10);
                }
                None
            }
        }
    }

    fn path_key(&mut self, key: KeyEvent, store: Option<&LocalPdfStore>) -> Option<DialogOutcome> {
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Esc => {
                    self.step = Step::Browse;
                    self.error = None;
                    return None;
                }
                KeyCode::Enter => {
                    self.review(store);
                    return None;
                }
                _ => {}
            }
        }
        self.error = None;
        if key.code == KeyCode::Char('a') && key.modifiers == KeyModifiers::CONTROL {
            self.path.select_all();
        } else {
            edit_field(&mut self.path, key);
            align_caret(&mut self.path);
        }
        None
    }

    fn review(&mut self, store: Option<&LocalPdfStore>) {
        let mut path = PathBuf::from(value(&self.path).trim());
        if path.as_os_str().is_empty() {
            self.error = Some("Enter a PDF file path".into());
            return;
        }
        if let Ok(relative) = path.strip_prefix("~")
            && let Some(home) = std::env::home_dir()
        {
            path = home.join(relative);
        }
        self.review_path(path, store, false);
    }

    fn review_path(&mut self, path: PathBuf, store: Option<&LocalPdfStore>, from_browse: bool) {
        let Some(store) = store else {
            self.error = Some("Library is unavailable".into());
            return;
        };
        match LocalPdfStore::inspect(&path) {
            Ok(candidate) => {
                let already_imported = store.contains(&candidate.digest);
                self.error = None;
                if let Some(parent) = path.parent() {
                    store.remember_browse_dir(parent);
                }
                self.step = Step::Review {
                    candidate: Box::new(candidate),
                    already_imported,
                    from_browse,
                };
            }
            Err(error) => {
                self.error = Some(match error.kind() {
                    std::io::ErrorKind::NotFound => {
                        format!("No file at {}", path.display())
                    }
                    _ => error.to_string(),
                });
            }
        }
    }

    fn import(&mut self, store: Option<&LocalPdfStore>) -> Option<DialogOutcome> {
        let Step::Review { candidate, .. } = &self.step else {
            return None;
        };
        let Some(store) = store else {
            self.error = Some("Library is unavailable".into());
            return None;
        };
        match store.import(candidate) {
            Ok((record, already_imported)) => Some(DialogOutcome::Imported {
                record: Box::new(record),
                already_imported,
            }),
            Err(error) => {
                self.error = Some(error.to_string());
                self.back_from_review();
                None
            }
        }
    }

    pub(super) fn mouse(
        &mut self,
        mouse: MouseEvent,
        store: Option<&LocalPdfStore>,
    ) -> Option<DialogOutcome> {
        let point = Position::new(mouse.column, mouse.row);
        let (path, submit, back) = self.targets.get();
        match mouse.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                if matches!(self.step, Step::Browse) {
                    let count = self.visible().len();
                    if count > 0 {
                        self.selected = if mouse.kind == MouseEventKind::ScrollDown {
                            (self.selected + 1).min(count - 1)
                        } else {
                            self.selected.saturating_sub(1)
                        };
                    }
                }
                return None;
            }
            MouseEventKind::Down(MouseButton::Left) => {}
            _ => return None,
        }
        if back.contains(point) {
            return match self.step {
                Step::Browse => Some(DialogOutcome::Close),
                Step::Path => {
                    self.step = Step::Browse;
                    self.error = None;
                    None
                }
                Step::Review { .. } => {
                    self.back_from_review();
                    None
                }
            };
        }
        if submit.contains(point) {
            return match self.step {
                Step::Browse => {
                    self.activate(store);
                    None
                }
                Step::Path => {
                    self.review(store);
                    None
                }
                Step::Review { .. } => self.import(store),
            };
        }
        if matches!(self.step, Step::Browse) {
            let hit = self
                .hits
                .borrow()
                .iter()
                .find(|(_, bounds)| bounds.contains(point))
                .map(|(index, _)| *index);
            if let Some(index) = hit {
                let already = index == self.selected;
                self.selected = index;
                if already {
                    self.activate(store);
                }
            }
            return None;
        }
        if path.contains(point) && matches!(self.step, Step::Path) {
            place_caret(&mut self.path, path, point, self.first_column.get());
        }
        None
    }

    pub(super) fn hover(&self, frame: &mut Frame, hover: &theme::Hover) {
        let (_, submit, back) = self.targets.get();
        hover.paint_all(frame, [submit, back]);
    }

    pub(super) fn draw(&self, frame: &mut Frame) {
        self.hits.borrow_mut().clear();
        let (title, width, height) = match self.step {
            Step::Browse => (" Import local PDF ", 84, 26),
            Step::Path => (" Import local PDF ", 72, 10),
            Step::Review { .. } => (" Review local PDF import ", 72, 14),
        };
        let frame_area = frame.area();
        let area = frame_area.centered(
            Constraint::Length(width.min(frame_area.width)),
            Constraint::Length(height.min(frame_area.height)),
        );
        let block = Block::bordered()
            .border_style(theme::focus_rail(true))
            .style(theme::dialog())
            .title(Line::styled(title, theme::dialog_title()));
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);

        let [body, rule, footer] = view::shortcut_rows(view::dialog_content(area), 1, 3);
        let mut targets = (Rect::default(), Rect::default(), Rect::default());
        if body.width < 24 || body.height < 3 {
            frame.render_widget("Enlarge window", body);
            self.targets.set(targets);
            return;
        }
        view::draw_footer_rule(frame, rule);
        let mut x = footer.x;
        let mut button = |frame: &mut Frame, key: &str, label: &str, primary: bool| {
            let line = if primary {
                theme::keycap_action(key, label, theme::primary_action())
            } else {
                theme::shortcuts(&[(key, label)])
            };
            let width = line.width() as u16;
            if width > footer.right().saturating_sub(x) {
                return Rect::default();
            }
            let area = Rect::new(x, footer.y, width, footer.height);
            frame.render_widget(line, area);
            x = area.right().saturating_add(2);
            area
        };

        match &self.step {
            Step::Browse => {
                self.draw_browser(frame, body);
                targets.1 = button(frame, "Enter", "Open", false);
                button(frame, "h", "Up", false);
                button(frame, "/", "Filter", false);
                button(frame, ".", "Hidden", false);
                button(frame, "Ctrl-L", "Path", false);
                targets.2 = button(frame, "Esc", "Cancel", false);
            }
            Step::Path => {
                frame.render_widget(Line::styled("PDF file", theme::title(true)), body);
                let gap = if body.height >= 5 { 2 } else { 1 };
                targets.0 = body.rows().nth(gap).unwrap_or_default();
                self.first_column
                    .set(super::text::draw_single_line(frame, targets.0, &self.path));
                let feedback = view::below_header(body, gap as u16 + 1);
                let message = match &self.error {
                    Some(error) => Line::styled(error, theme::attention(true)),
                    None => Line::styled(
                        "The PDF is copied into the library. The original file is left as it is.",
                        theme::muted(),
                    ),
                };
                frame.render_widget(Paragraph::new(message).wrap(Wrap { trim: false }), feedback);
                targets.1 = button(frame, "Enter", "Review", false);
                targets.2 = button(frame, "Esc", "Browse", false);
            }
            Step::Review {
                candidate,
                already_imported,
                ..
            } => {
                let mut lines = vec![
                    Line::styled(candidate.title.clone(), theme::title(true)),
                    Line::default(),
                ];
                if !candidate.authors.is_empty() {
                    lines.push(Line::styled(candidate.authors.join(", "), theme::muted()));
                }
                lines.push(Line::styled(
                    format!(
                        "{}  ·  {} {}",
                        candidate.source_name,
                        candidate.pages,
                        if candidate.pages == 1 {
                            "page"
                        } else {
                            "pages"
                        }
                    ),
                    theme::muted(),
                ));
                lines.push(Line::default());
                lines.push(if *already_imported {
                    Line::styled(
                        "This PDF is already in Local PDFs. Importing again opens the existing copy.",
                        theme::attention(true),
                    )
                } else {
                    Line::styled(
                        "A copy will be kept in the library, apart from Saved papers.",
                        theme::muted(),
                    )
                });
                if let Some(error) = &self.error {
                    lines.push(Line::styled(error.clone(), theme::attention(true)));
                }
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
                targets.2 = button(frame, "Esc", "Back", false);
                targets.1 = button(
                    frame,
                    "y",
                    if *already_imported { "Open" } else { "Import" },
                    true,
                );
            }
        }
        self.targets.set(targets);
    }

    fn draw_browser(&self, frame: &mut Frame, body: Rect) {
        let width = usize::from(body.width);
        frame.render_widget(
            Line::styled(truncate(&display_dir(&self.dir), width), theme::title(true)),
            body,
        );
        let mut rows = view::below_header(body, 1);
        if self.filtering || !self.filter.is_empty() {
            let label = format!("/{}{}", self.filter, if self.filtering { "▏" } else { "" });
            frame.render_widget(Line::styled(truncate(&label, width), theme::muted()), rows);
            rows = view::below_header(rows, 1);
        }
        // Reserve the last row for the note/error line.
        let note = Rect {
            y: body.bottom().saturating_sub(1),
            height: 1,
            ..body
        };
        let list = Rect {
            height: note.y.saturating_sub(rows.y),
            ..rows
        };
        let visible = self.visible();
        if visible.is_empty() {
            let message = if self.filter.is_empty() {
                "No folders or PDFs here"
            } else {
                "Nothing matches the filter"
            };
            frame.render_widget(Line::styled(message, theme::muted()), list);
        } else if list.height > 0 {
            let capacity = usize::from(list.height);
            let start = self
                .selected
                .saturating_sub(capacity - 1)
                .min(visible.len().saturating_sub(capacity.min(visible.len())));
            for (offset, index) in visible[start..].iter().take(capacity).enumerate() {
                let entry = &self.entries[*index];
                let row = Rect::new(list.x, list.y + offset as u16, list.width, 1);
                self.hits.borrow_mut().push((start + offset, row));
                let selected = start + offset == self.selected;
                if selected {
                    frame
                        .buffer_mut()
                        .set_style(row, Style::new().bg(theme::SELECTION));
                }
                let style = if selected {
                    theme::title(true)
                } else if entry.is_dir {
                    theme::title(false)
                } else {
                    Style::new()
                };
                let label = if entry.is_dir {
                    format!("{}/", entry.name)
                } else {
                    entry.name.clone()
                };
                let size = if entry.is_dir {
                    String::new()
                } else {
                    format_size(entry.size)
                };
                let label_width = width.saturating_sub(size.len() + 2);
                let line = Line::from(vec![
                    Span::styled(truncate(&label, label_width), style),
                    Span::styled(
                        format!(
                            "{:>width$}",
                            size,
                            width =
                                width.saturating_sub(truncate(&label, label_width).chars().count())
                        ),
                        Style::new().fg(theme::METADATA),
                    ),
                ]);
                frame.render_widget(line, row);
            }
        }
        let message = match &self.error {
            Some(error) => Line::styled(truncate(error, width), theme::attention(true)),
            None => Line::styled(
                truncate(
                    "Showing folders and PDFs only. The PDF is copied into the library.",
                    width,
                ),
                theme::muted(),
            ),
        };
        frame.render_widget(message, note);
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn record(title: &str, digest: &str) -> LocalPdf {
        LocalPdf {
            paper: Paper {
                id: crate::paper::PaperId::local(digest).unwrap(),
                title: title.into(),
                authors: vec!["A. Author".into()],
                summary: String::new(),
                categories: Vec::new(),
                pdf_url: String::new(),
                pdf_check_failed: false,
                published_at: None,
                publication: None,
            },
            pages: 3,
            source_name: "paper.pdf".into(),
            position: Default::default(),
        }
    }

    #[test]
    fn list_shows_titles_and_opens_the_selection() {
        let mut section = Section {
            records: vec![
                record("First paper", &"a".repeat(64)),
                record("Second paper", &"b".repeat(64)),
            ],
            ..Section::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|frame| section.draw(frame, frame.area(), true))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Local PDFs"), "{text}");
        assert!(text.contains("First paper"));
        assert!(text.contains("Second paper"));
        assert!(text.contains("3 pages"));

        assert!(section.key(KeyCode::Down).is_none());
        match section.key(KeyCode::Enter) {
            Some(Action::Open(paper)) => assert_eq!(paper.title, "Second paper"),
            _ => panic!("Enter opens the selected local PDF"),
        }
        assert!(matches!(
            section.key(KeyCode::Char('o')),
            Some(Action::Import)
        ));
        assert!(matches!(
            section.key(KeyCode::Char('x')),
            Some(Action::Remove(_))
        ));
    }

    fn press(dialog: &mut Dialog, code: KeyCode, store: Option<&LocalPdfStore>) {
        assert!(
            dialog
                .key(KeyEvent::new(code, KeyModifiers::NONE), store,)
                .is_none()
        );
    }

    fn names(dialog: &Dialog) -> Vec<&str> {
        dialog
            .visible()
            .iter()
            .map(|index| dialog.entries[*index].name.as_str())
            .collect()
    }

    #[test]
    fn browser_lists_folders_then_pdfs_and_navigates() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("papers")).unwrap();
        std::fs::create_dir(root.path().join(".hidden")).unwrap();
        std::fs::write(root.path().join("b.pdf"), b"%PDF-").unwrap();
        std::fs::write(root.path().join("A.PDF"), b"%PDF-").unwrap();
        std::fs::write(root.path().join("notes.txt"), b"hi").unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("website/static/papers/0006368.pdf"),
            root.path().join("papers/paper.pdf"),
        )
        .unwrap();
        let library = tempfile::tempdir().unwrap();
        let store = LocalPdfStore::new(library.path());

        let mut dialog = Dialog::browse_at(root.path().to_owned());
        assert_eq!(names(&dialog), ["papers", "A.PDF", "b.pdf"]);
        // Hidden toggle reveals dotfolders.
        press(&mut dialog, KeyCode::Char('.'), Some(&store));
        assert_eq!(names(&dialog), [".hidden", "papers", "A.PDF", "b.pdf"]);
        press(&mut dialog, KeyCode::Char('.'), Some(&store));

        // Filter narrows by name; Esc clears it instead of closing.
        press(&mut dialog, KeyCode::Char('/'), Some(&store));
        press(&mut dialog, KeyCode::Char('b'), Some(&store));
        assert_eq!(names(&dialog), ["b.pdf"]);
        press(&mut dialog, KeyCode::Esc, Some(&store));
        assert_eq!(names(&dialog), ["papers", "A.PDF", "b.pdf"]);

        // Enter the folder, select the PDF, land on review; Esc returns.
        press(&mut dialog, KeyCode::Enter, Some(&store));
        assert_eq!(dialog.dir, root.path().join("papers"));
        assert_eq!(names(&dialog), ["paper.pdf"]);
        assert_eq!(store.last_browse_dir(), Some(dialog.dir.clone()));
        press(&mut dialog, KeyCode::Enter, Some(&store));
        assert!(matches!(dialog.step, Step::Review { .. }));
        press(&mut dialog, KeyCode::Esc, Some(&store));
        assert!(matches!(dialog.step, Step::Browse));
        // h goes back up.
        press(&mut dialog, KeyCode::Char('h'), Some(&store));
        assert_eq!(dialog.dir, root.path());
    }

    #[test]
    fn browser_stays_put_on_unreadable_folder() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let locked = root.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut dialog = Dialog::browse_at(root.path().to_owned());
        // Root can read anything; only assert when permissions bite.
        if std::fs::read_dir(&locked).is_err() {
            press(&mut dialog, KeyCode::Enter, None);
            assert_eq!(dialog.dir, root.path());
            assert!(dialog.error.is_some());
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn browser_resumes_at_remembered_folder() {
        let library = tempfile::tempdir().unwrap();
        let store = LocalPdfStore::new(library.path());
        let elsewhere = tempfile::tempdir().unwrap();
        store.remember_browse_dir(elsewhere.path());
        let dialog = Dialog::new(Some(&store));
        assert_eq!(dialog.dir, elsewhere.path());
        // A remembered folder that vanished falls back to home.
        store.remember_browse_dir(Path::new("/nonexistent-didakt-dir"));
        assert_eq!(store.last_browse_dir(), None);
        let dialog = Dialog::new(Some(&store));
        assert_eq!(dialog.dir, std::env::home_dir().unwrap());
    }

    #[test]
    fn empty_section_explains_how_to_import() {
        let section = Section::default();
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|frame| section.draw(frame, frame.area(), true))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("No local PDFs yet"), "{text}");
        assert!(text.contains("import a PDF"));
    }
}
