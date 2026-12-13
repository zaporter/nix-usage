use std::{
    env,
    io::{self, Write},
};

use anyhow::Result;
use ratatui::{
    backend::IntoCrossterm,
    crossterm::{style::ContentStyle, terminal},
    style::{Style, Stylize},
    symbols::line::HORIZONTAL,
    text::{Line, Span},
};
use unicode_truncate::UnicodeTruncateStr;
use unicode_width::UnicodeWidthStr;

use crate::report::{Row, View};

impl View {
    pub fn title(self) -> &'static str {
        match self {
            Self::Stats { .. } => "Stats",
            Self::History { .. } => "History",
            Self::Unused => "Unused",
            Self::Status => "Status",
        }
    }

    pub fn detail(self, row: &Row) -> String {
        match self {
            Self::Stats { .. } => {
                let sources = row[4..].iter().map(|s| declaration(s)).collect::<Vec<_>>();
                let declared = if sources.is_empty() {
                    "No match in current system packages".to_owned()
                } else {
                    sources.join("\n             ")
                };
                format!(
                    "{}   {} runs   Last used {} UTC\n{}\nDeclared in: {declared}",
                    row[0], row[2], row[3], row[1]
                )
            }
            Self::History { .. } => {
                let mut s = format!(
                    "{} UTC   UID {}   PID {}   Parent {} ({})\n{}",
                    row[0], row[1], row[2], row[4], row[3], row[5]
                );
                if row[6] != "-" {
                    s.push_str(&format!("\nScript: {}", row[6]));
                }
                s
            }
            Self::Unused => format!("{}   No matching launches\n{}", row[0], row[1]),
            Self::Status => format!(
                "Started {} UTC   Last write {} UTC\nRing full: {}   Path errors: {}   Queue full: {}",
                row[0], row[1], row[2], row[3], row[4]
            ),
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn store_name(path: &str) -> &str {
    path.strip_prefix("/nix/store/")
        .and_then(|p| p.split_once('-'))
        .map_or(path, |(_, name)| name)
}

fn declaration(path: &str) -> &str {
    store_name(path).strip_prefix("source/").unwrap_or(path)
}

fn shorten(value: &str, width: usize) -> String {
    if value.width() <= width {
        return value.to_owned();
    }
    if width < 3 {
        return value.unicode_truncate(width).0.to_owned();
    }
    let path = value.strip_prefix("/nix/store/");
    if let Some(p) = path
        && p.width() <= width
    {
        return p.to_owned();
    }
    let head = path.map_or((width - 2) / 2, |_| 8.min(width / 3));
    let (prefix, used) = path.unwrap_or(value).unicode_truncate(head);
    let (suffix, _) = value.unicode_truncate_start(width - used - 2);
    format!("{prefix}..{suffix}")
}

#[derive(Clone, Copy)]
enum Kind {
    Primary,
    Text,
    Time,
    Number,
    Loss,
}

pub struct Table {
    pub header: Line<'static>,
    pub width: usize,
    pub lines: Vec<Line<'static>>,
}

// Use the same display cells in scrollback and the interactive list. Raw
// query results remain available for search, details and TSV exports.
pub fn render(view: View, rows: &[&Row], width: usize) -> Table {
    use Kind::*;
    let compact = width < 76;
    let mut columns = match view {
        View::Stats { .. } => vec![
            ("Package", Primary),
            ("Launches", Number),
            ("Last used (UTC)", Time),
            ("Executable", Text),
        ],
        View::History { .. } => vec![
            ("Time (UTC)", Time),
            ("Program", Primary),
            ("Parent", Text),
            ("UID", Number),
            ("PID", Number),
            ("PPID", Number),
            ("Store output", Text),
        ],
        View::Unused => vec![("Package", Primary), ("Declared in", Text)],
        View::Status if width < 52 => vec![
            ("Ring", Loss),
            ("Paths", Loss),
            ("Queue", Loss),
            ("Last write UTC", Time),
        ],
        View::Status if compact => vec![
            ("Started UTC", Time),
            ("Write UTC", Time),
            ("Ring", Loss),
            ("Paths", Loss),
            ("Queue", Loss),
        ],
        View::Status => vec![
            ("Started (UTC)", Time),
            ("Last write (UTC)", Time),
            ("Ring full", Loss),
            ("Path errors", Loss),
            ("Queue full", Loss),
        ],
    };
    let cells: Vec<Vec<&str>> = rows
        .iter()
        .map(|r| match view {
            View::Stats { .. } => vec![r[0].as_str(), &r[2], &r[3], &r[1]],
            View::History { .. } => {
                let path = if r[6] == "-" { &r[5] } else { &r[6] };
                let output = store_name(path).split('/').next().unwrap_or_default();
                let time = if compact {
                    r[0].get(11..).unwrap_or(&r[0])
                } else {
                    &r[0]
                };
                vec![time, basename(path), &r[4], &r[1], &r[2], &r[3], output]
            }
            View::Unused => vec![r[0].as_str(), declaration(&r[1])],
            View::Status if width < 52 => vec![r[2].as_str(), &r[3], &r[4], &r[1]],
            View::Status => {
                let stamp = |i: usize| {
                    if compact {
                        r[i].get(5..).unwrap_or(&r[i])
                    } else {
                        &r[i]
                    }
                };
                vec![stamp(0), stamp(1), &r[2], &r[3], &r[4]]
            }
        })
        .collect();

    let mut widths: Vec<usize> = columns
        .iter()
        .enumerate()
        .map(|(i, (label, _))| {
            cells
                .iter()
                .map(|r| r[i].width())
                .max()
                .unwrap_or(0)
                .max(label.len())
        })
        .collect();
    // Shrink free text first; only drop trailing columns if necessary.
    let gap = if compact || (matches!(view, View::History { .. }) && width < 86) {
        1
    } else {
        2
    };
    while widths.len() > 1 {
        let used = widths.iter().sum::<usize>() + gap * (widths.len() - 1);
        if used <= width {
            break;
        }
        let widest = widths
            .iter()
            .enumerate()
            .filter(|&(i, w)| matches!(columns[i].1, Primary | Text) && *w > 12)
            .max_by_key(|&(_, w)| *w);
        if let Some((i, &w)) = widest {
            widths[i] = 12.max(w.saturating_sub(used - width));
        } else {
            widths.pop();
            columns.pop();
        }
    }
    widths[0] = widths[0].min(width);
    let line = |values: &[&str], header: bool| {
        let mut spans = Vec::new();
        for (i, &(_, kind)) in columns.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" ".repeat(gap)));
            }
            let width = widths[i];
            let mut value = shorten(values[i], width);
            let padding = " ".repeat(width.saturating_sub(value.width()));
            let style = if header {
                Style::new().bold()
            } else {
                match kind {
                    Primary => Style::new().cyan().bold(),
                    Number if matches!(view, View::Stats { .. }) => Style::new().green().bold(),
                    Loss if value != "0" => Style::new().red().bold(),
                    Loss => Style::new().green(),
                    _ => Style::default(),
                }
            };
            if matches!(kind, Number | Loss) {
                value.insert_str(0, &padding);
            } else if i + 1 < columns.len() {
                value.push_str(&padding);
            }
            spans.push(Span::styled(value, style));
        }
        Line::from(spans)
    };
    Table {
        header: line(&columns.iter().map(|c| c.0).collect::<Vec<_>>(), true),
        width: widths.iter().sum::<usize>() + gap * (widths.len() - 1),
        lines: cells.iter().map(|r| line(r, false)).collect(),
    }
}

pub fn print(view: View, rows: &[Row]) -> Result<()> {
    let width = terminal::size().map_or(80, |size| size.0 as usize);
    let table = render(view, &rows.iter().collect::<Vec<_>>(), width);
    let color = env::var_os("NO_COLOR").is_none() && env::var("TERM").as_deref() != Ok("dumb");
    let mut out = io::stdout().lock();
    if rows.is_empty() {
        writeln!(out, "{}: no matching records.", view.title())?;
        return Ok(());
    }
    let rule = Line::from(HORIZONTAL.repeat(table.width)).dark_gray();
    for line in [table.header, rule].into_iter().chain(table.lines) {
        for span in line.spans {
            if color {
                let style: ContentStyle = line.style.patch(span.style).into_crossterm();
                write!(out, "{}", style.apply(span.content))?;
            } else {
                write!(out, "{}", span.content)?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}
