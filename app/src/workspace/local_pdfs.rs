//! The Local PDFs section: PDFs imported from local files, kept apart from
//! Saved papers. The files themselves are copied into the library (see
//! `crate::local_pdfs`); this module is only the list and import dialog.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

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
    Path,
    Review {
        candidate: Box<LocalPdfCandidate>,
        already_imported: bool,
    },
}

pub(super) enum DialogOutcome {
    Close,
    Imported {
        record: Box<LocalPdf>,
        already_imported: bool,
    },
}

pub(super) struct Dialog {
    path: TextArea<'static>,
    step: Step,
    error: Option<String>,
    targets: Cell<(Rect, Rect, Rect)>, // path, submit, back
    first_column: Cell<usize>,
}

impl Dialog {
    pub(super) fn new() -> Self {
        Self {
            path: field(""),
            step: Step::Path,
            error: None,
            targets: Cell::default(),
            first_column: Cell::default(),
        }
    }

    pub(super) fn paste(&mut self, text: &str) -> bool {
        if !matches!(self.step, Step::Path) {
            return false;
        }
        if text.contains(char::is_control) {
            self.error = Some("Use a single path without control characters".into());
            return true;
        }
        self.error = None;
        let inserted = self.path.insert_str(text.trim());
        align_caret(&mut self.path);
        inserted
    }

    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        store: Option<&LocalPdfStore>,
    ) -> Option<DialogOutcome> {
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            match (&self.step, key.code) {
                (_, KeyCode::Esc) => {
                    return Some(match self.step {
                        Step::Path => DialogOutcome::Close,
                        Step::Review { .. } => {
                            self.step = Step::Path;
                            self.error = None;
                            return None;
                        }
                    });
                }
                (Step::Review { .. }, KeyCode::Char('y')) => return self.import(store),
                (Step::Path, KeyCode::Enter) => {
                    self.review(store);
                    return None;
                }
                _ => {}
            }
        }
        if matches!(self.step, Step::Path) {
            self.error = None;
            if key.code == KeyCode::Char('a') && key.modifiers == KeyModifiers::CONTROL {
                self.path.select_all();
            } else {
                edit_field(&mut self.path, key);
                align_caret(&mut self.path);
            }
        }
        None
    }

    fn review(&mut self, store: Option<&LocalPdfStore>) {
        let Some(store) = store else {
            self.error = Some("Library is unavailable".into());
            return;
        };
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
        match LocalPdfStore::inspect(&path) {
            Ok(candidate) => {
                let already_imported = store.contains(&candidate.digest);
                self.error = None;
                self.step = Step::Review {
                    candidate: Box::new(candidate),
                    already_imported,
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
                self.step = Step::Path;
                None
            }
        }
    }

    pub(super) fn mouse(
        &mut self,
        mouse: MouseEvent,
        store: Option<&LocalPdfStore>,
    ) -> Option<DialogOutcome> {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        let point = Position::new(mouse.column, mouse.row);
        let (path, submit, back) = self.targets.get();
        if back.contains(point) {
            return match self.step {
                Step::Path => Some(DialogOutcome::Close),
                Step::Review { .. } => {
                    self.step = Step::Path;
                    self.error = None;
                    None
                }
            };
        }
        if submit.contains(point) {
            return match self.step {
                Step::Path => {
                    self.review(store);
                    None
                }
                Step::Review { .. } => self.import(store),
            };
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
        let (title, height) = match self.step {
            Step::Path => (" Import local PDF ", 10),
            Step::Review { .. } => (" Review local PDF import ", 14),
        };
        let area = frame
            .area()
            .centered(Constraint::Length(72), Constraint::Length(height));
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
                targets.2 = button(frame, "Esc", "Cancel", false);
            }
            Step::Review {
                candidate,
                already_imported,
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
