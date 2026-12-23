//! HTML tables of notebook outputs (pandas' `DataFrame._repr_html_`) read
//! into rows of cells, so the notebook draws them as a real table.
//!
//! Only the table is read: rows, header and data cells, `colspan` and
//! `rowspan` (pandas' MultiIndex), and the shape line pandas writes after
//! it («100 rows × 1 columns»). Tags inside a cell are dropped, entities are
//! decoded. Anything that is not a table gives `None` and the text is shown.

/// One cell; `header` for `<th>` (column names and the index).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub header: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlTable {
    /// Rows of `<thead>`.
    pub head: Vec<Vec<Cell>>,
    /// Rows of `<tbody>` (or the table's rows when it has no sections).
    pub body: Vec<Vec<Cell>>,
    /// «100 rows × 1 columns», when pandas cut the table.
    pub caption: Option<String>,
}

impl HtmlTable {
    /// The widest row: every row is drawn this wide.
    pub fn width(&self) -> usize {
        self.head
            .iter()
            .chain(&self.body)
            .map(Vec::len)
            .max()
            .unwrap_or(0)
    }
}

/// The first `<table>` of `html`.
pub fn parse(html: &str) -> Option<HtmlTable> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<table")?;
    let end = lower[start..].find("</table>")? + start;
    let inner = &html[start..end];
    let mut table = HtmlTable::default();
    // Cells a rowspan carries into the rows below: column → (rows left, cell).
    let mut carried: Vec<Option<(usize, Cell)>> = Vec::new();
    let mut in_head = false;
    let mut row: Option<Vec<Cell>> = None;
    let mut at = 0;
    while let Some(open) = inner[at..].find('<') {
        let open = at + open;
        let close = inner[open..].find('>')? + open;
        let tag = &inner[open + 1..close];
        let name = tag
            .trim_start_matches('/')
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let closing = tag.starts_with('/');
        at = close + 1;
        match (name.as_str(), closing) {
            ("thead", false) => in_head = true,
            ("thead", true) | ("tbody", false) => in_head = false,
            ("tr", false) => row = Some(Vec::new()),
            ("tr", true) => {
                if let Some(mut cells) = row.take() {
                    fill_carried(&mut cells, &mut carried, usize::MAX);
                    if in_head {
                        table.head.push(cells);
                    } else {
                        table.body.push(cells);
                    }
                }
            }
            ("th" | "td", false) => {
                let lower_rest = inner[at..].to_ascii_lowercase();
                let end_tag = format!("</{name}>");
                let cell_end = lower_rest
                    .find(&end_tag)
                    .map(|end| at + end)
                    .unwrap_or(inner.len());
                let text = decode(&strip_tags(&inner[at..cell_end]));
                let cell = Cell {
                    text: text.trim().to_string(),
                    header: name == "th",
                };
                let colspan = attribute(tag, "colspan").unwrap_or(1).clamp(1, 1000);
                let rowspan = attribute(tag, "rowspan").unwrap_or(1).clamp(1, 100_000);
                let cells = row.get_or_insert_with(Vec::new);
                // Cells carried down from above go first, in their columns.
                fill_carried(cells, &mut carried, cells.len());
                for span in 0..colspan {
                    let column = cells.len();
                    let shown = if span == 0 {
                        cell.clone()
                    } else {
                        Cell {
                            text: String::new(),
                            header: cell.header,
                        }
                    };
                    if rowspan > 1 {
                        if carried.len() <= column {
                            carried.resize(column + 1, None);
                        }
                        // Below, the cell shows empty: the name is said once.
                        carried[column] = Some((
                            rowspan - 1,
                            Cell {
                                text: String::new(),
                                header: cell.header,
                            },
                        ));
                    }
                    cells.push(shown);
                    fill_carried(cells, &mut carried, cells.len());
                }
                at = cell_end;
            }
            _ => {}
        }
    }
    // pandas: «<p>100 rows × 1 columns</p>» after the table.
    let after = &html[end..];
    table.caption = after
        .to_ascii_lowercase()
        .find("<p>")
        .and_then(|p| {
            let rest = &after[p + 3..];
            let stop = rest.to_ascii_lowercase().find("</p>")?;
            Some(decode(&strip_tags(&rest[..stop])).trim().to_string())
        })
        .filter(|caption| !caption.is_empty());
    (!table.head.is_empty() || !table.body.is_empty()).then_some(table)
}

/// Puts carried cells into `cells` while its next column is one of theirs;
/// `upto` stops at that column (`usize::MAX`: to the end of the row).
fn fill_carried(cells: &mut Vec<Cell>, carried: &mut [Option<(usize, Cell)>], upto: usize) {
    loop {
        let column = cells.len();
        if column > upto || column >= carried.len() {
            return;
        }
        let Some((left, cell)) = carried[column].clone() else {
            return;
        };
        cells.push(cell);
        carried[column] = (left > 1).then(|| (left - 1, carried[column].clone().unwrap().1));
    }
}

/// `colspan="2"` of a tag.
fn attribute(tag: &str, name: &str) -> Option<usize> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!("{name}="))? + name.len() + 1;
    let value: String = tag[at..]
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    value.parse().ok()
}

fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for ch in text.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out
}

/// `&lt;` `&amp;` `&#39;` `&#x27;` `&nbsp;` …
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let ch = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(ch) => {
                out.push(ch);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(rows: &[Vec<Cell>]) -> Vec<Vec<&str>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_pandas_frame_becomes_rows() {
        let html = r#"<div><style scoped>.dataframe thead th { text-align: right; }</style>
<table border="1" class="dataframe">
  <thead><tr style="text-align: right;"><th></th><th>a</th><th>b</th></tr></thead>
  <tbody>
    <tr><th>0</th><td>1</td><td>x&lt;y</td></tr>
    <tr><th>1</th><td>2</td><td>&amp;z &#39;q&#x27;</td></tr>
  </tbody>
</table>
<p>2 rows × 2 columns</p></div>"#;
        let table = parse(html).unwrap();
        assert_eq!(texts(&table.head), [["", "a", "b"]]);
        assert_eq!(
            texts(&table.body),
            [["0", "1", "x<y"], ["1", "2", "&z 'q'"]]
        );
        assert!(table.body[0][0].header && !table.body[0][1].header);
        assert_eq!(table.caption.as_deref(), Some("2 rows × 2 columns"));
        assert_eq!(table.width(), 3);
    }

    #[test]
    fn multiindex_spans_keep_the_columns_in_place() {
        let html = r#"<table class="dataframe"><thead>
<tr><th></th><th></th><th colspan="2" halign="left">x</th></tr>
<tr><th></th><th></th><th>p</th><th>q</th></tr></thead><tbody>
<tr><th rowspan="2" valign="top">A</th><th>1</th><td>0</td><td>1</td></tr>
<tr><th>2</th><td>2</td><td>3</td></tr>
<tr><th rowspan="2" valign="top">B</th><th>1</th><td>4</td><td>5</td></tr>
<tr><th>2</th><td>6</td><td>7</td></tr>
</tbody></table>"#;
        let table = parse(html).unwrap();
        assert_eq!(texts(&table.head), [["", "", "x", ""], ["", "", "p", "q"]]);
        assert_eq!(
            texts(&table.body),
            [
                ["A", "1", "0", "1"],
                ["", "2", "2", "3"],
                ["B", "1", "4", "5"],
                ["", "2", "6", "7"]
            ]
        );
        assert_eq!(table.caption, None);
    }

    #[test]
    fn not_a_table_is_none() {
        assert_eq!(parse("<b>bold</b>"), None);
        assert_eq!(parse("<table></table>"), None);
        assert_eq!(decode("a &unknown; & b"), "a &unknown; & b");
    }
}
