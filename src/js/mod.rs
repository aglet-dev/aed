//! Runs a script that edits files.
//!
//! The script works on copies in memory. It has no access to anything but the
//! functions of `Session`, so what it can read and change is what was named on
//! the command line. The caller writes the result, if the script ends well.

mod toml;
mod yaml;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use rquickjs::context::EvalOptions;
use rquickjs::function::Func;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Object, Runtime};
use serde_json::Value;

use crate::document::{Charset, Document, MAX_BYTES, spliced};
use crate::guard::{Guard, Target, is_same_path};
use crate::json::{self, Kind, Lookup, Node};
use crate::nearest;
use crate::plan::{self, Source};
use crate::problem::{Code, Problem};
use crate::script::{Action, Edit, Op, Target as For};
use crate::store;

const PRELUDE: &str = include_str!("prelude.js");
const MAX_TIME: Duration = Duration::from_secs(10);
const MAX_MEMORY: usize = 512 * 1024 * 1024;
const MAX_STACK: usize = 1024 * 1024;
/// Files that a pattern may stand for.
const MAX_FILES: usize = 10_000;
/// Characters that a script can print.
const MAX_PRINTED: usize = 8_000;

/// A file that was named, or that a pattern stands for.
#[derive(Debug)]
pub struct Copy {
    pub target: Target,
    pub document: Option<Document>,
    /// `None` until the script gives it another one.
    pub text: Option<String>,
}

#[derive(Debug)]
struct Pattern {
    /// As on the command line.
    shown: String,
    /// The directory without links that all files have to be in.
    base: PathBuf,
}

#[derive(Debug)]
pub struct Session {
    guard: Guard,
    encoding: Option<Charset>,
    /// By the path as it is shown.
    files: BTreeMap<String, Copy>,
    /// In the order of the command line.
    names: Vec<String>,
    patterns: Vec<Pattern>,
    printed: String,
    is_cut: bool,
    /// The last problem that was thrown to the script.
    thrown: Option<Problem>,
    pub skipped: usize,
}

fn is_pattern(path: &Path) -> bool {
    path.to_string_lossy().contains(['*', '?', '[', '{'])
}

impl Session {
    pub fn new(
        guard: Guard,
        paths: &[PathBuf],
        encoding: Option<Charset>,
    ) -> Result<Self, Vec<Problem>> {
        let mut session = Self {
            guard,
            encoding,
            files: BTreeMap::new(),
            names: Vec::new(),
            patterns: Vec::new(),
            printed: String::new(),
            is_cut: false,
            thrown: None,
            skipped: 0,
        };
        let mut problems = Vec::new();
        for path in paths {
            let result = if path.is_dir() || (is_pattern(path) && !path.exists()) {
                session.expand(path)
            } else {
                session.add(path)
            };
            problems.extend(result.err());
        }
        if problems.is_empty() {
            Ok(session)
        } else {
            Err(problems)
        }
    }

    /// Adds a file that was named.
    fn add(&mut self, path: &Path) -> Result<(), Problem> {
        let target = self.guard.check(path)?;
        if self
            .files
            .values()
            .any(|copy| copy.target.real == target.real)
        {
            return Ok(());
        }
        let shown = target.shown.clone();
        self.load(target).map_err(|problem| problem.in_file(&shown))
    }

    fn load(&mut self, target: Target) -> Result<(), Problem> {
        let failed = |error: std::io::Error| Problem::new(Code::Io, error.to_string());
        let document = match store::open(&target.real, false) {
            Ok(mut file) => {
                let bytes = file.read(MAX_BYTES).map_err(failed)?;
                Some(Document::new(bytes, self.encoding)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(failed(error)),
        };
        let head = document.as_ref().map_or("", Document::text);
        self.guard.check_generated(&target, head)?;
        self.names.push(target.shown.clone());
        let copy = Copy {
            target,
            document,
            text: None,
        };
        self.files.insert(copy.target.shown.clone(), copy);
        Ok(())
    }

    /// Adds the files of a directory or pattern, without those that git ignores
    /// and those that aed does not touch.
    fn expand(&mut self, path: &Path) -> Result<(), Problem> {
        let shown = path.to_string_lossy().into_owned();
        let failed = |message: String| Problem::usage(message).in_file(&shown);
        let is_directory = path.is_dir();
        // The part before the first special character.
        let base: PathBuf = if is_directory {
            path.to_owned()
        } else {
            let parts = path.components();
            let parts = parts.take_while(|part| !is_pattern(Path::new(part.as_os_str())));
            parts.collect()
        };
        let start = if base.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            base
        };
        let inside = self.guard.check(&start.join("x")).map_err(|problem| {
            let message = problem.message;
            Problem::new(problem.code, message).in_file(&shown)
        })?;
        let base = inside.real.parent().map(Path::to_owned).unwrap_or_default();
        let mut walk = WalkBuilder::new(&start);
        walk.hidden(false)
            .follow_links(false)
            .sort_by_file_name(Ord::cmp);
        walk.filter_entry(|entry| !matches!(entry.file_name().to_str(), Some(".git" | ".jj")));
        if !is_directory {
            let mut pattern = OverrideBuilder::new(".");
            let glob = shown.strip_prefix("./").unwrap_or(&shown);
            pattern
                .add(&format!("/{glob}"))
                .map_err(|error| failed(error.to_string()))?;
            walk.overrides(pattern.build().map_err(|error| failed(error.to_string()))?);
        }
        let before = self.files.len();
        for entry in walk.build() {
            let entry = entry.map_err(|error| failed(error.to_string()))?;
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            let path = path.strip_prefix("./").unwrap_or(path);
            if self.files.len() == MAX_FILES {
                return Err(failed(format!("stands for more than {MAX_FILES} files")));
            }
            // Secrets, lock files, generated files, pictures and the like.
            if self.add(path).is_err() {
                self.skipped += 1;
            }
        }
        if self.files.len() == before && !is_directory {
            return Err(Problem::new(Code::Io, "stands for no file").in_file(&shown));
        }
        self.patterns.push(Pattern { shown, base });
        Ok(())
    }

    /// The name that a file is known by.
    fn name(&mut self, path: Option<String>) -> Result<String, Problem> {
        let Some(path) = path else {
            return match self.names.as_slice() {
                [only] => Ok(only.clone()),
                names => Err(Problem::usage(format!(
                    "file() needs a path, since there are {} files",
                    names.len()
                ))),
            };
        };
        let is_meant = |name: &&String| is_same_path(Path::new(name), Path::new(&path));
        if let Some(name) = self.names.iter().find(is_meant) {
            return Ok(name.clone());
        }
        let undeclared = || {
            let message = "is not among the files of the command line; add it there";
            Problem::new(Code::UndeclaredFile, message).in_file(&path)
        };
        if self.patterns.is_empty() {
            return Err(undeclared());
        }
        // A new file where a pattern allows it, or another name of a known one.
        let target = self.guard.check(Path::new(&path))?;
        if let Some(copy) = self
            .files
            .values()
            .find(|copy| copy.target.real == target.real)
        {
            return Ok(copy.target.shown.clone());
        }
        let is_inside = self.patterns.iter().any(|pattern| {
            target.real.starts_with(&pattern.base)
                && (Path::new(&pattern.shown).is_dir() || matches(&pattern.shown, &path))
        });
        if !is_inside {
            return Err(undeclared());
        }
        self.load(target)
            .map_err(|problem| problem.in_file(&path))?;
        Ok(path)
    }

    fn text(&self, name: &str) -> Result<String, Problem> {
        let copy = &self.files[name];
        match (&copy.text, &copy.document) {
            (Some(text), _) => Ok(text.clone()),
            (None, Some(document)) => Ok(document.text().to_owned()),
            (None, None) => Err(Problem::new(Code::Io, "no such file").in_file(name)),
        }
    }

    fn print(&mut self, text: &str) {
        let room = MAX_PRINTED.saturating_sub(self.printed.chars().count());
        if self.is_cut {
            return;
        }
        self.is_cut = text.chars().count() > room;
        self.printed.extend(text.chars().take(room));
        self.printed.push('\n');
        if self.is_cut {
            self.printed += "... more was printed\n";
        }
    }
}

fn matches(pattern: &str, path: &str) -> bool {
    let mut builder = OverrideBuilder::new(".");
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    if builder.add(&format!("/{pattern}")).is_err() {
        return false;
    }
    let path = path.strip_prefix("./").unwrap_or(path);
    builder
        .build()
        .is_ok_and(|built| built.matched(path, false).is_whitelist())
}

fn not_found(name: &str, text: &str, wanted: &str, is_pattern: bool) -> Problem {
    if is_pattern {
        return Problem::not_found(format!("{wanted} matches nothing")).in_file(name);
    }
    let lines: Vec<&str> = text.lines().collect();
    let wanted: Vec<String> = wanted
        .trim_end_matches('\n')
        .split('\n')
        .map(str::to_owned)
        .collect();
    let first = ard::budget::clip_line(wanted[0].trim(), 60).to_string();
    let mut problem = Problem::not_found(format!("text not found: {first}")).in_file(name);
    problem.nearest = nearest::find(&lines, &wanted).map(|(_, nearest)| nearest);
    problem
}

fn json_value(text: &str, node: &Node) -> Result<Value, String> {
    Ok(match &node.kind {
        Kind::Object(members) => {
            let keys = node.keys(text).into_iter().map(|key| key.into_owned());
            let values = members.iter().map(|member| json_value(text, &member.value));
            let pairs: Result<serde_json::Map<_, _>, String> = keys
                .zip(values)
                .map(|(key, value)| Ok((key, value?)))
                .collect();
            Value::Object(pairs?)
        }
        Kind::Array(values) => {
            let values: Result<_, _> = values.iter().map(|value| json_value(text, value)).collect();
            Value::Array(values?)
        }
        _ => serde_json::from_str(&text[node.range.clone()]).map_err(|error| error.to_string())?,
    })
}

fn json_edit(
    name: &str,
    text: &str,
    path: &[String],
    action: Action,
    value: &str,
) -> Result<String, Problem> {
    let path: String = path
        .iter()
        .map(|key| format!("/{}", key.replace('~', "~0").replace('/', "~1")))
        .collect();
    let document = Document::new(text.as_bytes().to_vec(), None)?;
    let source = [Source::new(name.to_owned(), Some(document))];
    let body = if value.is_empty() {
        Vec::new()
    } else {
        vec![value.to_owned()]
    };
    let edit = Edit {
        index: 1,
        line: 0,
        target: For::Only,
        op: Op::Json(action, path, body),
    };
    let plan = plan::plan(&source, &[edit]).map_err(|mut problems| Problem {
        edit: None,
        op: None,
        ..problems.remove(0)
    })?;
    Ok(spliced(source[0].text(), &plan.patches[0]))
}

/// Which kind of file it is, by its name.
#[derive(Clone, Copy)]
enum Format {
    Json,
    Yaml,
    Toml,
}

fn format_of(name: &str) -> Result<Format, Problem> {
    let extension = Path::new(name)
        .extension()
        .unwrap_or_default()
        .to_string_lossy();
    match extension.to_lowercase().as_str() {
        "json" | "jsonc" | "json5" | "xcstrings" | "webmanifest" => Ok(Format::Json),
        "yml" | "yaml" => Ok(Format::Yaml),
        "toml" => Ok(Format::Toml),
        _ => Err(Problem::usage("get, set and unset are for JSON, YAML and TOML").in_file(name)),
    }
}

fn get(name: &str, text: &str, path: &[String]) -> Result<Option<Value>, Problem> {
    let failed = |message: String| Problem::usage(message).in_file(name);
    match format_of(name)? {
        Format::Yaml => yaml::get(text, path).map_err(failed),
        Format::Toml => toml::get(text, path).map_err(failed),
        Format::Json => {
            let json = json::parse(text).map_err(failed)?;
            match json::look_up(text, &json.root, path) {
                Lookup::Value { node, .. } => json_value(text, node).map(Some).map_err(failed),
                Lookup::Missing { .. } => Ok(None),
                Lookup::Repeated { .. } => Err(failed("has this key more than once".to_owned())),
            }
        }
    }
}

fn set(name: &str, text: &str, path: &[String], value: &Value) -> Result<String, Problem> {
    let failed = |message: String| Problem::usage(message).in_file(name);
    match format_of(name)? {
        Format::Yaml => yaml::set(text, path, value).map_err(failed),
        Format::Toml => toml::set(text, path, value).map_err(failed),
        Format::Json => {
            if let Some((last, parent)) = path.split_last()
                && last == "-"
            {
                return json_edit(name, text, parent, Action::Add, &value.to_string());
            }
            let json = json::parse(text).map_err(failed)?;
            // What is missing on the way is made.
            let depth = match json::look_up(text, &json.root, path) {
                Lookup::Missing { depth, .. } => depth + 1,
                _ => path.len(),
            };
            let value = path[depth..]
                .iter()
                .rev()
                .fold(value.clone(), |value, key| {
                    Value::Object([(key.clone(), value)].into_iter().collect())
                });
            let pretty = serde_json::to_string_pretty(&value).unwrap_or_default();
            json_edit(name, text, &path[..depth], Action::Set, &pretty)
        }
    }
}

fn unset(name: &str, text: &str, path: &[String]) -> Result<Option<String>, Problem> {
    let failed = |message: String| Problem::usage(message).in_file(name);
    match format_of(name)? {
        Format::Yaml => yaml::unset(text, path).map_err(failed),
        Format::Toml => toml::unset(text, path).map_err(failed),
        Format::Json => match get(name, text, path)? {
            None => Ok(None),
            Some(_) => json_edit(name, text, path, Action::Delete, "").map(Some),
        },
    }
}

fn symbol(name: &str, text: &str, wanted: &str) -> Result<Vec<usize>, Problem> {
    let (wanted, line) = match wanted.rsplit_once('@') {
        Some((wanted, line)) if line.parse::<usize>().is_ok() => (wanted, line.parse().ok()),
        _ => (wanted, None),
    };
    let document = Document::new(text.as_bytes().to_vec(), None)?;
    let source = Source::new(name.to_owned(), Some(document));
    let lines = plan::symbol_lines(&source, wanted, line).map_err(|mut problems| {
        let mut problem = problems.remove(0);
        problem.message = problem.message.replace("as in 'in ", "as in '");
        problem
    })?;
    Ok(vec![lines.0, lines.1])
}

type Shared = Rc<RefCell<Session>>;

/// Gives a problem to the script as an exception.
fn throw(ctx: &Ctx, session: &Shared, problem: Problem) -> rquickjs::Error {
    let message = problem.to_string();
    session.borrow_mut().thrown = Some(problem);
    Exception::throw_message(ctx, &message)
}

fn native<'js>(ctx: &Ctx<'js>, session: &Shared) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    macro_rules! function {
        ($name:literal, |$session:ident $(, $arg:ident: $type:ty)*| $body:expr) => {{
            let shared = session.clone();
            object.set($name, Func::from(move |ctx: Ctx<'js> $(, $arg: $type)*| {
                let $session = &shared;
                let result: Result<_, Problem> = $body;
                result.map_err(|problem| throw(&ctx, &shared, problem))
            }))?;
        }};
    }
    type Text = rquickjs::Coerced<String>;
    function!("name", |session, path: Option<String>| session
        .borrow_mut()
        .name(path));
    function!("names", |session| Ok(session.borrow().names.clone()));
    function!("exists", |session, name: String| {
        let session = session.borrow();
        let copy = &session.files[&name];
        Ok(copy.text.is_some() || copy.document.is_some())
    });
    function!("read", |session, name: String| session.borrow().text(&name));
    function!("write", |session, name: String, text: String| {
        let mut session = session.borrow_mut();
        if let Some(copy) = session.files.get_mut(&name) {
            copy.text = Some(text);
        }
        Ok(())
    });
    function!("print", |session, text: Text| {
        session.borrow_mut().print(&text.0);
        Ok(())
    });
    function!("notFound", |_session,
                           name: String,
                           text: String,
                           wanted: String,
                           is_pattern: bool| {
        Err::<(), _>(not_found(&name, &text, &wanted, is_pattern))
    });
    function!("wrongCount", |_session, name: String, message: String| {
        Err::<(), _>(Problem::new(Code::Count, message).in_file(&name))
    });
    function!("symbol", |_session,
                         name: String,
                         text: String,
                         wanted: String| symbol(
        &name, &text, &wanted
    ));
    function!("get", |_session,
                      name: String,
                      text: String,
                      path: Vec<String>| {
        get(&name, &text, &path).map(|value| value.map(|value| value.to_string()))
    });
    function!("set", |_session,
                      name: String,
                      text: String,
                      path: Vec<String>,
                      value: String| {
        let value = serde_json::from_str(&value).unwrap_or_default();
        set(&name, &text, &path, &value)
    });
    function!("unset", |_session,
                        name: String,
                        text: String,
                        path: Vec<String>| {
        unset(&name, &text, &path)
    });
    Ok(object)
}

/// What a script leaves behind.
#[derive(Debug)]
pub struct Outcome {
    pub printed: String,
    pub copies: Vec<Copy>,
    pub skipped: usize,
}

/// Runs the script. If it throws, nothing it did counts.
pub fn run(session: Session, script: &str) -> Result<Outcome, (Problem, String)> {
    let session = Rc::new(RefCell::new(session));
    let result = evaluate(&session, script);
    let mut session = session.borrow_mut();
    let printed = std::mem::take(&mut session.printed);
    if let Err(problem) = result {
        return Err((problem, printed));
    }
    let mut files = std::mem::take(&mut session.files);
    let names = std::mem::take(&mut session.names);
    Ok(Outcome {
        printed,
        copies: names.iter().filter_map(|name| files.remove(name)).collect(),
        skipped: session.skipped,
    })
}

fn evaluate(session: &Shared, script: &str) -> Result<(), Problem> {
    let broken = |error: rquickjs::Error| Problem::usage(format!("the script cannot run: {error}"));
    let runtime = Runtime::new().map_err(broken)?;
    runtime.set_memory_limit(MAX_MEMORY);
    runtime.set_max_stack_size(MAX_STACK);
    let deadline = Instant::now() + MAX_TIME;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    // A failure in a function that nobody waits for must not get lost.
    let rejected: Rc<RefCell<Vec<String>>> = Rc::default();
    let shared = rejected.clone();
    runtime.set_host_promise_rejection_tracker(Some(Box::new(
        move |_ctx, _promise, reason, is_handled| {
            let message = reason.as_exception().and_then(Exception::message);
            let mut rejected = shared.borrow_mut();
            if is_handled {
                rejected.pop();
            } else {
                rejected.push(message.unwrap_or_else(|| "a promise was rejected".to_owned()));
            }
        },
    )));
    let context = Context::full(&runtime).map_err(broken)?;
    let result = context.with(|ctx| -> Result<(), Problem> {
        let prelude: Function = ctx
            .eval_with_options(PRELUDE, options("aed"))
            .map_err(broken)?;
        let native = native(&ctx, session).map_err(broken)?;
        prelude.call::<_, ()>((native,)).map_err(broken)?;
        let result: Result<rquickjs::Value, _> = ctx.eval_with_options(script, options("script"));
        result
            .catch(&ctx)
            .map(|_| ())
            .map_err(|error| problem_of(session, &error, deadline))
    });
    result?;
    let jobs = context.with(|ctx| ctx.drain_jobs().map_err(|error| error.to_string()));
    if Instant::now() > deadline {
        return Err(too_long());
    }
    jobs.map_err(|error| Problem::usage(format!("the script failed: {error}")))?;
    if let Some(message) = rejected.borrow().first() {
        return Err(Problem::usage(format!("the script failed: {message}")));
    }
    Ok(())
}

fn options(name: &str) -> EvalOptions {
    let mut options = EvalOptions::default();
    options.filename = Some(name.to_owned());
    options.strict = true;
    options
}

fn too_long() -> Problem {
    let limit = MAX_TIME.as_secs();
    Problem::usage(format!("the script took more than {limit} seconds"))
}

fn problem_of(session: &Shared, error: &CaughtError, deadline: Instant) -> Problem {
    if Instant::now() > deadline {
        return too_long();
    }
    let (message, stack) = match error {
        CaughtError::Exception(exception) => {
            let name: Option<String> = exception.get("name").ok();
            let message = exception.message().unwrap_or_default();
            (
                (name.unwrap_or_default(), message),
                exception.stack().unwrap_or_default(),
            )
        }
        CaughtError::Value(value) => ((String::new(), format!("{value:?}")), String::new()),
        CaughtError::Error(error) => ((String::new(), error.to_string()), String::new()),
    };
    // `    at <eval> (script:3:5)`
    let line = stack.split("script:").nth(1);
    let line = line.and_then(|rest| rest.split([':', ')', '\n']).next()?.parse().ok());
    let (name, message) = message;
    let thrown = session.borrow_mut().thrown.take();
    let mut problem = match thrown {
        Some(problem) if problem.to_string() == message => problem,
        _ if name.is_empty() || name == "Error" => Problem::usage(message),
        _ => Problem::usage(format!("{name}: {message}")),
    };
    problem.input_line = line;
    problem
}
