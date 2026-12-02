use std::io;

use console::{Alignment, Style, Term, measure_text_width, pad_str, truncate_str};
use indexmap::IndexMap;

use crate::logger::one_line;

const LOGO: &str = r"   ____  _____ ______   __
  / __ \/ ___// ____/  / /   ____  ____ _____ ____  _____
 / / / /\__ \/ /      / /   / __ \/ __ `/ __ `/ _ \/ ___/
/ /_/ /___/ / /___   / /___/ /_/ / /_/ / /_/ /  __/ /
\____//____/\____/  /_____/\____/\__, /\__, /\___/_/
                                /____//____/";

pub fn banner() -> io::Result<()> {
    let term = Term::buffered_stdout();
    let width = LOGO
        .lines()
        .map(measure_text_width)
        .max()
        .unwrap_or(0)
        .min(usize::from(term.size().1.saturating_sub(5)));
    let rule = format!(" {}", "─".repeat(width + 2));
    let title = term.style().cyan().bold();
    let credit = term.style().yellow();
    term.write_line(&rule)?;
    for line in LOGO.lines() {
        term.write_line(&format!(
            "  {}",
            title.apply_to(truncate_str(line, width, ""))
        ))?;
    }
    term.write_line("")?;
    term.write_line(&rule)?;
    for line in [
        "Ideas by: m's software",
        concat!("Version: ", env!("CARGO_PKG_VERSION")),
        "Developed by: @misya_ai",
    ] {
        term.write_line(&format!(
            "  {}",
            credit.apply_to(truncate_str(line, width, ""))
        ))?;
    }
    term.write_line(&rule)?;
    term.flush()
}

fn row(cells: [&str; 3], widths: [usize; 3], styles: &[Style; 3]) -> String {
    let mut line = String::from("|");
    for ((cell, width), style) in cells.into_iter().zip(widths).zip(styles) {
        let clipped = truncate_str(cell, width, if width > 0 { "…" } else { "" });
        let text = pad_str(&clipped, width, Alignment::Left, None);
        line.push_str(&format!(" {} |", style.apply_to(text)));
    }
    line
}

fn render(
    latest: &IndexMap<String, String>,
    width: usize,
    height: usize,
    style: Style,
) -> Vec<String> {
    // The top, header, header separator and bottom use four lines.
    let capacity = height.saturating_sub(4);
    let overflow = latest.len() > capacity && capacity > 0;
    let count = latest
        .len()
        .min(capacity.saturating_sub(usize::from(overflow)));
    let number = count.to_string().len().max(3);
    let mut address_width = 7;
    let mut value_width = 6;
    let rows: Vec<_> = latest
        .iter()
        .take(count)
        .map(|(addr, value)| {
            let address = one_line(addr);
            address_width = address_width.max(measure_text_width(&address));
            value_width = value_width.max(measure_text_width(value));
            (address, value)
        })
        .collect();

    // Three padded cells and four vertical borders add ten columns.
    let budget = width.saturating_sub(10);
    let number = number.min(budget);
    let data_width = budget - number;
    address_width = address_width.min(data_width - value_width.min(data_width.div_ceil(2)));
    value_width = value_width.min(data_width - address_width);
    let widths = [number, address_width, value_width];
    let inner_width = widths.iter().sum::<usize>() + 8;
    let border = format!("+{}+", "-".repeat(inner_width));
    let heading = style.clone().white().bold();
    let colors = [
        style.clone().white(),
        style.clone().green(),
        style.magenta(),
    ];
    let mut lines = vec![
        border.clone(),
        row(
            ["No.", "Address", "Values"],
            widths,
            &[heading.clone(), heading.clone(), heading],
        ),
        format!("|{}|", widths.map(|w| "-".repeat(w + 2)).join("+")),
    ];
    for (index, (address, value)) in rows.iter().enumerate() {
        lines.push(row(
            [&(index + 1).to_string(), address, value],
            widths,
            &colors,
        ));
    }
    if overflow {
        let more = format!("… {} more", latest.len() - count);
        lines.push(format!(
            "|{}|",
            pad_str(&more, inner_width, Alignment::Center, Some("…"))
        ));
    }
    lines.push(border);
    lines.truncate(height);
    lines
}

#[derive(Default)]
pub struct Table {
    lines: usize,
    width: usize,
}

impl Table {
    pub fn draw(
        &mut self,
        term: &Term,
        latest: &IndexMap<String, String>,
        final_frame: bool,
    ) -> io::Result<()> {
        if latest.is_empty() {
            return Ok(());
        }
        let (height, width) = term.size();
        let available = if term.is_term() {
            usize::from(width.saturating_sub(1))
        } else {
            usize::MAX
        };
        let live_height = usize::from(height.saturating_sub(1));
        let frame = render(
            latest,
            available,
            if final_frame { usize::MAX } else { live_height },
            term.style(),
        );
        let frame_width = frame
            .first()
            .map_or(0, |line| measure_text_width(line).min(available));
        let mut paint_width = frame_width;
        if term.is_term() && self.lines > 0 && self.width <= available {
            let back = self.lines.min(live_height);
            if self.lines > frame.len() {
                term.clear_last_lines(back)?;
            } else {
                term.move_cursor_up(back)?;
                paint_width = paint_width.max(self.width);
            }
        }
        for line in &frame {
            term.write_line(&pad_str(line, paint_width, Alignment::Left, Some("")))?;
        }
        self.lines = frame.len();
        self.width = frame_width;
        term.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_original_ascii_list_and_updates_values_in_place() {
        let mut latest = IndexMap::from([
            ("/tracking/head".into(), "old".into()),
            ("/example".into(), "True".into()),
        ]);
        latest.insert("/tracking/head".into(), "(1, 2, 3)".into());
        assert_eq!(
            render(&latest, 80, 20, Style::new().force_styling(false)),
            [
                "+----------------------------------+",
                "| No. | Address        | Values    |",
                "|-----+----------------+-----------|",
                "| 1   | /tracking/head | (1, 2, 3) |",
                "| 2   | /example       | True      |",
                "+----------------------------------+",
            ]
        );
    }

    #[test]
    fn wide_characters_keep_column_borders_aligned_after_truncation() {
        let style = Style::new().force_styling(false);
        let line = row(
            ["1", "日本語日本語", "値"],
            [3, 4, 2],
            &[style.clone(), style.clone(), style],
        );
        assert_eq!(line, "| 1   | 日…  | 値 |");
    }
}
