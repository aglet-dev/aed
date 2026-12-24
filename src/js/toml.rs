//! Changes values in TOML by path, and leaves the rest as it is.

use serde_json::{Map, Value as Json};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};

type Failed = String;

fn parse(text: &str) -> Result<DocumentMut, Failed> {
    text.parse()
        .map_err(|error: toml_edit::TomlError| error.to_string().trim().to_owned())
}

fn shown(path: &[String]) -> String {
    crate::json::show_path(path)
}

fn to_json(value: &Value) -> Json {
    match value {
        Value::String(text) => Json::String(text.value().clone()),
        Value::Integer(number) => Json::from(*number.value()),
        Value::Float(number) => Json::from(*number.value()),
        Value::Boolean(is) => Json::Bool(*is.value()),
        Value::Datetime(time) => Json::String(time.value().to_string()),
        Value::Array(values) => values.iter().map(to_json).collect(),
        Value::InlineTable(table) => table_to_json(table),
    }
}

fn table_to_json(table: &dyn TableLike) -> Json {
    let members = table.iter();
    let members = members.map(|(key, item)| (key.to_owned(), item_to_json(item)));
    Json::Object(members.collect::<Map<_, _>>())
}

fn item_to_json(item: &Item) -> Json {
    match item {
        Item::None => Json::Null,
        Item::Value(value) => to_json(value),
        Item::Table(table) => table_to_json(table),
        Item::ArrayOfTables(tables) => tables.iter().map(|table| table_to_json(table)).collect(),
    }
}

fn from_json(value: &Json) -> Result<Value, Failed> {
    Ok(match value {
        Json::Null => return Err("TOML has no null".to_owned()),
        Json::Bool(is) => Value::from(*is),
        Json::Number(number) => match number.as_i64() {
            Some(number) => Value::from(number),
            None => Value::from(number.as_f64().ok_or("the number is too large")?),
        },
        Json::String(text) => Value::from(text.as_str()),
        Json::Array(values) => {
            let mut array = Array::new();
            for value in values {
                array.push(from_json(value)?);
            }
            Value::Array(array)
        }
        Json::Object(members) => {
            let mut table = InlineTable::new();
            for (key, value) in members {
                table.insert(key, from_json(value)?);
            }
            Value::InlineTable(table)
        }
    })
}

/// `[table]`, for an object where the file has tables.
fn table_from_json(members: &Map<String, Json>) -> Result<Table, Failed> {
    let mut table = Table::new();
    for (key, value) in members {
        table.insert(key, Item::Value(from_json(value)?));
    }
    Ok(table)
}

fn index(key: &str, len: usize) -> Option<usize> {
    if key == "-" {
        Some(len)
    } else {
        key.parse().ok()
    }
}

fn step<'a>(item: &'a Item, key: &str) -> Option<&'a Item> {
    if let Some(table) = item.as_table_like() {
        return table.get(key);
    }
    item.get(key.parse::<usize>().ok()?)
}

pub fn get(text: &str, path: &[String]) -> Result<Option<Json>, Failed> {
    let document = parse(text)?;
    let mut item = document.as_item();
    for (depth, key) in path.iter().enumerate() {
        // Items of an array are values, not items of their own.
        if let Some(array) = item.as_array() {
            let whole: Json = array.iter().map(to_json).collect();
            let rest: String = path[depth..].iter().map(|key| format!("/{key}")).collect();
            return Ok(whole.pointer(&rest).cloned());
        }
        match step(item, key) {
            Some(next) => item = next,
            None => return Ok(None),
        }
    }
    Ok(Some(item_to_json(item)))
}

pub fn set(text: &str, path: &[String], value: &Json) -> Result<String, Failed> {
    let mut document = parse(text)?;
    let Some((last, parents)) = path.split_last() else {
        return Err("the path is empty".to_owned());
    };
    let mut item = document.as_item_mut();
    for (depth, key) in parents.iter().enumerate() {
        let here = || shown(&path[..=depth]);
        item = match item {
            Item::ArrayOfTables(tables) => {
                let found = key.parse::<usize>().ok();
                // An item of its own cannot be made of a table in an array.
                let Some(table) = found.and_then(|index| tables.get_mut(index)) else {
                    return Err(format!("there is no {}", here()));
                };
                if depth + 1 == parents.len() {
                    put(table, last, value, false)?;
                    return finish(&document, path, value);
                }
                table
                    .get_mut(&parents[depth + 1])
                    .ok_or_else(|| format!("there is no {}", here()))?;
                return Err(format!("{} is too deep for this", shown(path)));
            }
            item => {
                let is_table = item.is_table();
                let table = item
                    .as_table_like_mut()
                    .ok_or_else(|| format!("{} is no table", shown(&path[..depth])))?;
                if !table.contains_key(key) {
                    let new = if is_table {
                        let mut new = Table::new();
                        // `[a.b]` needs no `[a]` before it.
                        new.set_implicit(true);
                        Item::Table(new)
                    } else {
                        Item::Value(Value::InlineTable(InlineTable::new()))
                    };
                    table.insert(key, new);
                }
                table.get_mut(key).ok_or("the path ends early")?
            }
        };
    }
    match item {
        Item::Value(Value::Array(array)) => {
            let at = index(last, array.len()).filter(|at| *at <= array.len());
            let at = at.ok_or_else(|| format!("{} has {} items", shown(parents), array.len()))?;
            let new = from_json(value)?;
            if at == array.len() {
                let decor = array.iter().last().map(|last| last.decor().clone());
                array.push(new);
                if let (Some(decor), Some(last)) = (decor, array.get_mut(at)) {
                    *last.decor_mut() = decor;
                }
            } else {
                let decor = array.get(at).map(|old| old.decor().clone());
                array.replace(at, new);
                if let (Some(decor), Some(new)) = (decor, array.get_mut(at)) {
                    *new.decor_mut() = decor;
                }
            }
        }
        Item::ArrayOfTables(tables) if last == "-" => {
            let members = value.as_object().ok_or("only a table can be added there")?;
            tables.push(table_from_json(members)?);
        }
        item => {
            let of_tables = item.as_table().is_some_and(|table| {
                parents.is_empty() || table.iter().all(|(_, item)| item.is_table())
            });
            let table = item
                .as_table_like_mut()
                .ok_or_else(|| format!("{} is no table", shown(parents)))?;
            put(table, last, value, of_tables)?;
        }
    }
    finish(&document, path, value)
}

fn put(table: &mut dyn TableLike, key: &str, value: &Json, of_tables: bool) -> Result<(), Failed> {
    let old = table.get(key);
    if let Json::Object(members) = value
        && (old.is_some_and(Item::is_table) || (old.is_none() && of_tables))
    {
        let mut new = table_from_json(members)?;
        if let Some(old) = old.and_then(Item::as_table) {
            *new.decor_mut() = old.decor().clone();
            new.set_position(old.position());
        }
        table.insert(key, Item::Table(new));
        return Ok(());
    }
    let mut new = from_json(value)?;
    let decor = old.and_then(Item::as_value).map(|old| old.decor().clone());
    if let Some(decor) = decor {
        // The comment behind it stays.
        *new.decor_mut() = decor;
    }
    match table.get_mut(key) {
        Some(old) if old.is_value() => *old = Item::Value(new),
        _ => {
            table.insert(key, Item::Value(new));
        }
    }
    Ok(())
}

fn finish(document: &DocumentMut, path: &[String], value: &Json) -> Result<String, Failed> {
    let out = document.to_string();
    if path.last().is_some_and(|last| last == "-") {
        return Ok(out);
    }
    let is_same = |found: &Json| {
        found == value || (found.as_f64().is_some() && found.as_f64() == value.as_f64())
    };
    match get(&out, path)? {
        Some(found) if is_same(&found) => Ok(out),
        _ => Err(format!("cannot write this value at {}", shown(path))),
    }
}

pub fn unset(text: &str, path: &[String]) -> Result<Option<String>, Failed> {
    if get(text, path)?.is_none() {
        return Ok(None);
    }
    let mut document = parse(text)?;
    let Some((last, parents)) = path.split_last() else {
        return Err("the path is empty".to_owned());
    };
    let mut item = document.as_item_mut();
    for key in parents {
        item = match item.as_table_like_mut() {
            Some(table) => table.get_mut(key).ok_or("the path ends early")?,
            None => return Err(format!("{} is no table", shown(parents))),
        };
    }
    if let Some(array) = item.as_array_mut() {
        array.remove(last.parse().map_err(|_| "no index")?);
    } else if let Some(table) = item.as_table_like_mut() {
        table.remove(last);
    } else {
        return Err(format!("{} is no table", shown(parents)));
    }
    Ok(Some(document.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CARGO: &str = "\
# top
[package]
name = \"x\"   # the name
version = \"0.1.0\"

[dependencies]
# for errors
anyhow = \"1\"
serde = { version = \"1\", features = [\"derive\"] }

[features]
default = [
    \"a\",
    \"b\",
]
";

    fn path(text: &str) -> Vec<String> {
        crate::json::read_path(text).unwrap()
    }

    #[test]
    fn sets() {
        for (at, value, old, new) in [
            ("/package/name", json!("y"), "\"x\"   #", "\"y\"   #"),
            (
                "/dependencies/regex",
                json!("1"),
                "[\"derive\"] }\n",
                "[\"derive\"] }\nregex = \"1\"\n",
            ),
            (
                "/dependencies/regex",
                json!({"version": "1"}),
                "[\"derive\"] }\n",
                "[\"derive\"] }\nregex = { version = \"1\" }\n",
            ),
            (
                "/dependencies/serde/version",
                json!("2"),
                "version = \"1\",",
                "version = \"2\",",
            ),
            (
                "/features/default/-",
                json!("c"),
                "    \"b\",\n",
                "    \"b\",\n    \"c\",\n",
            ),
            (
                "/profile/release/lto",
                json!(true),
                "    \"b\",\n]\n",
                "    \"b\",\n]\n\n[profile.release]\nlto = true\n",
            ),
        ] {
            assert_eq!(CARGO.matches(old).count(), 1, "{old}");
            assert_eq!(
                set(CARGO, &path(at), &value).unwrap(),
                CARGO.replace(old, new),
                "{at}"
            );
        }
    }

    #[test]
    fn reads_and_removes() {
        assert_eq!(
            get(CARGO, &path("/dependencies/serde/features/0")).unwrap(),
            Some(json!("derive"))
        );
        assert_eq!(get(CARGO, &path("/dependencies/none")).unwrap(), None);
        assert_eq!(
            unset(CARGO, &path("/package/version")).unwrap().unwrap(),
            CARGO.replace("version = \"0.1.0\"\n", "")
        );
    }
}
