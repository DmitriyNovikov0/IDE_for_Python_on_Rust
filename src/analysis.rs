//! Background coloring and syntax checks.
//!
//! Two worker threads: one colors, one checks. Coloring is fast and runs
//! after every edit; checking runs plugins that may be slow, so it gets its
//! own thread and never delays colors. The window sends a [`Job`] and picks up a
//! [`Done`] on a later frame; nothing here blocks typing.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use crate::highlight::{Highlighter, Issue, QueryHighlighter, Span};
use crate::languages::{FileLanguage, Package};
use crate::plugin::PluginHost;
use crate::Waker;

/// One request: this text, at this buffer generation, for this file.
pub struct Job {
    pub path: PathBuf,
    pub generation: u64,
    pub language: FileLanguage,
    pub text: String,
}

/// What a worker found. `generation` says which edit it belongs to.
pub struct Done {
    pub path: PathBuf,
    pub generation: u64,
    pub outcome: Outcome,
}

pub enum Outcome {
    /// Spans sorted by start, plus a note when no highlighter could run.
    Colors(Vec<Span>, Option<String>),
    Check(Vec<Issue>),
}

/// Package highlighters, used when no plugin colors the file.
/// `Err` keeps the load error to show as the tab's note.
#[derive(Default)]
pub struct Builtin {
    /// Package highlighters by package id, built on first use.
    pub packages: HashMap<String, Result<QueryHighlighter, String>>,
}

impl Builtin {
    pub fn new() -> Self {
        Self::default()
    }
}

pub struct Analyzer {
    colors: Sender<Job>,
    checks: Sender<Job>,
    done: Receiver<Done>,
}

impl Analyzer {
    /// Starts both workers. `wake` repaints the window when a result is ready.
    ///
    /// The highlighters move into the coloring thread; the plugin host is
    /// shared, because the window also asks it for comment tokens.
    pub fn start(plugins: Arc<PluginHost>, mut builtin: Builtin, wake: Waker) -> Self {
        let (done_tx, done) = mpsc::channel();

        let color_plugins = Arc::clone(&plugins);
        let colors = spawn_worker("highlight", done_tx.clone(), wake.clone(), move |job| {
            let (spans, note) = match color_plugins.highlight(&job.text, &job.path) {
                Some(spans) => (spans, None),
                None => match builtin_highlight(&job.language, &job.text, &mut builtin) {
                    Ok(spans) => (spans, None),
                    Err(err) => (Vec::new(), Some(err)),
                },
            };
            Outcome::Colors(spans, note)
        });

        let checks = spawn_worker("syntax-check", done_tx, wake, move |job| {
            Outcome::Check(plugins.check_syntax(&job.text, &job.path))
        });

        Self {
            colors,
            checks,
            done,
        }
    }

    pub fn color(&self, job: Job) {
        let _ = self.colors.send(job);
    }

    pub fn check(&self, job: Job) {
        let _ = self.checks.send(job);
    }

    /// Results that arrived since the last frame.
    pub fn poll(&self) -> impl Iterator<Item = Done> + '_ {
        self.done.try_iter()
    }
}

/// A thread that runs `work` on each job, newest first per file.
///
/// Jobs that pile up while one runs are collapsed: only the latest job for
/// each path is kept, so fast typing costs one run, not one per keystroke.
fn spawn_worker(
    name: &str,
    done: Sender<Done>,
    wake: Waker,
    mut work: impl FnMut(&Job) -> Outcome + Send + 'static,
) -> Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let mut queue: VecDeque<Job> = VecDeque::new();
            loop {
                if queue.is_empty() {
                    match rx.recv() {
                        Ok(job) => queue.push_back(job),
                        Err(_) => return,
                    }
                }
                for job in rx.try_iter() {
                    queue.retain(|queued| queued.path != job.path);
                    queue.push_back(job);
                }
                let Some(job) = queue.pop_front() else {
                    continue;
                };
                let outcome = work(&job);
                let result = Done {
                    path: job.path,
                    generation: job.generation,
                    outcome,
                };
                if done.send(result).is_err() {
                    return;
                }
                wake();
            }
        })
        .expect("spawn analysis thread");
    tx
}

fn builtin_highlight(
    language: &FileLanguage,
    text: &str,
    builtin: &mut Builtin,
) -> Result<Vec<Span>, String> {
    let FileLanguage::Package(package) = language else {
        return Ok(Vec::new());
    };
    let (mut spans, injections) = match package_engine(&mut builtin.packages, package) {
        Ok(engine) => engine
            .highlight_injections(text)
            .map_err(|err| err.to_string())?,
        Err(err) => return Err(err.clone()),
    };
    if injections.is_empty() {
        return Ok(spans);
    }
    for injection in injections {
        let Some(inner) = embedded(
            &injection.language,
            &text[injection.start..injection.end],
            builtin,
        ) else {
            continue;
        };
        spans.retain(|span| span.end <= injection.start || span.start >= injection.end);
        spans.extend(inner.into_iter().map(|mut span| {
            span.start += injection.start;
            span.end += injection.start;
            span
        }));
    }
    spans.sort_by_key(|span| span.start);
    Ok(spans)
}

/// The highlighter of a package, built on first use.
fn package_engine<'a>(
    engines: &'a mut HashMap<String, Result<QueryHighlighter, String>>,
    package: &Package,
) -> &'a mut Result<QueryHighlighter, String> {
    engines
        .entry(package.id.clone())
        .or_insert_with(|| match &package.language {
            Some(grammar) => {
                let mut engine = QueryHighlighter::new(grammar, &package.highlights)
                    .map_err(|err| format!("{}: {err}", package.name))?;
                // A broken injections.scm costs only the embedded colors.
                if let Err(err) = engine.set_injections(&package.injections) {
                    eprintln!("{}: {err}", package.name);
                }
                Ok(engine)
            }
            None => Err(package
                .grammar_error
                .clone()
                .unwrap_or_else(|| "грамматика не загружена".into())),
        })
}

/// Colors a piece in another language: `language` is a package id or one
/// of its extensions (`js`, `py`). `None` when no package knows it.
fn embedded(language: &str, code: &str, builtin: &mut Builtin) -> Option<Vec<Span>> {
    let registry = crate::languages::registry();
    let package = registry.by_id(language).or_else(|| {
        registry
            .all()
            .iter()
            .find(|package| package.extensions().iter().any(|ext| ext == language))
            .cloned()
    })?;
    match package_engine(&mut builtin.packages, &package) {
        // One level only: the injected code is colored without injections.
        Ok(engine) => engine.highlight(code).ok(),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Analyzer, Builtin, Job, Outcome};
    use crate::languages::FileLanguage;
    use crate::plugin::PluginHost;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn colors_arrive_from_the_worker() {
        let builtin = Builtin::new();
        let analyzer = Analyzer::start(Arc::new(PluginHost::default()), builtin, Arc::new(|| {}));
        for generation in 0..5 {
            analyzer.color(Job {
                path: PathBuf::from("a.txt"),
                generation,
                language: FileLanguage::PLAIN,
                text: "note\na = 1\n".to_string(),
            });
        }
        let start = Instant::now();
        let mut latest = None;
        while start.elapsed() < Duration::from_secs(5) && latest != Some(4) {
            for done in analyzer.poll() {
                let Outcome::Colors(spans, note) = done.outcome else {
                    panic!("check result from the color worker");
                };
                assert!(note.is_none(), "{note:?}");
                assert!(spans.is_empty(), "plain text has no colors");
                latest = Some(done.generation);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(latest, Some(4), "the newest generation must be colored");
    }

    /// Needs the html, javascript, css and markdown packages in `languages/`.
    #[test]
    fn script_and_style_in_html_get_their_own_packages() {
        use crate::highlight::Kind;
        use crate::languages::registry;
        let (Some(html), Some(markdown)) = (registry().by_id("html"), registry().by_id("markdown"))
        else {
            return;
        };
        let mut builtin = Builtin::new();
        let source = "<style>.a { color: red; }</style>\n<script>const n = 1;</script>\n\
                      <script type=\"text/template\"><b>x</b></script>";
        let spans =
            super::builtin_highlight(&FileLanguage::Package(html), source, &mut builtin).unwrap();
        let got: Vec<(&str, Kind)> = spans
            .iter()
            .map(|span| (&source[span.start..span.end], span.kind))
            .collect();
        assert!(got.contains(&("const", Kind::Keyword)), "{got:?}");
        assert!(got.contains(&("1", Kind::Number)), "{got:?}");
        assert!(got.iter().any(|(text, _)| *text == "color"), "{got:?}");
        assert!(
            !got.iter()
                .any(|(text, _)| *text == "<b>x</b>" || *text == "b"),
            "{got:?}"
        );
        assert!(spans.windows(2).all(|pair| pair[0].start <= pair[1].start));

        let source = "# T\n\n```js\nlet x = 'a';\n```\n";
        let spans =
            super::builtin_highlight(&FileLanguage::Package(markdown), source, &mut builtin)
                .unwrap();
        let got: Vec<&str> = spans
            .iter()
            .map(|span| &source[span.start..span.end])
            .collect();
        assert!(got.contains(&"let") && got.contains(&"'a'"), "{got:?}");
    }
}
