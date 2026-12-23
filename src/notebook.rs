//! Jupyter notebooks (`.ipynb`, nbformat 4): read, change, write back.
//!
//! The file is kept as the JSON it was, and only the cells are rebuilt on
//! save; whatever the IDE does not know (notebook and cell metadata, cell
//! attachments, widget state) goes back unchanged. The output is written as
//! Jupyter writes it — keys sorted, one space of indent, text as lists of
//! lines — so a notebook opened and saved without changes stays the same
//! byte for byte and git shows only real changes.

use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Code,
    Markdown,
    Raw,
}

/// One output of a code cell.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Stream {
        stderr: bool,
        text: String,
    },
    /// `display_data`, or `execute_result` with its count. `data` is the
    /// MIME bundle as Jupyter keeps it (base64 for pictures).
    Display {
        data: Map<String, Value>,
        metadata: Value,
        result: Option<Option<u64>>,
    },
    Error {
        name: String,
        value: String,
        traceback: Vec<String>,
    },
}

impl Output {
    /// The plain text of a display, if it has one.
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Display { data, .. } => data.get("text/plain").map(joined),
            _ => None,
        }
    }

    /// The PNG picture of a display, base64 as stored.
    pub fn png(&self) -> Option<String> {
        match self {
            Self::Display { data, .. } => data.get("image/png").map(joined),
            _ => None,
        }
    }

    /// The size a picture asks to be shown at (`retina` plots are twice as
    /// big in pixels).
    pub fn png_size(&self) -> Option<(f32, f32)> {
        let Self::Display { metadata, .. } = self else {
            return None;
        };
        let size = &metadata["image/png"];
        Some((
            size["width"].as_f64()? as f32,
            size["height"].as_f64()? as f32,
        ))
    }
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub kind: CellKind,
    pub source: String,
    pub outputs: Vec<Output>,
    pub count: Option<u64>,
    /// The cell as read, for what the IDE does not change (id, metadata,
    /// attachments). Empty for a new cell.
    raw: Map<String, Value>,
}

impl Cell {
    pub fn new(kind: CellKind) -> Self {
        let mut raw = Map::new();
        raw.insert("id".into(), Value::String(new_id()));
        raw.insert("metadata".into(), json!({}));
        Self {
            kind,
            source: String::new(),
            outputs: Vec::new(),
            count: None,
            raw,
        }
    }

    fn read(value: &Value) -> Self {
        let raw = value.as_object().cloned().unwrap_or_default();
        let kind = match value["cell_type"].as_str() {
            Some("markdown") => CellKind::Markdown,
            Some("raw") => CellKind::Raw,
            _ => CellKind::Code,
        };
        let outputs = value["outputs"]
            .as_array()
            .map(|outputs| outputs.iter().filter_map(read_output).collect())
            .unwrap_or_default();
        Self {
            kind,
            source: joined(&value["source"]),
            outputs,
            count: value["execution_count"].as_u64(),
            raw,
        }
    }

    fn write(&self) -> Value {
        let mut cell = self.raw.clone();
        cell.insert(
            "cell_type".into(),
            Value::String(
                match self.kind {
                    CellKind::Code => "code",
                    CellKind::Markdown => "markdown",
                    CellKind::Raw => "raw",
                }
                .into(),
            ),
        );
        cell.entry("metadata").or_insert_with(|| json!({}));
        cell.insert("source".into(), lines(&self.source));
        if self.kind == CellKind::Code {
            cell.insert(
                "execution_count".into(),
                self.count.map_or(Value::Null, Value::from),
            );
            cell.insert(
                "outputs".into(),
                Value::Array(self.outputs.iter().map(write_output).collect()),
            );
        } else {
            cell.remove("execution_count");
            cell.remove("outputs");
        }
        Value::Object(cell)
    }
}

pub struct Notebook {
    pub cells: Vec<Cell>,
    /// The file as read, without its cells.
    doc: Map<String, Value>,
}

impl Notebook {
    /// An empty notebook with one code cell and a Python 3 kernel.
    pub fn empty() -> Self {
        let doc = json!({
            "metadata": {
                "kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"},
                "language_info": {"name": "python"}
            },
            "nbformat": 4,
            "nbformat_minor": 5
        });
        Self {
            cells: vec![Cell::new(CellKind::Code)],
            doc: doc.as_object().cloned().unwrap_or_default(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::empty());
        }
        let value: Value =
            serde_json::from_str(text).map_err(|err| format!("Это не JSON ноутбука: {err}"))?;
        let mut doc = value
            .as_object()
            .cloned()
            .ok_or("В файле нет объекта ноутбука.")?;
        let major = doc.get("nbformat").and_then(Value::as_u64).unwrap_or(0);
        if major != 4 {
            return Err(format!(
                "Формат ноутбука {major} не поддерживается (нужен nbformat 4). \
                 Откройте и сохраните его в Jupyter, чтобы обновить."
            ));
        }
        let cells = doc
            .remove("cells")
            .and_then(|cells| cells.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(Cell::read)
            .collect();
        Ok(Self { cells, doc })
    }

    /// The text to write: as Jupyter writes it.
    pub fn to_text(&self) -> String {
        let mut doc = self.doc.clone();
        doc.insert(
            "cells".into(),
            Value::Array(self.cells.iter().map(Cell::write).collect()),
        );
        // nbformat 4.5 wants an id in every cell.
        let minor = doc
            .get("nbformat_minor")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if minor >= 5 {
            if let Some(Value::Array(cells)) = doc.get_mut("cells") {
                for cell in cells {
                    if let Some(cell) = cell.as_object_mut() {
                        cell.entry("id").or_insert_with(|| Value::String(new_id()));
                    }
                }
            }
        }
        let value = sorted(&Value::Object(doc));
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
        serde::Serialize::serialize(&value, &mut serializer).expect("JSON of a notebook");
        let mut text = String::from_utf8(out).expect("serde_json writes UTF-8");
        text.push('\n');
        text
    }
}

fn read_output(value: &Value) -> Option<Output> {
    Some(match value["output_type"].as_str()? {
        "stream" => Output::Stream {
            stderr: value["name"] == "stderr",
            text: joined(&value["text"]),
        },
        kind @ ("display_data" | "execute_result" | "update_display_data") => Output::Display {
            data: value["data"].as_object().cloned().unwrap_or_default(),
            metadata: value.get("metadata").cloned().unwrap_or_else(|| json!({})),
            result: (kind == "execute_result").then(|| value["execution_count"].as_u64()),
        },
        "error" => Output::Error {
            name: value["ename"].as_str().unwrap_or_default().to_string(),
            value: value["evalue"].as_str().unwrap_or_default().to_string(),
            traceback: value["traceback"]
                .as_array()
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(|line| line.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        },
        _ => return None,
    })
}

fn write_output(output: &Output) -> Value {
    match output {
        Output::Stream { stderr, text } => json!({
            "name": if *stderr { "stderr" } else { "stdout" },
            "output_type": "stream",
            "text": lines(text),
        }),
        Output::Display {
            data,
            metadata,
            result,
        } => {
            // Text formats as lists of lines; pictures and JSON as they are.
            let data: Map<String, Value> = data
                .iter()
                .map(|(mime, value)| {
                    let text_like = mime.starts_with("text/") || mime == "image/svg+xml";
                    let value = match value {
                        Value::String(text) if text_like => lines(text),
                        Value::Array(_) if !text_like => Value::String(joined(value)),
                        other => other.clone(),
                    };
                    (mime.clone(), value)
                })
                .collect();
            match result {
                Some(count) => json!({
                    "data": data,
                    "execution_count": count,
                    "metadata": metadata,
                    "output_type": "execute_result",
                }),
                None => json!({
                    "data": data,
                    "metadata": metadata,
                    "output_type": "display_data",
                }),
            }
        }
        Output::Error {
            name,
            value,
            traceback,
        } => json!({
            "ename": name,
            "evalue": value,
            "output_type": "error",
            "traceback": traceback,
        }),
    }
}

/// A multiline string as Jupyter keeps it: a list of lines, each with its `\n`.
fn lines(text: &str) -> Value {
    Value::Array(
        text.split_inclusive('\n')
            .map(|line| Value::String(line.to_string()))
            .collect(),
    )
}

/// A string or a list of strings, as one string.
fn joined(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// Objects with their keys in order, all the way down (Jupyter's `sort_keys`).
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), sorted(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// An 8-character cell id, as Jupyter makes them.
fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    // splitmix64: well-mixed bits from a counter and the clock.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    format!("{:08x}", x as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Jupyter 7 writes it.
    const SAVED: &str = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "id": "a1b2c3d4",
   "metadata": {},
   "source": [
    "# Заголовок\n",
    "текст"
   ]
  },
  {
   "cell_type": "code",
   "execution_count": 2,
   "id": "e5f6a7b8",
   "metadata": {
    "tags": [
     "keep"
    ]
   },
   "outputs": [
    {
     "name": "stdout",
     "output_type": "stream",
     "text": [
      "привет\n"
     ]
    },
    {
     "data": {
      "text/plain": [
       "42"
      ]
     },
     "execution_count": 2,
     "metadata": {},
     "output_type": "execute_result"
    },
    {
     "data": {
      "image/png": "iVBORw0KGgo=",
      "text/plain": [
       "<Figure size 640x480 with 1 Axes>"
      ]
     },
     "metadata": {
      "image/png": {
       "height": 290,
       "width": 489
      }
     },
     "output_type": "display_data"
    },
    {
     "ename": "ZeroDivisionError",
     "evalue": "division by zero",
     "output_type": "error",
     "traceback": [
      "\u001b[31mZeroDivisionError\u001b[39m"
     ]
    }
   ],
   "source": [
    "print('привет')\n",
    "6 * 7"
   ]
  }
 ],
 "metadata": {
  "kernelspec": {
   "display_name": "Python 3",
   "language": "python",
   "name": "python3"
  },
  "language_info": {
   "name": "python",
   "version": "3.12.4"
  }
 },
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

    #[test]
    fn an_unchanged_notebook_is_written_back_byte_for_byte() {
        let notebook = Notebook::parse(SAVED).unwrap();
        assert_eq!(notebook.cells.len(), 2);
        let code = &notebook.cells[1];
        assert_eq!(code.kind, CellKind::Code);
        assert_eq!(code.source, "print('привет')\n6 * 7");
        assert_eq!(code.count, Some(2));
        assert_eq!(code.outputs.len(), 4);
        assert_eq!(code.outputs[1].text().as_deref(), Some("42"));
        assert_eq!(code.outputs[2].png().as_deref(), Some("iVBORw0KGgo="));
        assert_eq!(code.outputs[2].png_size(), Some((489.0, 290.0)));
        assert_eq!(notebook.to_text(), SAVED);
    }

    #[test]
    fn changes_keep_what_the_ide_does_not_know() {
        let mut notebook = Notebook::parse(SAVED).unwrap();
        notebook.cells[1].source = "x = 1\n".into();
        notebook.cells[1].outputs.clear();
        notebook.cells[1].count = None;
        notebook.cells.push(Cell::new(CellKind::Markdown));
        let text = notebook.to_text();
        let back: Value = serde_json::from_str(&text).unwrap();
        let cells = back["cells"].as_array().unwrap();
        assert_eq!(cells[1]["metadata"]["tags"][0], "keep", "metadata kept");
        assert_eq!(cells[1]["id"], "e5f6a7b8");
        assert_eq!(cells[1]["execution_count"], Value::Null);
        assert_eq!(cells[1]["source"], json!(["x = 1\n"]));
        assert_eq!(cells[2]["cell_type"], "markdown");
        assert_eq!(cells[2]["id"].as_str().unwrap().len(), 8);
        assert!(cells[2].get("outputs").is_none(), "markdown has no outputs");
        assert_eq!(back["metadata"]["language_info"]["version"], "3.12.4");
    }

    #[test]
    fn old_formats_and_broken_files_are_refused_and_empty_files_are_new() {
        assert!(Notebook::parse(r#"{"nbformat": 3, "worksheets": []}"#).is_err());
        assert!(Notebook::parse("not json").is_err());
        let empty = Notebook::parse("").unwrap();
        assert_eq!(empty.cells.len(), 1);
        assert!(empty.to_text().contains("\"nbformat_minor\": 5"));
    }

    /// A notebook written by Jupyter's own `nbformat` (`RUST_IDE_TEST_NOTEBOOK`
    /// names it): read and written back unchanged, and a changed copy goes
    /// to `<file>.out.ipynb` for `nbformat.validate`.
    #[test]
    fn a_real_jupyter_notebook_round_trips() {
        let Some(path) = std::env::var_os("RUST_IDE_TEST_NOTEBOOK") else {
            return;
        };
        let text = std::fs::read_to_string(&path).unwrap();
        let mut notebook = Notebook::parse(&text).unwrap();
        assert_eq!(notebook.to_text(), text);
        notebook.cells.push(Cell::new(CellKind::Code));
        notebook.cells[1].outputs.push(Output::Stream {
            stderr: true,
            text: "warn\nдва\n".into(),
        });
        let out = std::path::PathBuf::from(&path).with_extension("out.ipynb");
        std::fs::write(out, notebook.to_text()).unwrap();
    }

    #[test]
    fn source_lines_split_as_jupyter_does() {
        assert_eq!(lines("a\nb\n"), json!(["a\n", "b\n"]));
        assert_eq!(lines("a\nb"), json!(["a\n", "b"]));
        assert_eq!(lines(""), json!([]));
        assert_eq!(joined(&json!(["a\n", "b"])), "a\nb");
        assert_ne!(new_id(), new_id());
    }
}
