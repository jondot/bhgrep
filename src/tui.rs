use crate::browsers;
use crate::browsers::{Browser, HistoryEntry};
use crate::output::format_time_ago;
use crate::search::{search_with_strategy, FUZZY_MATCHING, REGEX_MATCHING};
use std::sync::Arc;

use crate::SearchMode;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use ratatui::Terminal;
use std::collections::HashSet;
use std::io;
use std::time::{Duration, Instant};

const SEARCH_INPUT_HEIGHT: u16 = 3;
const STATUS_BAR_HEIGHT: u16 = 3;
const RESULTS_PERCENTAGE: u16 = 60;
const PREVIEW_PERCENTAGE: u16 = 40;
const TITLE_TRUNCATE_LENGTH: usize = 50;
const TUI_RESULT_LIMIT: usize = 100;
const EVENT_POLL_DURATION_MS: u64 = 50;

const STATUS_ENTER_OPEN: &str = "Enter: Open";
const STATUS_CTRL_Y_COPY: &str = "Ctrl+Y: Copy";
const STATUS_ESC_QUIT: &str = "Esc: Quit";
const STATUS_CTRL_U_CLEAR: &str = "Ctrl+U: Clear";
const PREVIEW_NO_RESULTS: &str = "No results";

pub struct App {
    entries: Option<Arc<Vec<HistoryEntry>>>,
    search_query: String,
    results: Vec<(HistoryEntry, i64)>,
    selected_index: usize,
    list_state: ListState,
    query_time: Option<Duration>,
    browsers_searched: std::collections::HashSet<Browser>,
    mode: SearchMode,
    browsers: Option<Vec<Browser>>,
    cache_freshness_secs: u64,
}

impl App {
    pub async fn new(
        entries: Option<Arc<Vec<HistoryEntry>>>,
        mode: SearchMode,
        browsers: Option<&[Browser]>,
        cache_freshness_secs: u64,
    ) -> Self {
        let browsers_vec = browsers.map(<[Browser]>::to_vec);
        let mut app = Self {
            entries,
            search_query: String::new(),
            results: Vec::new(),
            selected_index: 0,
            list_state: ListState::default(),
            query_time: None,
            browsers_searched: HashSet::new(),
            mode,
            browsers: browsers_vec,
            cache_freshness_secs,
        };
        app.update_results().await;
        app
    }

    async fn update_results(&mut self) {
        let start = Instant::now();
        self.results = match self.mode {
            SearchMode::Fuzzy => {
                if let Some(ref entries) = self.entries {
                    search_with_strategy(
                        Box::new(FUZZY_MATCHING),
                        &self.search_query,
                        Arc::clone(entries),
                        TUI_RESULT_LIMIT,
                    )
                    .await
                } else {
                    Vec::new()
                }
            }
            SearchMode::Regex => {
                if let Some(ref entries) = self.entries {
                    search_with_strategy(
                        Box::new(REGEX_MATCHING),
                        &self.search_query,
                        Arc::clone(entries),
                        TUI_RESULT_LIMIT,
                    )
                    .await
                } else {
                    Vec::new()
                }
            }
            SearchMode::Db => browsers::search_databases(
                &self.search_query,
                self.browsers.as_deref(),
                TUI_RESULT_LIMIT,
                self.cache_freshness_secs,
            )
            .await
            .unwrap_or_default(),
        };
        self.query_time = Some(start.elapsed());

        self.browsers_searched = self
            .results
            .iter()
            .map(|(entry, _)| entry.browser.clone())
            .collect();

        if self.selected_index >= self.results.len() && !self.results.is_empty() {
            self.selected_index = self.results.len() - 1;
        }
        self.list_state.select(Some(self.selected_index));
    }

    pub fn handle_input(
        &mut self,
        key: KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) -> AppAction {
        match key {
            KeyCode::Char('y' | 'Y')
                if modifiers.contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some((entry, _)) = self.results.get(self.selected_index) {
                    AppAction::CopyOnly(entry.url.clone())
                } else {
                    AppAction::Continue
                }
            }
            KeyCode::Char('u') if modifiers.contains(crossterm::event::KeyModifiers::CONTROL) => {
                self.search_query.clear();
                self.selected_index = 0;
                AppAction::UpdateSearch
            }
            KeyCode::Char(c) => {
                self.search_query.push(c);
                self.selected_index = 0;
                AppAction::UpdateSearch
            }
            KeyCode::Backspace => {
                self.search_query.pop();
                self.selected_index = 0;
                AppAction::UpdateSearch
            }
            KeyCode::Up => {
                if self.selected_index > 0 {
                    self.selected_index -= 1;
                    self.list_state.select(Some(self.selected_index));
                }
                AppAction::Continue
            }
            KeyCode::Down => {
                if self.selected_index < self.results.len().saturating_sub(1) {
                    self.selected_index += 1;
                    self.list_state.select(Some(self.selected_index));
                }
                AppAction::Continue
            }
            KeyCode::Enter => {
                if let Some((entry, _)) = self.results.get(self.selected_index) {
                    AppAction::Open(entry.url.clone())
                } else {
                    AppAction::Continue
                }
            }
            KeyCode::Esc => AppAction::Quit,
            _ => AppAction::Continue,
        }
    }

    pub fn render(&mut self, f: &mut Frame) {
        let chunks = Layout::default()
            .constraints([
                Constraint::Length(SEARCH_INPUT_HEIGHT),
                Constraint::Min(0),
                Constraint::Length(STATUS_BAR_HEIGHT),
            ])
            .split(f.size());

        let search_input = Paragraph::new(self.search_query.as_str())
            .block(Block::default().borders(Borders::ALL).title("Search"))
            .style(Style::default().fg(Color::Yellow));
        f.render_widget(search_input, chunks[0]);

        let main_chunks = Layout::default()
            .constraints([
                Constraint::Percentage(RESULTS_PERCENTAGE),
                Constraint::Percentage(PREVIEW_PERCENTAGE),
            ])
            .direction(ratatui::layout::Direction::Horizontal)
            .split(chunks[1]);

        let items: Vec<ListItem> = self
            .results
            .iter()
            .map(|(entry, _score)| {
                let title = if entry.title.chars().count() > TITLE_TRUNCATE_LENGTH {
                    let truncated: String =
                        entry.title.chars().take(TITLE_TRUNCATE_LENGTH).collect();
                    format!("{truncated}...")
                } else {
                    entry.title.clone()
                };
                let text = format!("[{}] {title}", entry.browser.as_str());
                ListItem::new(text)
            })
            .collect();

        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title("Results"))
            .highlight_style(
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            );
        f.render_stateful_widget(list, main_chunks[0], &mut self.list_state);

        if let Some((entry, _score)) = self.results.get(self.selected_index) {
            let preview_text = vec![
                Line::from(vec![Span::styled("URL:", Style::default().fg(Color::Cyan))]),
                Line::from(entry.url.as_str()),
                Line::from(""),
                Line::from(vec![Span::styled(
                    "Title:",
                    Style::default().fg(Color::Cyan),
                )]),
                Line::from(entry.title.as_str()),
                Line::from(""),
                Line::from(vec![Span::styled(
                    "Last visited:",
                    Style::default().fg(Color::Cyan),
                )]),
                Line::from(format_time_ago(&entry.last_visit)),
                Line::from(""),
                Line::from(vec![Span::styled(
                    "Visit count:",
                    Style::default().fg(Color::Cyan),
                )]),
                Line::from(entry.visit_count.to_string()),
            ];

            let preview = Paragraph::new(preview_text)
                .block(Block::default().borders(Borders::ALL).title("Preview"))
                .wrap(Wrap { trim: true });
            f.render_widget(preview, main_chunks[1]);
        } else {
            let preview = Paragraph::new(PREVIEW_NO_RESULTS)
                .block(Block::default().borders(Borders::ALL).title("Preview"));
            f.render_widget(preview, main_chunks[1]);
        }

        let mut status_parts = vec![
            STATUS_ENTER_OPEN.to_string(),
            STATUS_CTRL_Y_COPY.to_string(),
            STATUS_ESC_QUIT.to_string(),
            STATUS_CTRL_U_CLEAR.to_string(),
        ];

        if let Some(query_time) = self.query_time {
            let time_ms = query_time.as_millis();
            let time_str = if time_ms < 1 {
                "<1ms".to_string()
            } else if time_ms < 1000 {
                format!("{time_ms}ms")
            } else {
                format!("{:.2}s", query_time.as_secs_f64())
            };
            status_parts.push(format!("Time: {time_str}"));
        }

        status_parts.push(format!("Results: {}", self.results.len()));

        let browsers_str: Vec<String> = {
            let mut browsers: Vec<&Browser> = self.browsers_searched.iter().collect();
            browsers.sort_unstable();
            browsers
                .into_iter()
                .map(|b| b.as_str().to_string())
                .collect()
        };
        if !browsers_str.is_empty() {
            status_parts.push(format!("Browsers: {}", browsers_str.join(", ")));
        }

        let status_text = status_parts.join(" | ");
        let status = Paragraph::new(status_text)
            .block(Block::default().borders(Borders::ALL))
            .style(Style::default().fg(Color::Gray));
        f.render_widget(status, chunks[2]);
    }
}

pub enum AppAction {
    Continue,
    UpdateSearch,
    Quit,
    Open(String),
    CopyOnly(String),
}

pub async fn run_tui(
    history_data: Option<&(Vec<HistoryEntry>, Vec<Browser>)>,
    mode: SearchMode,
    cache_freshness_secs: u64,
) -> Result<AppAction, io::Error> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let entries = history_data.map(|(entries, _)| Arc::new(entries.clone()));
    let browsers = history_data.map(|(_, browsers)| browsers.as_slice());
    let mut app = App::new(entries, mode, browsers, cache_freshness_secs).await;

    loop {
        terminal.draw(|f| app.render(f))?;

        if crossterm::event::poll(Duration::from_millis(EVENT_POLL_DURATION_MS))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    let action = app.handle_input(key.code, key.modifiers);
                    match action {
                        AppAction::UpdateSearch => {
                            app.update_results().await;
                        }
                        AppAction::Quit | AppAction::Open(_) => {
                            disable_raw_mode()?;
                            execute!(
                                terminal.backend_mut(),
                                LeaveAlternateScreen,
                                DisableMouseCapture
                            )?;
                            terminal.show_cursor()?;
                            return Ok(action);
                        }
                        AppAction::CopyOnly(url) => {
                            let url_clone = url.clone();
                            tokio::spawn(async move {
                                use arboard::Clipboard;
                                if let Ok(mut clipboard) = Clipboard::new() {
                                    let _ = clipboard.set_text(&url_clone);
                                }
                            });
                        }
                        AppAction::Continue => {}
                    }
                }
            }
        }
    }
}
