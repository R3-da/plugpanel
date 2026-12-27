//! Config file reading and writing that keeps users' files intact.
//!
//! Two rules apply everywhere:
//!
//! * Writes go through symlinks. Dotfile managers (Nix home-manager, stow,
//!   chezmoi) often symlink these files into a repository; replacing the
//!   link itself would silently detach the file from that repository.
//! * Writes are atomic and keep the file's permissions.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde_json::{Map, Value};

use crate::util::{path_str, random_bytes, realpath};
use crate::{bail, Error, Result};

pub type Object = Map<String, Value>;

pub fn atomic_write(path: &Path, text: &str) -> Result<()> {
    let target = realpath(path);
    let dir = target.parent().unwrap_or(Path::new("/")).to_path_buf();
    fs::create_dir_all(&dir).map_err(|e| Error(format!("cannot create {}: {e}", dir.display())))?;
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let suffix: String = random_bytes(6).iter().map(|b| format!("{b:02x}")).collect();
    let temporary = dir.join(format!(".{name}.{suffix}"));
    let result = (|| -> std::io::Result<()> {
        let mut file = crate::sys::create_private(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        crate::sys::copy_permissions(&target, &temporary)?;
        fs::rename(&temporary, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|e| Error(format!("cannot write {}: {e}", target.display())))
}

pub fn read_text(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| Error(format!("cannot read {}: {e}", path.display())))
}

// ---------------------------------------------------------------------------
// JSON / JSONC
// ---------------------------------------------------------------------------

/// Remove `//` and `/* */` comments and trailing commas outside strings.
/// Returns the plain JSON text and whether anything was removed.
pub fn strip_jsonc(text: &str) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut changed, mut in_string) = (0, false, false);
    while i < n {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < n {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
        } else if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            changed = true;
        } else if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            let mut j = i + 2;
            while j + 1 < n && !(chars[j] == '*' && chars[j + 1] == '/') {
                j += 1;
            }
            i = if j + 1 < n { j + 2 } else { n };
            changed = true;
        } else {
            out.push(c);
            i += 1;
        }
    }
    let without_commas = remove_trailing_commas(&out);
    let commas_changed = without_commas != out;
    (without_commas, changed || commas_changed)
}

/// Python's `re.sub(r",(\s*[}\]])", r"\1", text)` (applied after comments
/// are gone, so it may also touch strings, exactly like the original).
fn remove_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1; // drop the comma, keep the whitespace and bracket
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn read_json(path: &Path, jsonc: bool) -> Result<Object> {
    if !path.exists() {
        return Ok(Object::new());
    }
    let mut text = read_text(path)?;
    if text.trim().is_empty() {
        return Ok(Object::new());
    }
    if jsonc {
        text = strip_jsonc(&text).0;
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => bail!("expected a JSON object in {}", path.display()),
        Err(e) => bail!("invalid JSON in {}: {e}", path.display()),
    }
}

pub fn jsonc_has_comments(path: &Path) -> bool {
    fs::read_to_string(path).map(|t| strip_jsonc(&t).1).unwrap_or(false)
}

/// JSON with a given indent, like Python's `json.dumps(value, indent=n)`.
pub fn to_json_indent(value: &Value, indent: usize) -> String {
    let spaces = " ".repeat(indent);
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(spaces.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    serde::Serialize::serialize(value, &mut ser).expect("JSON values always serialize");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

pub fn write_json(path: &Path, value: &Object) -> Result<()> {
    atomic_write(path, &(to_json_indent(&Value::Object(value.clone()), 2) + "\n"))
}

/// A value as Python's `str()` would print it in a config string.
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// TOML
//
// A round trip through a TOML writer would drop the user's comments, and
// some writers (notably the Codex desktop app) leave duplicate top-level keys
// that make the file invalid. Codex edits are therefore line edits: replace
// or insert the top-level `model` / `model_provider` / `model_catalog_json`
// keys, and append whole tables that are missing.
// ---------------------------------------------------------------------------

pub fn toml_to_json(value: toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => Value::from(i),
        toml::Value::Float(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(items) => Value::Array(items.into_iter().map(toml_to_json).collect()),
        toml::Value::Table(table) => {
            Value::Object(table.into_iter().map(|(k, v)| (k, toml_to_json(v))).collect())
        }
    }
}

pub fn parse_toml_text(text: &str, path: &str) -> Result<Object> {
    match text.parse::<toml::Table>() {
        Ok(table) => Ok(table.into_iter().map(|(k, v)| (k, toml_to_json(v))).collect()),
        Err(e) => bail!("invalid TOML in {path}: {}", e.message()),
    }
}

pub fn parse_toml(lines: &[String], path: &Path) -> Result<Object> {
    parse_toml_text(&lines.concat(), &path_str(path))
}

const TOP_KEYS: [&str; 4] = ["model", "model_provider", "model_catalog_json", "model_reasoning_effort"];

fn is_section(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

/// `^\s*(model|model_provider|model_catalog_json|model_reasoning_effort)\s*=`
fn top_key(line: &str) -> Option<&'static str> {
    let rest = line.trim_start();
    for key in TOP_KEYS {
        if let Some(after) = rest.strip_prefix(key) {
            if after.trim_start().starts_with('=') {
                return Some(key);
            }
        }
    }
    None
}

fn find_from(line: &str, pattern: &str, from: usize) -> Option<usize> {
    line.get(from..).and_then(|s| s.find(pattern)).map(|i| i + from)
}

/// For each line, whether it starts outside a multi-line string.
fn outside_strings(lines: &[String]) -> Vec<bool> {
    let mut result = Vec::with_capacity(lines.len());
    let mut delimiter: Option<&str> = None;
    for line in lines {
        result.push(delimiter.is_none());
        let mut position = 0;
        loop {
            match delimiter {
                None => {
                    let found = ["\"\"\"", "'''"]
                        .iter()
                        .filter_map(|d| find_from(line, d, position).map(|i| (i, *d)))
                        .min();
                    let hash_at = find_from(line, "#", position);
                    let Some((index, quote)) = found else { break };
                    if hash_at.is_some_and(|h| h < index) {
                        break; // the rest of the line is a comment
                    }
                    delimiter = Some(quote);
                    position = index + 3;
                }
                Some(d) => {
                    let mut index = find_from(line, d, position);
                    while let Some(i) = index {
                        if i > 0 && d == "\"\"\"" && line.as_bytes()[i - 1] == b'\\' {
                            index = find_from(line, d, i + 1);
                        } else {
                            break;
                        }
                    }
                    let Some(i) = index else { break };
                    delimiter = None;
                    position = i + 3;
                }
            }
        }
    }
    result
}

fn first_section(lines: &[String]) -> usize {
    let outside = outside_strings(lines);
    lines
        .iter()
        .enumerate()
        .find(|(i, line)| outside[*i] && is_section(line))
        .map(|(i, _)| i)
        .unwrap_or(lines.len())
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
    if let Some(last) = lines.last_mut() {
        if !last.ends_with('\n') {
            last.push('\n');
        }
    }
    lines
}

/// Read config.toml, dropping duplicate top-level model keys.
///
/// Some writers (notably the Codex desktop app) append a second top-level
/// model/model_provider pair, which makes the TOML invalid. Keep the first
/// pair; a later write then repairs the file.
pub fn codex_lines(path: &Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let lines = split_lines(&read_text(path)?);
    let first = first_section(&lines);
    let outside = outside_strings(&lines);
    let mut seen: Vec<&str> = Vec::new();
    let mut kept = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if outside[index] && index < first {
            if let Some(key) = top_key(line) {
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
            }
        }
        kept.push(line.clone());
    }
    Ok(kept)
}

pub fn set_top_level(lines: &[String], values: &[(&str, String)]) -> Vec<String> {
    let mut lines = lines.to_vec();
    let first = first_section(&lines);
    let outside = outside_strings(&lines);
    let mut seen: Vec<&str> = Vec::new();
    for index in 0..first {
        if !outside[index] {
            continue;
        }
        if let Some(key) = top_key(&lines[index]) {
            if let Some((_, value)) = values.iter().find(|(k, _)| *k == key) {
                lines[index] = format!("{key} = {}\n", toml_string(value));
                seen.push(key);
            }
        }
    }
    let block: String = values
        .iter()
        .filter(|(k, _)| !seen.contains(k))
        .map(|(k, v)| format!("{k} = {}\n", toml_string(v)))
        .collect();
    if !block.is_empty() {
        lines.insert(first, block);
    }
    lines
}

/// The value of a top-level key handled by `set_top_level`, if it is a string.
pub fn get_top_level(lines: &[String], key: &str) -> Option<String> {
    let first = first_section(lines);
    let outside = outside_strings(lines);
    for index in 0..first {
        if outside[index] && top_key(&lines[index]) == Some(key) {
            let parsed = lines[index].parse::<toml::Table>().ok()?;
            return parsed.get(key).and_then(|v| v.as_str()).map(String::from);
        }
    }
    None
}

pub fn remove_top_level(lines: &[String], keys: &[&str]) -> Vec<String> {
    let first = first_section(lines);
    let outside = outside_strings(lines);
    lines
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            let managed = *index < first && outside[*index];
            !(managed && top_key(line).is_some_and(|k| keys.contains(&k)))
        })
        .map(|(_, line)| line.clone())
        .collect()
}

fn toml_string(value: &str) -> String {
    Value::String(value.to_string()).to_string()
}

pub fn toml_key(key: &str) -> String {
    let bare = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        key.to_string()
    } else {
        toml_string(key)
    }
}

pub fn toml_value(value: &Value) -> Result<String> {
    Ok(match value {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => toml_string(s),
        Value::Array(items) => {
            let inner: Result<Vec<String>> = items.iter().map(toml_value).collect();
            format!("[{}]", inner?.join(", "))
        }
        Value::Object(map) => {
            if map.is_empty() {
                "{}".into()
            } else {
                let inner: Result<Vec<String>> =
                    map.iter().map(|(k, v)| Ok(format!("{} = {}", toml_key(k), toml_value(v)?))).collect();
                format!("{{ {} }}", inner?.join(", "))
            }
        }
        Value::Null => bail!("cannot write NoneType to TOML"),
    })
}

/// Render a table; nested objects become sub-tables.
pub fn toml_table(header: &str, table: &Object) -> Result<String> {
    let mut text = format!("\n[{header}]\n");
    for (key, value) in table.iter().filter(|(_, v)| !v.is_object()) {
        text += &format!("{} = {}\n", toml_key(key), toml_value(value)?);
    }
    for (key, value) in table.iter() {
        if let Value::Object(sub) = value {
            text += &toml_table(&format!("{header}.{}", toml_key(key)), sub)?;
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        split_lines(text)
    }

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let (plain, changed) = strip_jsonc("{\n // c\n \"u\": \"http://x//y\", /* b */\n}\n");
        assert!(changed);
        let value: Value = serde_json::from_str(&plain).unwrap();
        assert_eq!(value["u"], "http://x//y");
        assert!(!strip_jsonc("{\"a\": 1}").1);
    }

    #[test]
    fn top_level_edits_skip_multiline_strings() {
        let config = lines("model = \"a\"\nx = \"\"\"\nmodel = \"inside\"\n\"\"\"\n[t]\nmodel = \"t\"\n");
        let edited = set_top_level(&config, &[("model", "b".into()), ("model_provider", "p".into())]);
        let text = edited.concat();
        assert!(text.starts_with("model = \"b\"\n"));
        assert!(text.contains("model = \"inside\""));
        assert!(text.contains("model_provider = \"p\"\n[t]"));
        assert_eq!(get_top_level(&edited, "model").as_deref(), Some("b"));
        let removed = remove_top_level(&edited, &["model_provider"]);
        assert!(!removed.concat().contains("model_provider"));
    }

    #[test]
    fn toml_values_render_like_python() {
        let table: Value = serde_json::json!({"command": "plugpanel", "args": ["key", "go"]});
        assert_eq!(toml_value(&table).unwrap(), "{ command = \"plugpanel\", args = [\"key\", \"go\"] }");
        assert_eq!(toml_key("a.b"), "\"a.b\"");
    }
}
