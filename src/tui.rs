use std::time::Duration;

use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout},
    style::{Style, Stylize},
    text::Line,
    widgets::{Block, Borders, List, ListState, Paragraph, Tabs, Wrap},
};
use rusqlite::Connection;

use crate::{
    report::{self, Filter, Row, View},
    table,
};

const VIEWS: [View; 4] = [
    View::Stats { exact: false },
    View::History { limit: 200 },
    View::Unused,
    View::Status,
];

#[derive(Default)]
struct Browser {
    tab: usize,
    rows: Vec<Row>,
    list: ListState,
    search: String,
    editing: bool,
    expanded: bool,
    refresh: bool,
    page: u16,
}

impl Browser {
    fn following(&self) -> bool {
        matches!(VIEWS[self.tab], View::History { .. } | View::Status)
            && self.list.selected().unwrap_or_default() == 0
            && !self.editing
            && !self.expanded
    }

    fn draw(&mut self, frame: &mut Frame, filter: &Filter) {
        let view = VIEWS[self.tab];
        let needle = self.search.to_lowercase();
        let rows: Vec<_> = self
            .rows
            .iter()
            .filter(|r| needle.is_empty() || r.iter().any(|v| v.to_lowercase().contains(&needle)))
            .collect();
        let area = frame.area();
        let narrow = area.width < 70;
        let details = if self.expanded {
            area.height.saturating_sub(7)
        } else if area.height < 12 {
            0
        } else {
            5
        };
        let [tabs, header, body, detail, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(details),
            Constraint::Length(1),
        ])
        .areas(area);
        self.page = body.height.max(1);
        let titles = VIEWS.iter().enumerate().map(|(i, v)| {
            if narrow {
                v.title().to_string()
            } else {
                format!("{} {}", i + 1, v.title())
            }
        });
        let mut scope = Line::from(if view == View::Status {
            " System ".to_owned()
        } else {
            format!(" {} ", filter.scope())
        });
        if self.following() {
            scope.push_span(" AUTO ".black().on_green());
        }
        let tabs_widget = Tabs::new(titles)
            .select(self.tab)
            .divider(" ")
            .highlight_style(Style::new().black().on_cyan().bold())
            .block(
                Block::default()
                    .borders(Borders::BOTTOM)
                    .title_bottom(scope.right_aligned())
                    .border_style(Style::new().dark_gray()),
            );
        frame.render_widget(tabs_widget, tabs);

        let table = table::render(view, &rows, body.width.saturating_sub(2) as usize);
        let [_, labels] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(header);
        frame.render_widget(table.header, labels);
        if rows.is_empty() {
            self.list.select(None);
            frame.render_widget("  No matching records.", body);
        } else {
            if self.list.selected().is_none() {
                self.list.select_first();
            }
            let list = List::new(table.lines)
                .highlight_symbol("> ")
                .highlight_style(Style::new().reversed());
            frame.render_stateful_widget(list, body, &mut self.list);
        }

        let index = self.list.selected();
        let selected = index
            .and_then(|i| rows.get(i))
            .map_or_else(String::new, |r| view.detail(r));
        let title = format!(" {} / {} ", index.map_or(0, |i| i + 1), rows.len());
        let block = Block::default()
            .borders(Borders::TOP)
            .border_style(Style::new().dark_gray())
            .title(title.cyan());
        frame.render_widget(
            Paragraph::new(selected)
                .block(block)
                .wrap(Wrap { trim: false }),
            detail,
        );
        let footer_line = if self.editing {
            Line::from(format!(" /{}_", self.search)).yellow()
        } else {
            let keys = if narrow {
                " Tab  j/k  /  r  q "
            } else {
                " Tab views  j/k move  / search  Enter details  r refresh  q quit "
            };
            let mut line = Line::from(keys);
            if !self.search.is_empty() {
                line.push_span(format!(" /{} ", self.search).yellow());
            }
            line
        };
        frame.render_widget(footer_line.reversed(), footer);
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        use KeyCode::*;
        if key.code == Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.editing {
            match key.code {
                Esc => {
                    self.editing = false;
                    self.search.clear();
                }
                Enter => self.editing = false,
                Backspace => {
                    self.search.pop();
                }
                Char(c) if !c.is_control() => self.search.push(c),
                _ => {}
            }
            self.list.select(None);
            return true;
        }
        let tab = match key.code {
            Char('q') => return false,
            Esc if self.expanded => {
                self.expanded = false;
                return true;
            }
            Esc if !self.search.is_empty() => {
                self.search.clear();
                self.list.select(None);
                return true;
            }
            Esc => return false,
            Tab | Right => (self.tab + 1) % VIEWS.len(),
            BackTab | Left => (self.tab + VIEWS.len() - 1) % VIEWS.len(),
            Char(c @ '1'..='4') => (c as u8 - b'1') as usize,
            _ => self.tab,
        };
        if tab != self.tab {
            self.tab = tab;
            self.search.clear();
            self.expanded = false;
            self.list.select(None);
            self.refresh = true;
        }
        match key.code {
            Up | Char('k') => self.list.select_previous(),
            Down | Char('j') => self.list.select_next(),
            PageUp => self.list.scroll_up_by(self.page),
            PageDown => self.list.scroll_down_by(self.page),
            Home | Char('g') => self.list.select_first(),
            End | Char('G') => self.list.select_last(),
            Char('/') => self.editing = true,
            Enter => self.expanded = !self.expanded,
            Char('r') => self.refresh = true,
            _ => {}
        }
        true
    }

    fn browse(
        &mut self,
        term: &mut DefaultTerminal,
        db: &Connection,
        filter: &Filter,
    ) -> Result<()> {
        self.refresh = true;
        loop {
            let view = VIEWS[self.tab];
            if self.refresh {
                self.rows = report::browser_rows(db, view, filter)?;
                self.refresh = false;
            }
            term.draw(|f| self.draw(f, filter))?;
            // Follow the newest events only at the top. Never rescan the
            // all-time aggregates on a timer or move a row being inspected.
            if self.following() && !event::poll(Duration::from_secs(2))? {
                self.refresh = true;
                continue;
            }
            if let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
                && !self.key(key)
            {
                return Ok(());
            }
        }
    }
}

pub fn run(db: &Connection, filter: &Filter) -> Result<()> {
    let mut term = ratatui::try_init()?;
    let result = Browser::default().browse(&mut term, db, filter);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn stats_details_show_current_declarations_without_multiplying_launches() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "
            INSERT INTO binaries VALUES (1, '/nix/store/old-git/bin/git', 'git', 'bin/git'),
                                        (2, '/nix/store/tmp-jq/bin/jq', 'jq', 'bin/jq');
            INSERT INTO executions VALUES (1, 1, NULL, 1000, 11, 1, 'zsh'),
                                          (2, 2, NULL, 1000, 12, 1, 'agent');
            INSERT INTO installed VALUES
                ('git', '/nix/store/abc-source/common.nix', '/nix/store/new-git/bin/git'),
                ('git', '/nix/store/abc-source/common.nix', '/nix/store/new-git/bin/git-shell'),
                ('git', '/nix/store/abc-source/work.nix', '/nix/store/new-git/bin/git'),
                ('tools', '/nix/store/abc-source/tools.nix', '/nix/store/old-git/bin/git');",
        )?;
        let filter = Filter::default();
        let mut browser = Browser {
            rows: report::browser_rows(&db, VIEWS[0], &filter)?,
            ..Default::default()
        };
        assert_eq!(browser.rows[0][2], "1");
        browser.key(KeyCode::Enter.into());
        let mut term = Terminal::new(TestBackend::new(80, 20))?;
        term.draw(|f| browser.draw(f, &filter))?;
        let screen = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(screen.contains("Declared in: common.nix"));
        assert_eq!(screen.matches("common.nix").count(), 1);
        assert!(screen.contains("work.nix") && screen.contains("tools.nix"));
        assert!(VIEWS[0].detail(&browser.rows[1]).contains("No match"));
        Ok(())
    }

    #[test]
    fn history_search_keeps_details_in_sync_and_pauses_following() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "
            INSERT INTO binaries VALUES (1, '/nix/store/abc-git/bin/git', 'git', 'bin/git'),
                                        (2, '/nix/store/def-jq/bin/jq', 'jq', 'bin/jq');
            INSERT INTO executions VALUES (1, 1, NULL, 1000, 11, 1, 'zsh'),
                                          (2, 2, NULL, 1000, 12, 1, 'agent');",
        )?;
        let filter = Filter::default();
        let mut browser = Browser::default();
        browser.key(KeyCode::Tab.into());
        browser.rows = report::load(&db, VIEWS[browser.tab], &filter)?;
        let mut term = Terminal::new(TestBackend::new(64, 16))?;
        term.draw(|f| browser.draw(f, &filter))?;
        assert!(browser.following());
        browser.key(KeyCode::Down.into());
        assert!(!browser.following());
        for c in "/GIT".chars() {
            browser.key(KeyCode::Char(c).into());
        }
        browser.key(KeyCode::Enter.into());
        term.draw(|f| browser.draw(f, &filter))?;
        let screen = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(screen.contains("/nix/store/abc-git/bin/git"));
        assert!(screen.contains("1 / 1"));
        assert!(browser.following());
        Ok(())
    }
}
